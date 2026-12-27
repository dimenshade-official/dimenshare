//! The sound thread: hands what the network receives to the player.

use dimenshare_audio::{PictureClock, Player};
use dimenshare_rtsp_server::sound::SoundEvent;
use tokio::sync::mpsc;

/// Plays until the senders of `events` are gone.
pub fn run(mut events: mpsc::Receiver<SoundEvent>, picture: PictureClock) {
    let mut player = Player::new(picture);
    while let Some(event) = events.blocking_recv() {
        match event {
            SoundEvent::Started => {
                // The picture works without sound, so this is no reason to stop.
                if let Err(error) = player.start() {
                    tracing::error!(%error, "mirroring without sound");
                }
            }
            SoundEvent::Clock { sample, time } => player.synchronise(sample, time),
            SoundEvent::Packet { sample, data } => player.play(sample, &data),
            SoundEvent::Flush => player.flush(),
            SoundEvent::Volume { gain } => player.set_volume(gain),
            SoundEvent::Ended => player.stop(),
        }
    }
}
