//! The state machine behind one control connection.
//!
//! ```text
//!          /pair-verify #1        /pair-verify #2          SETUP with ekey
//!   New ------------------> Verifying ------------> Paired ----------------> Ready
//!                                                     ^                        |
//!                                                     +------- TEARDOWN -------+
//! ```
//!
//! `/fp-setup` happens in `Paired`, before `SETUP`. In `Ready`, further `SETUP`
//! requests add the streams of pictures and sound, and `RECORD` starts them. A request
//! that does not fit the state gets `455 Method Not Valid in This State`.

use std::io::Cursor;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, MutexGuard, PoisonError};

use dimenshare_crypto::{FairPlay, FairPlayError, PairVerify, SessionKey};
use plist::{Dictionary, Value};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::OwnedSemaphorePermit;
use tokio::task::JoinSet;

use crate::message::{Protocol, Request, Response};
use crate::mirror::{self, Demuxer, VideoEvent};
use crate::sound::{self, SoundEvent};
use crate::{Context, info, timing};

const BINARY_PLIST: &str = "application/x-apple-binary-plist";
const BYTES: &str = "application/octet-stream";

/// `type` of the sound stream in `SETUP`.
const SOUND: u64 = 96;
/// `ct` of a sound stream that is compressed as AAC-ELD. Mirroring uses nothing else.
const AAC_ELD: u64 = 8;
/// `type` of the mirroring stream in `SETUP`.
const MIRRORING: u64 = 110;

/// How long the iPad should assume sound takes, in samples at 44.1 kHz: 0.25 s. It sends
/// sound that much ahead.
const AUDIO_LATENCY: &str = "11025";

