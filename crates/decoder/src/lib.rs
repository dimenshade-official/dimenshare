//! Decodes H.264 on the graphics card.
//!
//! - In: one picture at a time, as Annex B, straight from the mirroring stream.
//! - Out: [`Picture`]s, which are textures in graphics memory. They are never copied
//!   to main memory.
//!
//! This uses the decoder that comes with Windows, part of Media Foundation. In
//! low-latency mode it returns each picture as soon as its data is in, rather than
//! holding some back to put them into display order. That suits mirroring, where
//! pictures arrive in display order.
//!
//! Media Foundation cannot decode the iPad's sound (AAC-ELD). The `audio` crate does that.

// Media Foundation and Direct3D can only be called through unsafe functions.
#![allow(unsafe_code)]

pub mod annexb;

use std::mem::ManuallyDrop;
use std::time::Duration;

use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaType, IMFSample,
    IMFTransform, MF_E_NO_MORE_TYPES, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_LOW_LATENCY, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_VERSION,
    MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFNominalRange_0_255, MFSTARTUP_LITE, MFShutdown, MFStartup,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFVideoArea, MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoTransferMatrix_BT601,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage};
use windows::Win32::System::LibraryLoader::LoadLibraryW;
use windows::core::{Interface, w};

/// Why decoding failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// There is no usable graphics card or driver.
    #[error("no graphics card that Direct3D 11 can use for video: {0}")]
    NoDevice(windows::core::Error),
    /// Windows has no H.264 decoder. "N" editions come without one.
    #[error(
        "Windows has no H.264 decoder; on an \"N\" edition of Windows, install the \
         Media Feature Pack: {0}"
    )]
    NoDecoder(windows::core::Error),
    /// The graphics card cannot decode H.264.
    #[error("this graphics card cannot decode the video")]
    NoHardwareDecoding,
    /// A call to Windows failed.
    #[error("decoding failed: {0}")]
    Windows(#[from] windows::core::Error),
}

/// Opens the graphics card for decoding and drawing.
pub fn create_device() -> Result<ID3D11Device, Error> {
    let mut device = None;
    // SAFETY: all pointers are valid for the duration of the call.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            // BGRA lets Direct2D draw text on the same device.
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .map_err(Error::NoDevice)?;
    }
    let device: ID3D11Device = device.ok_or(Error::NoHardwareDecoding)?;
    // SAFETY: plain method call. The decoder uses the device from its own threads.
    unsafe {
        let _ = device
            .cast::<ID3D11Multithread>()?
            .SetMultithreadProtected(true);
    }
    Ok(device)
}

/// How a picture stores its colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colours {
    /// Brightness uses 0 to 255 rather than 16 to 235.
    pub full_range: bool,
    /// Uses the matrix of standard-definition TV, BT.601, rather than BT.709.
    pub bt601: bool,
}

/// A decoded picture in graphics memory, in the format NV12.
#[derive(Debug, Clone)]
pub struct Picture {
    /// A texture array that holds this picture among others.
    pub texture: ID3D11Texture2D,
    /// The picture's place in the array.
    pub index: u32,
    /// The visible part. Decoders round sizes up to multiples of 16.
    pub visible: RECT,
    /// How to turn it into RGB.
    pub colours: Colours,
    /// Keeps the decoder from reusing the texture while this picture is in use.
    _sample: IMFSample,
}

impl Picture {
    /// Visible width and height in pixels.
    pub fn size(&self) -> (u32, u32) {
        let RECT {
            left,
            top,
            right,
            bottom,
        } = self.visible;
        ((right - left) as u32, (bottom - top) as u32)
    }
}

/// An H.264 decoder. Use one per stream.
pub struct Decoder {
    transform: IMFTransform,
    _manager: IMFDXGIDeviceManager,
    visible: RECT,
    colours: Colours,
    /// Last, so that it is dropped after everything that needs it.
    _platform: Platform,
}

