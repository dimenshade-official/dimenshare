# Dimenshare

An open-source AirPlay screen mirroring receiver for Windows, written in Rust.

**Status: in development. It does not mirror yet.** A real iPad lists
Dimenshare under Screen Mirroring. Pairing, session setup, decryption and unpacking
the video work in tests with a simulated iPad. A real device cannot get past
[FairPlay](#fairplay), which comes right after pairing and is not included.

## Run it

You need [Rust](https://rustup.rs) with the MSVC toolchain, and the Visual Studio
Build Tools with the C++ compiler and a Windows SDK.

```powershell
cargo run
```

If Windows Firewall asks, allow access for the network type you are on. Then, on
an iPad connected to the same network, open Control Center and tap Screen
Mirroring. Press Ctrl+C to stop; the entry then disappears from the iPad.

| Option | Meaning |
| --- | --- |
| `--name "Living room"` | Name shown on the iPad, up to 50 bytes of UTF-8 (about 16 Thai characters) |
| `--port 7000` | Control port |
| `--interface "Wi-Fi"` | Advertise on one adapter only, by name or IPv4 address |
| `--data-dir FOLDER` | Where the receiver's identity is stored |

Set `RUST_LOG=debug` for more detail.

## If the iPad does not list it

1. **Check what the network sees.** While Dimenshare runs, use a second terminal:

   ```powershell
   cargo run -p dimenshare-mdns --example browse
   ```

   If this finds Dimenshare but the iPad does not, the cause is one of the next two.
2. **Firewall.** The iPad's queries must reach UDP 5353 and TCP 7000. Windows ties
   its rules to the exact path of the `.exe`, so debug and release builds are asked
   about separately, and pressing Cancel creates a *block* rule. Look for
   `dimenshare.exe` under "Allow an app through Windows Firewall".
3. **Network.** Both devices must be on the same subnet. Guest Wi-Fi and "AP" or
   "client" isolation block discovery. A PC on Ethernet is fine if the router
   forwards multicast between cable and Wi-Fi, which most home routers do.
4. **Extra adapters.** If VPN, Hyper-V or WSL adapters interfere, use `--interface`.

## Structure

```text
crates/
  app/          the dimenshare program: options, logging, start and stop
  mdns/         Phase 1  discovery: services, TXT records, feature flags
  rtsp_server/  Phase 2  control connection, session state, mirroring stream
  crypto/       Phase 2  identity, pairing, stream keys, FairPlay interface
  decoder/      Phase 3  H.264 and AAC-ELD decoding (empty)
  ui/           Phase 4  native window and sound (empty)
```

`app` connects the others. Among themselves, only `rtsp_server` depends on another
crate, `crypto`.

```text
iPad --mDNS query, UDP 5353--> mdns         "Dimenshare is at 192.168.x.x:7000"
iPad --RTSP/HTTP, TCP 7000---> rtsp_server  --handshakes--> crypto
iPad --encrypted H.264, TCP--> rtsp_server  --> crypto --> decoder --> ui
iPad --encrypted AAC, UDP----> rtsp_server  --> crypto --> decoder --> speakers
```

The TXT records are explained line by line in
[`crates/mdns/src/txt.rs`](crates/mdns/src/txt.rs), and every feature and status bit
in [`crates/mdns/src/features.rs`](crates/mdns/src/features.rs). The states of a
session are drawn in
[`crates/rtsp_server/src/session.rs`](crates/rtsp_server/src/session.rs), and the
packet format of the video stream in
[`crates/rtsp_server/src/mirror.rs`](crates/rtsp_server/src/mirror.rs).

## Main crates

| Job | Crate | Why |
| --- | --- | --- |
| Discovery | `mdns-sd` | Pure Rust; needs no Bonjour installation; follows IP changes |
| Networking | `tokio` | Standard async runtime |
| Pairing | `ed25519-dalek`, `x25519-dalek`, `aes`, `ctr` | RustCrypto and dalek; pure Rust |
| Video (planned) | `windows` | Media Foundation and Direct3D 11, both part of Windows |
| Window (planned) | `winit` | Native Win32 window |
| Sound (planned) | `ffmpeg-next`, `cpal` | AAC-ELD, which Media Foundation cannot decode; WASAPI output |

## Planned video path

```text
VideoEvent::Picture (Annex B)
  -> Media Foundation H.264 decoder, low-latency mode, on the GPU
  -> NV12 texture, which never leaves the GPU
  -> Direct3D 11 video processor (colour conversion and scaling)
  -> flip-model swap chain in a borderless window
```

Three things keep the delay low: the decoder must not hold pictures back, the
picture is never copied to main memory, and the window shows the newest decoded
picture and skips older ones. Pictures are skipped only *after* decoding, because
H.264 pictures build on each other.

## Roadmap

1. **Discovery** (done): mDNS, TXT records, persistent identity.
2. **Session** (done except FairPlay): `/info`, pairing, `SETUP`, stream decryption.
3. **Decoding:** H.264 to pictures, AAC-ELD to sound.
4. **Display:** window, audio output, audio/video sync, rotation.

## FairPlay

iOS encrypts the mirrored stream with a key wrapped by FairPlay, which Apple does
not document. Existing open-source receivers rely on reverse-engineered code for this
step, under the GPL-3.0 in UxPlay's case. Dimenshare includes none of it. The
[`FairPlay` trait](crates/crypto/src/fairplay.rs) marks the place where an
implementation would plug in. Before adding one, check its licence and the legal
position where you live.

## Security

There is no PIN or password yet: anyone on the same network can connect. Run
Dimenshare only on networks you trust.

## Development

```powershell
cargo test --workspace
```

```powershell
cargo clippy --workspace --all-targets -- -D warnings
```

One test uses the real network and is skipped by default:

```powershell
cargo test -p dimenshare-mdns --test discovery -- --ignored
```

### Building inside OneDrive

Build output runs to gigabytes, and OneDrive would upload it. If your copy is in a
synced folder, create `.cargo/config.toml` (git-ignored) that moves it elsewhere:

```toml
[build]
target-dir = "C:/Users/YOU/.cargo-target/dimenshare"
```

## References

- [Unofficial AirPlay specification](https://openairplay.github.io/airplay-spec/)
- [UxPlay](https://github.com/FDH2/UxPlay), a working receiver whose advertised
  values Dimenshare follows

AirPlay, iPad and Apple TV are trademarks of Apple Inc. Dimenshare is not affiliated
with Apple.
