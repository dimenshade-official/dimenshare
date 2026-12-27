//! Decodes real clips on this computer's graphics card. H.264 defines the result
//! exactly, so every pixel has to equal what FFmpeg makes of the same clip.

#![allow(unsafe_code)] // Reading a texture back needs Direct3D calls.

use std::time::Duration;

use dimenshare_decoder::{Colours, Decoder, Picture, annexb, create_device};
use sha2::{Digest, Sha256};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Device, ID3D11Texture2D,
};

/// 322x182, then 182x322, like an iPad being rotated. Its headers do not promise that
/// pictures come in display order, which makes careless decoders hold some back.
const TURNED: &[u8] = include_bytes!("fixtures/turned.h264");
const TURNED_HASHES: &str = include_str!("fixtures/turned.sha256");
const COLOURS: &[u8] = include_bytes!("fixtures/colours.h264");

/// Copies the visible part to main memory: all brightness, then all colour.
fn read_back(device: &ID3D11Device, picture: &Picture) -> Vec<u8> {
    // SAFETY: the copy has the layout that Windows reports for the picture, and is only read
    // while it is mapped, within its rows.
    unsafe {
        let mut layout = D3D11_TEXTURE2D_DESC::default();
        picture.texture.GetDesc(&mut layout);
        layout.ArraySize = 1;
        layout.Usage = D3D11_USAGE_STAGING;
        layout.BindFlags = 0;
        layout.MiscFlags = 0;
        layout.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut copy: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&layout, None, Some(&mut copy))
            .unwrap();
        let copy = copy.unwrap();
        let context = device.GetImmediateContext().unwrap();
        context.CopySubresourceRegion(&copy, 0, 0, 0, 0, &picture.texture, picture.index, None);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let (pitch, height) = (mapped.RowPitch as usize, layout.Height as usize);
        let bytes = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * height * 3 / 2);
        let area = picture.visible;
        let (left, right) = (area.left as usize, area.right as usize);
        let (top, bottom) = (area.top as usize, area.bottom as usize);
        let brightness = top..bottom;
        let colour = height + top / 2..height + bottom / 2;
        let pixels = brightness
            .chain(colour)
            .flat_map(|row| &bytes[row * pitch + left..row * pitch + right])
            .copied()
            .collect();
        context.Unmap(&copy, 0);
        pixels
    }
}

#[test]
fn every_pixel_is_right_and_no_picture_is_held_back() {
    let device = create_device().unwrap();
    let mut decoder = Decoder::new(&device).unwrap();
    let pictures = annexb::pictures(TURNED);
    let hashes: Vec<_> = TURNED_HASHES.lines().collect();
    assert_eq!((pictures.len(), hashes.len()), (16, 16));

    for (number, ((data, _), hash)) in pictures.into_iter().zip(hashes).enumerate() {
        let time = Duration::from_millis(33 * number as u64);
        let decoded = decoder.decode(data, time).unwrap();
        assert_eq!(decoded.len(), 1, "picture {number} must come out at once");
        let size = if number < 8 { (322, 182) } else { (182, 322) };
        assert_eq!(decoded[0].size(), size, "picture {number}");
        let pixels = read_back(&device, &decoded[0]);
        assert_eq!(hex(&Sha256::digest(pixels)), hash, "picture {number}");
    }
}

#[test]
fn reports_how_colours_are_stored() {
    let device = create_device().unwrap();
    let mut colours = [COLOURS, TURNED].map(|clip| {
        let mut decoder = Decoder::new(&device).unwrap();
        let (data, _) = annexb::pictures(clip)[0];
        decoder.decode(data, Duration::ZERO).unwrap()[0].colours
    });
    colours[1].bt601 = false; // Unknown, since the clip does not say.
    assert_eq!(
        colours.map(|c| c.full_range),
        [true, false],
        "only the first clip is full range"
    );
    assert_eq!(
        colours[0],
        Colours {
            full_range: true,
            bt601: false
        }
    );
}

#[test]
fn damaged_data_does_not_crash() {
    let device = create_device().unwrap();
    let mut decoder = Decoder::new(&device).unwrap();
    let pictures = annexb::pictures(TURNED);
    for (number, (data, _)) in pictures.iter().take(8).enumerate() {
        let mut data = data.to_vec();
        for at in (40..data.len()).step_by(37) {
            data[at] ^= 0x55;
        }
        // An error is as good as a broken picture.
        let _ = decoder.decode(&data, Duration::from_millis(number as u64));
    }
    // Whatever happened, a new decoder works again.
    let mut decoder = Decoder::new(&device).unwrap();
    let decoded = decoder.decode(pictures[0].0, Duration::ZERO).unwrap();
    assert_eq!(decoded.len(), 1);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