/// Why a request was refused. Becomes the response's status code.
#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("malformed request: {0}")]
    Malformed(&'static str),
    #[error("not valid in the current state")]
    WrongState,
    #[error("another device is already mirroring")]
    Busy,
    #[error("unknown request")]
    Unknown,
    #[error("pairing: {0}")]
    Pairing(#[from] dimenshare_crypto::PairingError),
    #[error("{0}")]
    FairPlay(#[from] FairPlayError),
    #[error("cannot open a port: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot write a property list: {0}")]
    Plist(#[from] plist::Error),
}

impl Refusal {
    fn status(&self) -> u16 {
        match self {
            Self::Malformed(_) | Self::FairPlay(FairPlayError::Malformed) => 400,
            Self::Pairing(_) => 403,
            Self::Busy => 409,
            Self::WrongState | Self::FairPlay(FairPlayError::NoHandshake) => 455,
            Self::Unknown | Self::FairPlay(FairPlayError::Version(_)) => 501,
            Self::Io(_) | Self::Plist(_) => 500,
        }
    }
}

enum State {
    New,
    Verifying(Box<PairVerify>),
    Paired { shared_secret: [u8; 32] },
    Ready(Streams),
}

/// A session that has its key. Dropping it stops all of its streams.
struct Streams {
    shared_secret: [u8; 32],
    key: SessionKey,
    /// Where decrypting a packet of sound starts.
    sound_iv: [u8; 16],
    video: JoinSet<()>,
    sound: JoinSet<()>,
    _timing: JoinSet<()>,
    /// Keeps a second iPad from mirroring at the same time.
    _turn: OwnedSemaphorePermit,
}

/// One control connection.
pub(crate) struct Session {
    context: Arc<Context>,
    client: SocketAddr,
    fairplay: FairPlay,
    state: State,
}

impl Session {
    pub fn new(context: Arc<Context>, client: SocketAddr) -> Self {
        Self {
            context,
            client,
            fairplay: FairPlay::default(),
            state: State::New,
        }
    }

    /// Answers one request.
    pub async fn handle(&mut self, request: &Request) -> Response {
        let (method, path) = (request.method.as_str(), request.path.as_str());
        match self.route(request).await {
            Ok(response) => {
                tracing::debug!(%method, ?path, "answered");
                response
            }
            Err(refusal) => {
                tracing::warn!(client = %self.client, ?method, ?path, "refused: {refusal}");
                Response::new(refusal.status())
            }
        }
    }

    async fn route(&mut self, request: &Request) -> Result<Response, Refusal> {
        // HTTP is for playing videos by URL, which Dimenshare does not advertise.
        if request.protocol == Protocol::Http {
            return Err(Refusal::Unknown);
        }
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/info") => self.info(request),
            ("POST", "/pair-setup") => self.pair_setup(request),
            ("POST", "/pair-verify") => self.pair_verify(request),
            ("POST", "/fp-setup") => self.fairplay_setup(request),
            ("SETUP", _) => self.setup(request).await,
            ("RECORD", _) => self.record(),
            ("TEARDOWN", _) => self.teardown(request).await,
            ("GET_PARAMETER", _) => Ok(self.get_parameter(request)),
            ("OPTIONS", _) => Ok(Response::new(200).header(
                "Public",
                "SETUP, RECORD, FLUSH, TEARDOWN, OPTIONS, GET_PARAMETER, SET_PARAMETER",
            )),
            ("SET_PARAMETER", _) => Ok(self.set_parameter(request).await),
            // "Discard the sound that has not been played yet."
            ("FLUSH", _) => {
                self.report_sound(SoundEvent::Flush).await;
                Ok(Response::new(200))
            }
            // The once-per-second sign of life, and the kind of sound. Neither changes
            // anything here, but iOS wants a yes.
            ("POST", "/feedback" | "/audioMode") => Ok(Response::new(200)),
            _ => Err(Refusal::Unknown),
        }
    }

    fn info(&self, request: &Request) -> Result<Response, Refusal> {
        // iOS first asks for the TXT record alone, then for everything.
        let wants_txt = parse_plist(&request.body)
            .as_ref()
            .and_then(|body| body.get("qualifier")?.as_array()?.first()?.as_string())
            .map(str::to_owned);
        let profile = &self.context.profile;
        plist_response(match wants_txt.as_deref() {
            Some("txtAirPlay") => {
                dictionary([("txtAirPlay", Value::Data(profile.airplay_txt.clone()))])
            }
            Some("txtRAOP") => dictionary([("txtRAOP", Value::Data(profile.raop_txt.clone()))]),
            _ => info::describe(profile),
        })
    }

    fn pair_setup(&self, request: &Request) -> Result<Response, Refusal> {
        // The iPad sends its public key. There is no need to store it, since it
        // sends the key again with /pair-verify.
        if request.body.len() != 32 {
            return Err(Refusal::Malformed("pair-setup needs a 32-byte key"));
        }
        let key = self.context.identity.public_key().to_vec();
        Ok(Response::with_body(BYTES, key))
    }

    fn pair_verify(&mut self, request: &Request) -> Result<Response, Refusal> {
        let (step, message) = request
            .body
            .split_first_chunk::<4>()
            .ok_or(Refusal::Malformed("pair-verify is too short"))?;
        if matches!(self.state, State::Ready(_)) {
            return Err(Refusal::WrongState);
        }
        // Whatever happens next, an earlier pairing no longer counts.
        let previous = std::mem::replace(&mut self.state, State::New);
        match (step[0], previous) {
            (1, _) => {
                let (pairing, reply) = PairVerify::start(&self.context.identity, message)?;
                self.state = State::Verifying(Box::new(pairing));
                Ok(Response::with_body(BYTES, reply))
            }
            (0, State::Verifying(pairing)) => {
                let shared_secret = pairing.finish(message)?;
                self.state = State::Paired { shared_secret };
                tracing::info!(client = %self.client, "paired");
                Ok(Response::with_body(BYTES, Vec::new()))
            }
            (0, _) => Err(Refusal::WrongState),
            _ => Err(Refusal::Malformed("unknown pair-verify step")),
        }
    }

    fn fairplay_setup(&mut self, request: &Request) -> Result<Response, Refusal> {
        if !matches!(self.state, State::Paired { .. }) {
            return Err(Refusal::WrongState);
        }
        let reply = self.fairplay.respond(&request.body)?;
        Ok(Response::with_body(BYTES, reply))
    }

    /// `SETUP` comes at least twice: first with the wrapped key and the iPad's
    /// timing port, then with a list of streams to open.
    async fn setup(&mut self, request: &Request) -> Result<Response, Refusal> {
        let body = parse_plist(&request.body).ok_or(Refusal::Malformed("SETUP needs a plist"))?;
        let mut answer = Dictionary::new();
        if let Some(wrapped_key) = body.get("ekey").and_then(Value::as_data) {
            let port = self.set_up_session(wrapped_key, &body).await?;
            answer.insert("timingPort".into(), port.into());
            // For events from the receiver to the iPad. Mirroring has none.
            answer.insert("eventPort".into(), 0.into());
        }
        if let Some(streams) = body.get("streams").and_then(Value::as_array) {
            let mut opened = Vec::new();
            for stream in streams {
                let stream = stream
                    .as_dictionary()
                    .ok_or(Refusal::Malformed("a stream is not a dictionary"))?;
                opened.push(Value::Dictionary(self.open_stream(stream).await?));
            }
            answer.insert("streams".into(), Value::Array(opened));
        }
        plist_response(answer)
    }

    async fn set_up_session(
        &mut self,
        wrapped_key: &[u8],
        body: &Dictionary,
    ) -> Result<u16, Refusal> {
        let State::Paired { shared_secret } = self.state else {
            return Err(Refusal::WrongState);
        };
        let wrapped_key = wrapped_key
            .try_into()
            .map_err(|_| Refusal::Malformed("ekey must have 72 bytes"))?;
        let timing_port = body
            .get("timingPort")
            .and_then(number)
            .and_then(|port| u16::try_from(port).ok())
            .ok_or(Refusal::Malformed("timingPort is missing"))?;
        let sound_iv = body
            .get("eiv")
            .and_then(Value::as_data)
            .and_then(|iv| iv.try_into().ok())
            .ok_or(Refusal::Malformed("eiv must have 16 bytes"))?;
        let turn = Arc::clone(&self.context.turn)
            .try_acquire_owned()
            .map_err(|_| Refusal::Busy)?;
        let key = SessionKey::derive(&self.fairplay.unwrap_key(wrapped_key)?, &shared_secret);

        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        let port = socket.local_addr()?.port();
        let mut timing = JoinSet::new();
        timing.spawn(timing::keep_time(
            socket,
            SocketAddr::new(self.client.ip(), timing_port),
        ));

        let device = body.get("name").and_then(Value::as_string);
        let device = device.unwrap_or("iPad").to_owned();
        tracing::info!(client = %self.client, ?device, "session set up");
        self.report(VideoEvent::Connected { device }).await;
        self.state = State::Ready(Streams {
            shared_secret,
            key,
            sound_iv,
            video: JoinSet::new(),
            sound: JoinSet::new(),
            _timing: timing,
            _turn: turn,
        });
        Ok(port)
    }

    async fn open_stream(&mut self, stream: &Dictionary) -> Result<Dictionary, Refusal> {
        let State::Ready(streams) = &mut self.state else {
            return Err(Refusal::WrongState);
        };
        match stream.get("type").and_then(number) {
            Some(MIRRORING) => {
                let id = stream
                    .get("streamConnectionID")
                    .and_then(number)
                    .ok_or(Refusal::Malformed("streamConnectionID is missing"))?;
                // The system picks a free port, and the answer tells the iPad. The
                // fixed port 7100 belongs to an older protocol version.
                let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
                let port = listener.local_addr()?.port();
                streams.video = JoinSet::new(); // Stops a previous stream.
                streams.video.spawn(mirror::receive(
                    listener,
                    self.client.ip(),
                    Demuxer::new(streams.key.video_cipher(id)),
                    self.context.outputs.video.clone(),
                ));
                Ok(dictionary([
                    ("type", MIRRORING.into()),
                    ("dataPort", port.into()),
                ]))
            }
            Some(SOUND) => {
                let kind = stream.get("ct").and_then(number);
                if kind.is_some_and(|kind| kind != AAC_ELD) {
                    tracing::warn!(
                        ?kind,
                        "the device sends a kind of sound that cannot be played"
                    );
                    return Err(Refusal::Malformed("the sound has to be AAC-ELD"));
                }
                let client_port = stream
                    .get("controlPort")
                    .and_then(number)
                    .and_then(|port| u16::try_from(port).ok())
                    .ok_or(Refusal::Malformed("controlPort is missing"))?;
                let ports = sound::Ports {
                    data: UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?,
                    control: UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?,
                    client: SocketAddr::new(self.client.ip(), client_port),
                };
                let answer = dictionary([
                    ("type", SOUND.into()),
                    ("dataPort", ports.data.local_addr()?.port().into()),
                    ("controlPort", ports.control.local_addr()?.port().into()),
                ]);
                streams.sound = JoinSet::new(); // Stops a previous stream.
                streams.sound.spawn(sound::receive(
                    ports,
                    streams.key.sound_cipher(streams.sound_iv),
                    self.context.outputs.sound.clone(),
                ));
                Ok(answer)
            }
            _ => Err(Refusal::Malformed("unknown stream type")),
        }
    }

    fn record(&self) -> Result<Response, Refusal> {
        if !matches!(self.state, State::Ready(_)) {
            return Err(Refusal::WrongState);
        }
        Ok(Response::new(200)
            .header("Audio-Latency", AUDIO_LATENCY)
            .header("Audio-Jack-Status", "connected; type=analog"))
    }

    /// Ends the listed streams, or the whole session if none are listed.
    async fn teardown(&mut self, request: &Request) -> Result<Response, Refusal> {
        let State::Ready(streams) = &mut self.state else {
            return Err(Refusal::WrongState);
        };
        let body = parse_plist(&request.body);
        let listed = body
            .as_ref()
            .and_then(|body| body.get("streams")?.as_array())
            .filter(|list| !list.is_empty());
        if let Some(list) = listed {
            for stream in list {
                let kind = stream.as_dictionary().and_then(|s| s.get("type"));
                match kind.and_then(number) {
                    Some(MIRRORING) => {
                        streams.video = JoinSet::new();
                        let _ = self.context.outputs.video.send(VideoEvent::Ended).await;
                    }
                    Some(SOUND) => {
                        streams.sound = JoinSet::new();
                        let _ = self.context.outputs.sound.send(SoundEvent::Ended).await;
                    }
                    _ => {}
                }
            }
        } else {
            let shared_secret = streams.shared_secret;
            self.state = State::Paired { shared_secret };
            self.report(VideoEvent::Ended).await;
            self.report_sound(SoundEvent::Ended).await;
            tracing::info!(client = %self.client, "session ended");
        }
        Ok(Response::new(200))
    }

    /// Volume, track titles, artwork and progress. Only the volume matters here.
    async fn set_parameter(&self, request: &Request) -> Response {
        if let Some(decibels) = sound::parse_volume(&request.body) {
            *self.volume() = decibels;
            let gain = sound::gain(decibels);
            self.report_sound(SoundEvent::Volume { gain }).await;
        }
        Response::new(200)
    }

    fn get_parameter(&self, request: &Request) -> Response {
        if request.body.starts_with(b"volume") {
            let answer = format!("volume: {:.6}\r\n", *self.volume());
            Response::with_body("text/parameters", answer.into_bytes())
        } else {
            Response::new(200)
        }
    }

    fn volume(&self) -> MutexGuard<'_, f32> {
        // A plain number is valid even if a thread crashed while it held the lock.
        let volume = self.context.volume.lock();
        volume.unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells whoever shows the pictures. It does not matter if nobody listens.
    async fn report(&self, event: VideoEvent) {
        let _ = self.context.outputs.video.send(event).await;
    }

    /// Tells whoever plays the sound.
    async fn report_sound(&self, event: SoundEvent) {
        let _ = self.context.outputs.sound.send(event).await;
    }
}

/// The iPad may vanish without `TEARDOWN`, for example when it leaves the Wi-Fi.
impl Drop for Session {
    fn drop(&mut self) {
        if matches!(self.state, State::Ready(_)) {
            let outputs = self.context.outputs.clone();
            tokio::spawn(async move {
                let _ = outputs.video.send(VideoEvent::Ended).await;
                let _ = outputs.sound.send(SoundEvent::Ended).await;
            });
        }
    }
}

fn parse_plist(body: &[u8]) -> Option<Dictionary> {
    Value::from_reader(Cursor::new(body))
        .ok()?
        .into_dictionary()
}

/// Property lists store large IDs as negative numbers. The bits are what counts.
fn number(value: &Value) -> Option<u64> {
    value
        .as_unsigned_integer()
        .or_else(|| value.as_signed_integer().map(i64::cast_unsigned))
}

pub(crate) fn dictionary<const N: usize>(entries: [(&str, Value); N]) -> Dictionary {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn plist_response(content: Dictionary) -> Result<Response, Refusal> {
    let mut body = Vec::new();
    Value::Dictionary(content).to_writer_binary(&mut body)?;
    Ok(Response::with_body(BINARY_PLIST, body))
}
