<img src="docs/logo.svg" width="96" alt="">

# Dimenshare

Shows the screen of an iPad or iPhone on a Windows PC. An open-source AirPlay screen
mirroring receiver, written in Rust. Nothing to install on the iPad.

**Download: [dimenshare.dimenshade.com](https://dimenshare.dimenshade.com)**

![The home screen: an iPad with numbers where to tap, next to three steps](docs/app-en.png)

**Status: early.** Picture and sound work with a real iPad. Sound is new, and has not been
tried for long yet.

## Use it

1. Install it with `Dimenshare-Setup.exe` and start it. The window tells you when it is
   ready.
2. Connect the iPad to the same network, open Control Center, and tap Screen Mirroring.
3. Tap Dimenshare.

While mirroring, move the mouse over the picture for buttons: keep above other windows,
minimise, full screen, stop. Drag the picture to move it, and its edges to resize it.
Double-click or F11 also switch to full screen, and Esc leaves it. The window is in Thai
or English; the button at the top right switches.

It needs 64-bit Windows 10 or 11 and a graphics card that decodes H.264, which nearly all
do. "N" editions of Windows also need Microsoft's Media Feature Pack.

## Build it

You need [Rust](https://rustup.rs) with the MSVC toolchain, and the Visual Studio
Build Tools with the C++ compiler and a Windows SDK.

```powershell
cargo run
```

The first time, the window offers to let the iPad through Windows Firewall. The installer does
this by itself.

Sound needs one more file, `dimenshare-aac.dll`. This builds it from FFmpeg's source code,
in [Docker](https://www.docker.com), and puts it into `dist`, where development builds look
for it. Without it, the picture works and the log says why there is no sound.

```powershell
powershell -ExecutionPolicy Bypass -File crates\audio\aac\build.ps1
```

| Option | Meaning |
| --- | --- |
| `--name "Living room"` | Name shown on the iPad, up to 50 bytes of UTF-8 (about 16 Thai characters). Otherwise the one set in the window |
| `--port 7000` | Control port |
| `--interface "Wi-Fi"` | Advertise on one adapter only, by name or IPv4 address |
| `--data-dir FOLDER` | Where identity, settings and log are stored. Otherwise `%APPDATA%\Dimenshare\data` |
| `--play FILE` | Play a raw H.264 file instead of receiving, to test the video part |

The log is `dimenshare.log` in that folder. Set `RUST_LOG=debug` for more detail.

The installer needs [NSIS](https://nsis.sourceforge.io) (`winget install NSIS.NSIS`), and
Docker for the file above.
This writes `dist\Dimenshare-Setup.exe`:

```powershell
powershell -ExecutionPolicy Bypass -File installer\build.ps1
```

## If the iPad cannot connect

The button "Cannot connect?" in the window explains the usual causes, and shows how
the iPad's IP address has to begin. To look closer:

1. **Check what the network sees.** While Dimenshare runs, use a second terminal:

   ```powershell
   cargo run -p dimenshare-mdns --example browse
   ```

   If this finds Dimenshare but the iPad does not, the cause is one of the next two.
2. **Firewall.** The iPad may list the name and still say "Unable to connect", because the PC
   can announce itself without letting anybody in. Dimenshare looks at the rules of Windows
   Firewall when it starts, and offers to correct them ([`crates/firewall`](crates/firewall/src/lib.rs)).
   It cannot do that for the firewall of an antivirus program: allow `dimenshare.exe` there,
   as a whole program, because pictures and sound use ports that change every time.
3. **Network.** Both devices must be on the same subnet. Guest Wi-Fi and "AP" or
   "client" isolation block discovery. A PC on Ethernet is fine if the router
   forwards multicast between cable and Wi-Fi, which most home routers do.
4. **Extra adapters.** If VPN, Hyper-V or WSL adapters interfere, use `--interface`.

## Structure

```text
crates/
  app/          the program: options, settings, log, threads
  mdns/         discovery: services, TXT records, feature flags
  rtsp_server/  control connection, session state, streams of pictures and sound
  crypto/       identity, pairing, FairPlay, stream keys
  decoder/      H.264 decoding on the graphics card
  firewall/     looks whether Windows Firewall lets devices in, and opens it
  audio/        AAC-ELD decoding, playing in step with the picture
  ui/           window, home screen, buttons over the picture, drawing
installer/      NSIS script and the script that builds it
docs/           download page, served by GitHub Pages
```

```text
iPad --mDNS query, UDP 5353--> mdns         "Dimenshare is at 192.168.x.x:7000"
iPad --RTSP/HTTP, TCP 7000---> rtsp_server  --handshakes--> crypto
iPad --encrypted H.264, TCP--> rtsp_server  --> crypto --> decoder --> ui
iPad --encrypted AAC, UDP----> rtsp_server  --> crypto --> audio --> speaker
```

The TXT records are explained line by line in
[`crates/mdns/src/txt.rs`](crates/mdns/src/txt.rs), and every feature and status bit
in [`crates/mdns/src/features.rs`](crates/mdns/src/features.rs). The states of a
session are drawn in
[`crates/rtsp_server/src/session.rs`](crates/rtsp_server/src/session.rs), and the
packet formats in [`mirror.rs`](crates/rtsp_server/src/mirror.rs) for video and
[`sound.rs`](crates/rtsp_server/src/sound.rs) for sound.

## Main crates

| Job | Crate | Why |
| --- | --- | --- |
| Discovery | `mdns-sd` | Pure Rust; needs no Bonjour installation; follows IP changes |
| Networking | `tokio` | Standard async runtime |
| Pairing, decryption | `ed25519-dalek`, `x25519-dalek`, `aes`, `ctr`, `cbc` | RustCrypto and dalek; pure Rust |
| Video, drawing | `windows` | Media Foundation, Direct3D 11 and Direct2D, all part of Windows |
| Window | `winit` | Native Win32 window |
| Sound output | `cpal` | Plays through WASAPI, and follows a change of the output device |

Windows cannot decode AAC-ELD, so FFmpeg does. Only its AAC decoder is built, together
with a [small C file](crates/audio/aac/dimenshare-aac.c), into a library of 1.4 MB.

## Video path

```text
VideoEvent::Picture (Annex B)
  -> Media Foundation H.264 decoder, low-latency mode, on the graphics card
  -> NV12 texture, which never leaves the graphics card
  -> Direct3D 11 video processor (colour conversion and scaling)
  -> flip-model swap chain in a borderless window
```

Three things keep the delay low: the decoder returns every picture at once, the
picture is never copied to main memory, and the window shows the newest decoded
picture and skips older ones. Pictures are skipped only *after* decoding, because
H.264 pictures build on each other.

From the arrival of a 1440x1080 picture until it is ready for the monitor takes 1 ms
(median) on an RTX 3080 Ti, including the graphics card's work. The iPad's encoder, the
network and the monitor add to that. To measure your own PC with an H.264 file:

```powershell
$env:DIMENSHARE_CLIP = "clip.h264"; cargo test --release -p dimenshare-ui --lib -- --ignored --nocapture measure
```

## Sound path

```text
SoundEvent::Packet (AAC-ELD, 480 samples)
  -> FFmpeg's AAC decoder
  -> queue, in which every sample knows when it is due
  -> WASAPI, through the default output device
```

The iPad gives pictures and sound times on the same clock. The program measures how long
after its time a picture is shown, and plays the sound that much later as well, so the two
match. Clocks never run equally fast, so the sound is played up to 0.5 % faster or slower
where needed. [`timeline.rs`](crates/audio/src/timeline.rs) explains this and tests it with a
simulated iPad.

Lost packets are requested again. When mirroring ends, the log says how much sound was lost
and how far it was behind the picture.

Only the sound of mirroring is played. Sending music to Dimenshare without mirroring uses
another format and does not work.

## Roadmap

1. **Discovery** (done): mDNS, TXT records, persistent identity.
2. **Session** (done): pairing, FairPlay, `SETUP`, stream decryption.
3. **Video** (done): decoding, window, rotation, installer.
4. **Sound** (done): AAC-ELD decoding, output, sync.

## FairPlay

iOS encrypts the mirrored stream with a key wrapped by FairPlay, which Apple does
not document. Dimenshare unwraps it with `playfair`, reverse-engineered code from
UxPlay; see [its origin and licence](crates/crypto/vendor/playfair/README.md). Check the
legal position where you live before you distribute it.

## Security

There is no PIN or password yet: anyone on the same network can connect while
Dimenshare runs. Use it only on networks you trust. The installer opens the firewall for
this program only, and only to devices on the same subnet.

## Development

```powershell
cargo test --workspace
```

```powershell
cargo clippy --workspace --all-targets -- -D warnings
```

The tests decode and draw real video, so they need a graphics card, and the ones for sound
need `dimenshare-aac.dll` (see "Build it").

Before 0.2.0, the code also went through SonarQube, Semgrep, Trivy and gitleaks, the website
through OWASP ZAP, and everything that reads data from the network was fuzzed. SonarQube takes
its findings about Rust from Clippy, and its Community Build has no Rust analyser from 26.11
on: without both, it passes any Rust code.

To work on the look of the home screen, without any network:

```powershell
cargo run -p dimenshare-ui --example home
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

## Licence

[GPL-3.0](LICENSE), because `playfair` is. FFmpeg's AAC decoder, in a library of its own, is
under the LGPL 2.1 or later.