impl Decoder {
    /// Prepares decoding on `device`, which [`create_device`] made.
    pub fn new(device: &ID3D11Device) -> Result<Self, Error> {
        let platform = Platform::start()?;
        // SAFETY: all pointers are valid for the duration of each call.
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                    .map_err(Error::NoDecoder)?;
            transform.GetAttributes()?.SetUINT32(&MF_LOW_LATENCY, 1)?;

            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager: IMFDXGIDeviceManager = manager.ok_or(Error::NoHardwareDecoding)?;
            manager.ResetDevice(device, token)?;
            // The decoder adds its own reference to the manager.
            transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .map_err(|_| Error::NoHardwareDecoding)?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            transform.SetInputType(0, &input, 0)?;

            let mut decoder = Self {
                transform,
                _manager: manager,
                visible: RECT::default(),
                colours: Colours {
                    full_range: false,
                    bt601: false,
                },
                _platform: platform,
            };
            decoder.choose_output()?;
            decoder
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(decoder)
        }
    }

    /// Decodes one picture. Normally returns exactly that picture.
    ///
    /// A new size, such as after the iPad was rotated, needs no special treatment.
    pub fn decode(&mut self, data: &[u8], time: Duration) -> Result<Vec<Picture>, Error> {
        let sample = input_sample(data, time)?;
        // SAFETY: plain method call with a valid sample.
        unsafe { self.transform.ProcessInput(0, &sample, 0)? };
        let mut pictures = Vec::new();
        while let Some(picture) = self.next_picture()? {
            pictures.push(picture);
        }
        Ok(pictures)
    }

    fn next_picture(&mut self) -> Result<Option<Picture>, Error> {
        loop {
            // With Direct3D the decoder supplies the samples itself.
            let mut output = [MFT_OUTPUT_DATA_BUFFER::default()];
            let mut status = 0;
            // SAFETY: both pointers are valid. The two fields that the decoder may
            // fill are taken out exactly once, so each reference is released once.
            let (result, sample) = unsafe {
                let result = self.transform.ProcessOutput(0, &mut output, &mut status);
                let [output] = &mut output;
                drop(ManuallyDrop::take(&mut output.pEvents));
                (result, ManuallyDrop::take(&mut output.pSample))
            };
            match result {
                Ok(()) => {
                    let sample = sample.ok_or(Error::NoHardwareDecoding)?;
                    return self.picture(sample).map(Some);
                }
                Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.choose_output()?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn picture(&self, sample: IMFSample) -> Result<Picture, Error> {
        // SAFETY: `GetResource` stores a new reference to a texture in `texture`, whose
        // type matches the requested interface.
        unsafe {
            let buffer = sample
                .GetBufferByIndex(0)?
                .cast::<IMFDXGIBuffer>()
                // Media Foundation fell back to decoding on the processor.
                .map_err(|_| Error::NoHardwareDecoding)?;
            let mut texture: Option<ID3D11Texture2D> = None;
            buffer.GetResource(&ID3D11Texture2D::IID, (&raw mut texture).cast())?;
            Ok(Picture {
                texture: texture.ok_or(Error::NoHardwareDecoding)?,
                index: buffer.GetSubresourceIndex()?,
                visible: self.visible,
                colours: self.colours,
                _sample: sample,
            })
        }
    }

    /// Picks NV12 and notes the size and colours of the pictures to come.
    fn choose_output(&mut self) -> Result<(), Error> {
        for index in 0.. {
            // SAFETY: plain method calls with valid arguments.
            unsafe {
                let output = match self.transform.GetOutputAvailableType(0, index) {
                    Ok(output) => output,
                    Err(error) if error.code() == MF_E_NO_MORE_TYPES => break,
                    Err(error) => return Err(error.into()),
                };
                if output.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                    continue;
                }
                self.transform.SetOutputType(0, &output, 0)?;
                self.visible = visible_area(&output)?;
                self.colours = Colours {
                    full_range: output.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE)
                        == Ok(MFNominalRange_0_255.0 as u32),
                    bt601: output.GetUINT32(&MF_MT_YUV_MATRIX)
                        == Ok(MFVideoTransferMatrix_BT601.0 as u32),
                };
                return Ok(());
            }
        }
        Err(Error::NoHardwareDecoding)
    }
}

fn input_sample(data: &[u8], time: Duration) -> Result<IMFSample, Error> {
    let length = data.len() as u32; // The server limits pictures to 16 MiB.
    // SAFETY: the buffer has room for `length` bytes and is locked while they are
    // written.
    unsafe {
        let buffer = MFCreateMemoryBuffer(length)?;
        let mut target = std::ptr::null_mut();
        buffer.Lock(&mut target, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(length)?;

        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        // In units of 100 nanoseconds.
        sample.SetSampleTime((time.as_nanos() / 100) as i64)?;
        Ok(sample)
    }
}

fn visible_area(output: &IMFMediaType) -> Result<RECT, Error> {
    let mut area = MFVideoArea::default();
    // SAFETY: `MFVideoArea` is plain data, so any bytes are a valid value.
    let found = unsafe {
        let bytes =
            std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>());
        output.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None)
    };
    if found.is_ok() {
        let (left, top) = (area.OffsetX.value.into(), area.OffsetY.value.into());
        return Ok(RECT {
            left,
            top,
            right: left + area.Area.cx,
            bottom: top + area.Area.cy,
        });
    }
    // Without it, everything is visible.
    // SAFETY: plain method call.
    let size = unsafe { output.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or_default();
    Ok(RECT {
        left: 0,
        top: 0,
        right: (size >> 32) as i32,
        bottom: size as u32 as i32,
    })
}

/// Media Foundation itself, which counts how often it was started.
struct Platform;

impl Platform {
    fn start() -> Result<Self, Error> {
        // SAFETY: plain calls. The first makes COM usable on every thread that does
        // not set it up itself; it is meant to last until the program ends.
        unsafe {
            // The program is linked so that it starts without this library. Calling into it
            // would then crash, so check first.
            LoadLibraryW(w!("mfplat.dll")).map_err(Error::NoDecoder)?;
            CoIncrementMTAUsage()?;
            MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(Error::NoDecoder)?;
        }
        Ok(Self)
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        // SAFETY: matches the successful `MFStartup` in `start`.
        unsafe {
            let _ = MFShutdown();
        }
    }
}
