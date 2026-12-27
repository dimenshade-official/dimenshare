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
//! requests add the video and audio streams, and `RECORD` starts them. A request
//! that does not fit the state gets `455 Method Not Valid in This State`.

use std::io::Cursor;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use dimenshare_crypto::{FairPlay, FairPlayError, PairVerify, SessionKey};
use plist::{Dictionary, Value};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use tokio::task::JoinSet;

use crate::message::{Protocol, Request, Response};
use crate::mirror::{self, Demuxer, VideoEvent};
use crate::{Context, info, timing};

const BINARY_PLIST: &str = "application/x-apple-binary-plist";
const BYTES: &str = "application/octet-stream";

/// `type` of the audio stream in `SETUP`.
const AUDIO: u64 = 96;
/// `type` of the mirroring stream in `SETUP`.
const MIRRORING: u64 = 110;

/// How long the iPad should assume sound takes, in samples at 44.1 kHz: 0.25 s.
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
            Self::Malformed(_) => 400,
            Self::Pairing(_) | Self::FairPlay(FairPlayError::Rejected) => 403,
            Self::Busy => 409,
            Self::WrongState => 455,
            Self::Unknown | Self::FairPlay(FairPlayError::Unavailable) => 501,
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
    video: JoinSet<()>,
    audio: JoinSet<()>,
    _timing: JoinSet<()>,
    /// Keeps a second iPad from mirroring at the same time.
    _turn: OwnedSemaphorePermit,
}

/// One control connection.
pub(crate) struct Session {
    context: Arc<Context>,
    client: SocketAddr,
    fairplay: Box<dyn FairPlay>,
    state: State,
}

impl Session {
    pub fn new(context: Arc<Context>, client: SocketAddr) -> Self {
        let fairplay = (context.fairplay)();
        Self {
            context,
            client,
            fairplay,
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
            ("TEARDOWN", _) => self.teardown(request),
            ("GET_PARAMETER", _) => Ok(get_parameter(request)),
            ("OPTIONS", _) => Ok(Response::new(200).header(
                "Public",
                "SETUP, RECORD, FLUSH, TEARDOWN, OPTIONS, GET_PARAMETER, SET_PARAMETER",
            )),
            // Volume, track titles and artwork; "discard buffered sound"; the
            // once-per-second sign of life; and the kind of sound. All of them
            // concern audio, which is not played yet, but iOS wants a yes.
            ("SET_PARAMETER" | "FLUSH", _) | ("POST", "/feedback" | "/audioMode") => {
                Ok(Response::new(200))
            }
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
        if !matches!(request.body.len(), 16 | 164) || !request.body.starts_with(b"FPLY") {
            return Err(Refusal::Malformed("not a FairPlay message"));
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

        let name = body.get("name").and_then(Value::as_string).unwrap_or("?");
        tracing::info!(client = %self.client, ?name, "session set up");
        self.state = State::Ready(Streams {
            shared_secret,
            key,
            video: JoinSet::new(),
            audio: JoinSet::new(),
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
                    self.context.video.clone(),
                ));
                Ok(dictionary([
                    ("type", MIRRORING.into()),
                    ("dataPort", port.into()),
                ]))
            }
            Some(AUDIO) => {
                // Accepted because iOS expects it, and thrown away until Phase 3.
                let data = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
                let control = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
                let answer = dictionary([
                    ("type", AUDIO.into()),
                    ("dataPort", data.local_addr()?.port().into()),
                    ("controlPort", control.local_addr()?.port().into()),
                ]);
                streams.audio = JoinSet::new();
                streams.audio.spawn(discard(data));
                streams.audio.spawn(discard(control));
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
    fn teardown(&mut self, request: &Request) -> Result<Response, Refusal> {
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
                    Some(MIRRORING) => end_video(&mut streams.video, &self.context.video),
                    Some(AUDIO) => streams.audio = JoinSet::new(),
                    _ => {}
                }
            }
        } else {
            end_video(&mut streams.video, &self.context.video);
            let shared_secret = streams.shared_secret;
            self.state = State::Paired { shared_secret };
            tracing::info!(client = %self.client, "session ended");
        }
        Ok(Response::new(200))
    }
}

/// The iPad may vanish without `TEARDOWN`, for example when it leaves the Wi-Fi.
impl Drop for Session {
    fn drop(&mut self) {
        if let State::Ready(streams) = &mut self.state {
            end_video(&mut streams.video, &self.context.video);
        }
    }
}

/// Stops the stream's task and says so, because a stopped task cannot.
fn end_video(video: &mut JoinSet<()>, events: &mpsc::Sender<VideoEvent>) {
    while video.try_join_next().is_some() {} // These have already said so.
    if !video.is_empty() {
        *video = JoinSet::new();
        let events = events.clone();
        tokio::spawn(async move { events.send(VideoEvent::Ended).await });
    }
}

async fn discard(socket: UdpSocket) {
    let mut buffer = [0; 2048];
    loop {
        // Errors are harmless here. On Windows, a packet larger than the buffer
        // is one.
        if socket.recv_from(&mut buffer).await.is_err() {
            tokio::task::yield_now().await;
        }
    }
}

fn get_parameter(request: &Request) -> Response {
    // Volume in decibels: 0 is full, -144 is mute.
    if request.body.starts_with(b"volume") {
        Response::with_body("text/parameters", b"volume: 0.000000\r\n".to_vec())
    } else {
        Response::new(200)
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
