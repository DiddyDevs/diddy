# Calls

Group voice and video calls and screen sharing in rooms, compatible with Element Call.

Use **Devices** in the call panel or **Voice & video** in Settings to choose
a microphone, speakers, and camera. These choices persist in `settings.json`.
The camera starts off in every call. **Turn camera on** publishes video and
adds a **You** tile to the call panel.

## How it works

* Signalling, media-key exchange (Olm to-device, per-participant frame
  encryption) and the LiveKit connection come from Element's
  [matrix-rust-rtc](https://github.com/element-hq/matrix-rust-rtc)
  (`matrix-rtc-call-sdk`, AGPL-3.0-only or commercial). It is not on crates.io,
  so the workspace pins it by git revision, together with the `matrix-sdk`
  revision it was built against. Both must change together: if there are two
  copies of `matrix-sdk` in the tree, `Room` and `Client` types stop matching.
* `crates/diddy-call` is the thin adapter. It turns the SDK's roster and status
  into plain data (`CallSessionView`), runs the microphone and speakers
  (`cpal` via `rodio`, with libwebrtc's echo canceller), camera capture
  (`camera-rs`), and screen capture (libwebrtc's desktop capturer). It publishes
  camera frames as I420 and converts video to BGRA for GPUI.
* `diddy-core` exposes `join_call`, `leave_call`, `set_call_muted`,
  `set_call_deafened`, `start_call_screen_share`, `play_call_soundboard`,
  device selection and emits `CoreEvent::Call`.
* `diddy-ui/src/views/call.rs` has the header button and the call panel.

## Soundboard

Import and manage clips in Settings, then play them from **Soundboard** in the
call panel. A clip plays on the call's output device, following it when you
switch speakers mid-call, and is mixed into the outgoing microphone track. The
clip volume affects both paths; the master volume only what you hear.

A muted microphone still sends clips. The track is unmuted while a clip plays,
so others see you as unmuted, but nothing from the microphone goes into it.
Deafening cancels playback and blocks new clips. Each client plays one clip at a
time and waits one second between clips.

The transport queues up to a second of audio and does not say how much is
waiting, so `diddy-call` counts what it has handed over. After muting, a clip
starts once the last microphone audio has gone, which normally takes well under
a tenth of a second.

## Requirements

* The homeserver must advertise a LiveKit transport
  (`GET /_matrix/client/v1/rtc/transports` or `.well-known` `rtc_foci`) and
  support MSC4195 `get_token`.
* Starting a call in a room needs the power level to write `m.rtc.slot`; joining
  one that is already running does not.
* Media keys are only accepted from cross-signed devices (MSC4153), so the
  account's device must be verified for others to hear it, and vice versa.
* Sliding sync must deliver sticky events (`matrix-sdk-ui/unstable-msc4354`);
  without it nobody shows up as being in a call.
* Camera capture uses V4L2 on Linux, AVFoundation on macOS, and Media Foundation
  on Windows. The Linux backend needs access to `/dev/video*`. The Flatpak
  manifest exposes GPU devices only, and the camera backend has no PipeWire
  camera portal support.

## Building

The `livekit` feature (default) downloads a prebuilt libwebrtc at build time and
needs clang 21 or newer plus glib headers on Linux (`webrtc-sys`). On macOS and
Windows it uses the platform toolchain. `--no-default-features` builds
everything without it; joining then reports that the build has no call support.

On the local T3 builder: `. ~/.local/diddy-env.sh && . ~/.local/diddy-livekit-env.sh`.

The `ring` (LiveKit) and `aws-lc-rs` (matrix-sdk) rustls providers both end up
in the tree; `Core::new` installs `aws-lc-rs` explicitly.

The call stack still needs testing against a real LiveKit server with audio
and video hardware.
