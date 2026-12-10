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
  `set_call_deafened`, `start_call_screen_share`, `play_call_soundboard`, device selection,
  `decline_call`, `dismiss_incoming_call` and emits `CoreEvent::Call`,
  `IncomingCall` and `IncomingCallEnded`.
* `diddy-ui/src/views/call.rs` has the header button and the call panel.

## Ringing and notifications

Starting a call tells the others (MSC4075). Joining or answering one does not.
Diddy starts calls in the current MatrixRTC format; it joins in the pre-2026
format when the call being joined, or the invitation being answered, uses it.

| Room | What is sent | What the receiver does |
|---|---|---|
| One-to-one chat | a ring, 90 s | rings until answered, declined, dismissed or expired |
| Anything else | a notification mentioning the room | shows it once, without ringing |

The SDK sends it, from the `CallKind` Diddy passes when joining. In a one-to-one
call it also runs the caller's side: the call ends if the ring is declined or
unanswered, or when the other person leaves.

The SDK has no receiving side, so Diddy's is in `diddy-core`
(`incoming_call.rs`):

* An invitation counts if someone else sent it, it mentions us or the room, the
  room is not muted and its lifetime (counted from the sender's timestamp,
  capped at two minutes) has not passed. Old ones arriving with a sync that is
  catching up are ignored. Of the per-room notification levels, only **Mute**
  holds a call back.
* A banner offers **Join**, **Dismiss** and, for a ring, **Decline**, which
  sends an MSC4310 decline. A system notification is raised unless the room is
  on screen. A ring also plays the ringtone.
* Do Not Disturb and turning notifications off silence the ringtone and the
  system notification; the banner still shows.
* It ends on join, decline or dismiss, when it expires, when the caller
  withdraws it or everyone leaves, and when another of our devices joins or
  declines.

Two shapes of invitation are in use, both under the type
`org.matrix.msc4075.rtc.notification`:

* `m.rtc.notification`, with a `notification_type` of `ring` or `notification`.
  Element's released clients send this, with call memberships in the pre-2026
  format, so Diddy answers it in that format.
* `m.rtc.invite`, which the SDK sends for calls in the current format, Diddy's
  own default. It does not say ring or notify, so the receiver rings in a
  one-to-one chat. Its sender withdraws it by hanging up before anyone answers.

**Interoperability caveat:** a client that reads only the first shape (ruma's
`RtcNotificationEventContent` requires `notification_type`) will not ring for a
call Diddy starts.

## Timeline

The room timeline does not show call plumbing: the slot
(`org.matrix.msc4143.rtc.slot`) and the membership of each participant
(`org.matrix.msc3401.call.member`) are filtered out in the timeline builder
([`service/timelines.rs`](../crates/diddy-core/src/service/timelines.rs)).
A call shows as one line, "alice started a call", where its invitation was
sent, whichever shape it has. The invitation the SDK cannot parse yet (the
current-format `m.rtc.invite`) arrives as a failed event and is matched by
event type in [`timeline.rs`](../crates/diddy-core/src/timeline.rs).

A withdrawn invitation has the same shape, so it also reads as "started a call".
The SDK keeps no raw JSON for failed events, so telling them apart needs a change
upstream.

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
