//! The AirPlay server: the control connection, and the streams of pictures and sound.
//!
//! - [`message`]: requests and responses as bytes
//! - `session`: the state machine that answers them
//! - `info`: the receiver's self-description
//! - [`mirror`]: packets of the mirroring stream, decrypted and unpacked
//! - [`sound`]: packets of the sound stream, put into order and decrypted
//! - `timing`: clock comparison with the iPad
//!
//! Pictures and sound leave through the channels in [`Outputs`].

mod info;
pub mod message;
pub mod mirror;
mod session;
pub mod sound;
mod timing;

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dimenshare_crypto::Identity;
use message::Request;
use mirror::VideoEvent;
use session::Session;
use sound::SoundEvent;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::task::JoinSet;

/// A device uses one or two. More than this is a fault, or someone filling the memory.
const MAX_CONNECTIONS: usize = 32;

/// What the receiver tells about itself. Has to match what discovery advertises.
#[derive(Debug, Clone)]
pub struct Profile {
    /// Name shown on the iPad.
    pub name: String,
    /// `02:00:5E:0A:BC:FF`.
    pub device_id: String,
    /// Pairing identity.
    pub pairing_id: String,
    /// Ed25519 public key.
    pub public_key: [u8; 32],
    /// Capability mask.
    pub features: u64,
    /// Device model.
    pub model: String,
    /// AirPlay protocol version.
    pub source_version: String,
    /// The AirPlay TXT record, in DNS wire format.
    pub airplay_txt: Vec<u8>,
    /// The RAOP TXT record, in DNS wire format.
    pub raop_txt: Vec<u8>,
    /// Largest picture to send: width and height in pixels.
    pub screen_size: (u32, u32),
    /// Highest frame rate to send.
    pub max_fps: u32,
}

/// Where the server sends what it receives.
#[derive(Debug, Clone)]
pub struct Outputs {
    /// Pictures. If this fills up, the iPad has to wait.
    pub video: mpsc::Sender<VideoEvent>,
    /// Sound. If this fills up, sound is lost.
    pub sound: mpsc::Sender<SoundEvent>,
}

/// What all connections share.
struct Context {
    profile: Profile,
    identity: Identity,
    outputs: Outputs,
    /// In decibels, as last set by a device.
    volume: Mutex<f32>,
    /// One permit: one device mirrors at a time.
    turn: Arc<Semaphore>,
}

/// The listening control port.
pub struct ControlServer {
    listener: TcpListener,
}

impl ControlServer {
    /// Opens the port on every IPv4 adapter. Fails if another program has it.
    ///
    /// Do this before advertising, so that the port in the SRV record is ours.
    pub async fn bind(port: u16) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await?;
        Ok(Self { listener })
    }

    /// The address actually in use.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Answers connections and sends what they bring to `outputs`. Never returns.
    /// Dropping the future closes the port and all connections. A signal on `hang_up`
    /// closes only the connections, which ends mirroring on the device as well.
    pub async fn run(
        self,
        profile: Profile,
        identity: Identity,
        outputs: Outputs,
        hang_up: Arc<Notify>,
    ) {
        let context = Arc::new(Context {
            profile,
            identity,
            outputs,
            volume: Mutex::new(0.0),
            turn: Arc::new(Semaphore::new(1)),
        });
        let mut connections = JoinSet::new();
        loop {
            let accepted = tokio::select! {
                accepted = self.listener.accept() => accepted,
                () = hang_up.notified() => {
                    tracing::info!("closing all connections");
                    connections.shutdown().await;
                    continue;
                }
            };
            match accepted {
                Ok((stream, client)) => {
                    // Forget the ones that have ended.
                    while connections.try_join_next().is_some() {}
                    if connections.len() >= MAX_CONNECTIONS {
                        tracing::warn!(%client, "too many connections; closed the new one");
                        continue;
                    }
                    let session = Session::new(Arc::clone(&context), client);
                    connections.spawn(async move {
                        tracing::info!(%client, "connected");
                        match serve(stream, session).await {
                            Ok(()) => tracing::info!(%client, "disconnected"),
                            Err(error) => tracing::info!(%client, %error, "disconnected"),
                        }
                    });
                }
                Err(error) => {
                    // Usually temporary, such as running out of sockets. The
                    // pause keeps a lasting failure from spinning the CPU.
                    tracing::warn!(%error, "cannot accept a connection");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    }
}

/// Answers the requests of one connection until the iPad closes it.
async fn serve(mut stream: TcpStream, mut session: Session) -> io::Result<()> {
    // Answers are small, and the handshake waits for each of them.
    stream.set_nodelay(true)?;
    let mut buffer = Vec::new();
    loop {
        while let Some(request) = Request::take_from(&mut buffer).map_err(io::Error::other)? {
            let response = session.handle(&request).await;
            stream.write_all(&response.encode(&request)).await?;
        }
        if stream.read_buf(&mut buffer).await? == 0 {
            return Ok(());
        }
    }
}
