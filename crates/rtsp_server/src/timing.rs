//! Clock comparison with the iPad, a small form of NTP.
//!
//! Pictures carry times on the iPad's clock. To know when "now" is on that clock,
//! the receiver asks the iPad's timing port for the time every few seconds.
//!
//! Requests and responses are 32 bytes: a 4-byte RTP-like header, 4 unused bytes,
//! then three NTP timestamps (reference, received, sent), all big-endian.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::net::UdpSocket;
use tokio::time::{sleep, timeout};

const INTERVAL: Duration = Duration::from_secs(3);
const REPLY_TIMEOUT: Duration = Duration::from_millis(300);
/// NTP counts from 1900, Unix from 1970.
const UNIX_TO_NTP_SECONDS: u64 = 2_208_988_800;
const REQUEST: u8 = 0xD2;
const RESPONSE: u8 = 0xD3;

/// Asks for the time until the task is cancelled.
pub(crate) async fn keep_time(socket: UdpSocket, client: SocketAddr) {
    // The iPad's last "sent" time and when it arrived, echoed in the next request.
    let mut previous = (0, 0);
    loop {
        let sent = now();
        if let Err(error) = socket.send_to(&request(previous, sent), client).await {
            tracing::debug!(%error, "cannot ask for the time");
        }
        if let Ok(Some(reply)) = timeout(REPLY_TIMEOUT, next_reply(&socket, client)).await {
            let arrived = now();
            previous = (reply.sent, arrived);
            // Assumes that both directions take equally long, as NTP does.
            let offset = (i128::from(reply.received) - i128::from(sent) + i128::from(reply.sent)
                - i128::from(arrived))
                / 2;
            let round_trip = arrived.saturating_sub(sent);
            tracing::debug!(
                offset_s = offset as f64 / 2_f64.powi(32),
                round_trip_ms = round_trip as f64 / 2_f64.powi(32) * 1000.0,
                "clock comparison"
            );
        }
        sleep(INTERVAL).await;
    }
}

struct Reply {
    received: u64,
    sent: u64,
}

async fn next_reply(socket: &UdpSocket, client: SocketAddr) -> Option<Reply> {
    let mut buffer = [0; 128];
    loop {
        let (length, peer) = socket.recv_from(&mut buffer).await.ok()?;
        if peer == client
            && let Some(reply) = parse_reply(&buffer[..length])
        {
            return Some(reply);
        }
    }
}

fn parse_reply(bytes: &[u8]) -> Option<Reply> {
    if bytes.get(1) != Some(&RESPONSE) {
        return None;
    }
    let time = |at: usize| Some(u64::from_be_bytes(*bytes.get(at..)?.first_chunk()?));
    Some(Reply {
        received: time(16)?,
        sent: time(24)?,
    })
}

fn request((reference, received): (u64, u64), sent: u64) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[..4].copy_from_slice(&[0x80, REQUEST, 0, 7]);
    bytes[8..16].copy_from_slice(&reference.to_be_bytes());
    bytes[16..24].copy_from_slice(&received.to_be_bytes());
    bytes[24..].copy_from_slice(&sent.to_be_bytes());
    bytes
}

/// The current time as an NTP timestamp: 32.32 fixed point seconds since 1900.
fn now() -> u64 {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let fraction = (u64::from(time.subsec_nanos()) << 32) / 1_000_000_000;
    ((time.as_secs() + UNIX_TO_NTP_SECONDS) << 32) | fraction
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_has_the_expected_layout() {
        let bytes = request((1, 2), 3);
        assert_eq!(bytes[..8], [0x80, 0xD2, 0, 7, 0, 0, 0, 0]);
        assert_eq!((bytes[15], bytes[23], bytes[31]), (1, 2, 3));
    }

    #[test]
    fn only_complete_replies_are_accepted() {
        let mut bytes = request((0, 5), 6);
        assert!(parse_reply(&bytes).is_none(), "a request is not a reply");
        bytes[1] = RESPONSE;
        let reply = parse_reply(&bytes).unwrap();
        assert_eq!((reply.received, reply.sent), (5, 6));
        assert!(parse_reply(&bytes[..31]).is_none());
    }
}
