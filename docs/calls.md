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
  `set_call_deafened`, `start_call_screen_share`, device selection,
  `decline_call`, `dismiss_incoming_call` and emits `CoreEvent::Call`,
  `IncomingCall` and `IncomingCallEnded`.
* `diddy-ui/src/views/call.rs` has the header button and the call panel.

## Ringing and notifications

Starting a call tells the others (MSC4075). Joining or answering one does not.
Diddy starts calls in the **pre-2026 format** (membership as
`org.matrix.msc3401.call.member` room state), because that is the only one
Element X and Element Web see; see "Interoperability with Element" below. It
joins a running call, and answers an invitation, in the format the call is in.

| Room | What is sent | What the receiver does |
|---|---|---|
| One-to-one chat | a ring, 90 s | rings until answered, declined, dismissed or expired |
| Anything else | a notification mentioning the room | shows it once, without ringing |

The SDK sends it, from the `CallKind` Diddy passes when joining. In a one-to-one
call it also runs the caller's side: the call ends if the ring is declined or
unanswered, or when the other person leaves. The decision which format and
whether to announce is `plan_join` in `diddy-core/src/call.rs`; before starting,
Diddy also looks for a call already running in the current format (matrix-sdk
cannot see those) and joins that instead of starting a second one beside it.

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
* Two invitations from the same person to the same room less than 10 s apart are
  one call (a client may announce it in both shapes below): it rings once, and
  a decline answers both events.

Two shapes of invitation are in use, both under the type
`org.matrix.msc4075.rtc.notification`:

* `m.rtc.notification`, with a `notification_type` of `ring` or `notification`
  and an `m.reference` to the sender's membership event. Element's released
  clients send this, with call memberships in the pre-2026 format, so Diddy
  answers it in that format. This is also what Diddy sends now.
* `m.rtc.invite`, which the SDK sends for calls in the current format. It does
  not say ring or notify, so the receiver rings in a one-to-one chat. Its sender
  withdraws it by hanging up before anyone answers. Diddy only receives it.

### Interoperability with Element

Issue #21 asked whether calls started in Diddy ring in Element X and Element
Web. Read from source (links at the end):

| What a receiver needs | Element X (Android/iOS) | Element Web |
|---|---|---|
| Event type | `org.matrix.msc4075.rtc.notification`, delivered by the homeserver's push rules `.org.matrix.msc4075.rule.rtc.invite_for_me` / `_for_room` (they match `m.mentions`) | the same, from `/sync` |
| `notification_type` | **required**: ruma's `RtcNotificationEventContent` does not deserialize without it; `ring` rings, `notification` shows a normal notification | read for the toast: `ring` plays the ringtone |
| `sender_ts`, `lifetime` | required; ring ends at `sender_ts + lifetime` (`origin_server_ts` if they differ by more than 20 s) | same, 15 s offset |
| `m.relates_to` (`m.reference`) | not used by the resolver | **required**: it must point to a membership event that can be fetched, or no toast is shown |
| A call must be visible in the room | **required to ring**: the SDK's `hasRoomCall` must be true within 3 s, else it only shows a "call" message notification. It reads `org.matrix.msc3401.call.member` **room state** (`matrix-sdk-base` `has_active_room_call`); the current-format sticky member events are not read | the call has to be joinable by Element Call, which reads state members and its own 2025 sticky dialect |
| Decline | MSC4310 `org.matrix.msc4310.rtc.decline` with `m.relates_to` to the notification | same |

What `matrix-rust-rtc` at the pinned revision sends depends on the format the
call is joined in (`ring_event` in `matrix-rtc-call/src/notification.rs`):

* **current format** (what Diddy sent until now): membership as sticky
  `org.matrix.msc4143.rtc.member`, plus an `m.rtc.invite` with only `slot_id`,
  `sender_ts`, `lifetime`, `m.mentions` and the sticky key. No
  `notification_type`, no `m.relates_to`. Element X cannot parse it, Element Web
  drops it, and neither would see the call anyway.
* **pre-2026 format**: membership as `org.matrix.msc3401.call.member` state, plus
  an `m.rtc.notification` with `notification_type`, `sender_ts`, `lifetime`,
  `m.mentions`, `m.call.intent` and `m.relates_to` to that state event (and the
  call fields nested in `application` as MSC4075 writes them). That is what
  Element Call sends.

So adding a legacy-shaped notification beside a current-format membership would
not work: Element X still would not see a call, and Element Web would ring for a
call it cannot join. Diddy therefore **starts calls in the pre-2026 format**.
That sends exactly one event, in the shape Element sends, so nothing rings
twice, and Diddy-to-Diddy works as before because Diddy reads both formats. It
also lets the header's "N in call" indicator and the room's call state work for
calls Diddy starts, since matrix-sdk reads this format. Starting a call no
longer needs the power level to write `m.rtc.slot`.

Declines and hang-ups: Element's decline reaches Diddy's SDK the same way as
Diddy's (`DECLINE_EVENT_TYPES` covers `org.matrix.msc4310.rtc.decline` and
`m.rtc.decline`), so a decline from Element ends a Diddy-started one-to-one
call. The caller hanging up ends the ring by removing the membership: Element Web
dismisses its toast when the call has no participants left, and Diddy does the
same (Element X was not checked). Diddy answers an Element call in the pre-2026 format, and declines it with
an MSC4310 event relating to the notification.

**Limits.** The ring and notification mention the whole room (`m.mentions.room`;
the SDK does not let the host choose), and Synapse's push rule for that only
fires when the sender's power level allows `@room` notifications (50 by default).
Where the caller has too little power the push never reaches Element X, though
Element Web (which reads `/sync` itself) still shows the toast.
When the pre-2026 format is dropped by the Element clients, `plan_join` is the one
place to change. Not tested against real clients; the manual checklist is in the
pull request for #21.

## Requirements

* The homeserver must advertise a LiveKit transport
  (`GET /_matrix/client/v1/rtc/transports` or `.well-known` `rtc_foci`) and
  support MSC4195 `get_token`.
* Starting a call in the current format needs the power level to write
  `m.rtc.slot`; the pre-2026 format Diddy starts calls in does not.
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

## Sources

Read for issue #21, December 2026:

* matrix-rust-rtc, what is sent:
  [`notification.rs`](https://github.com/element-hq/matrix-rust-rtc/blob/daf2e37bbf8a05546452ede88d4ae82d6f7ec554/crates/matrix-rtc-call/src/notification.rs)
  (`build_invite_content`, `build_notification_content`, `ring_event`),
  [`wire.rs`](https://github.com/element-hq/matrix-rust-rtc/blob/daf2e37bbf8a05546452ede88d4ae82d6f7ec554/crates/matrix-rtc-core/src/wire.rs)
  (both travel as `org.matrix.msc4075.rtc.notification`),
  [`compat/mod.rs`](https://github.com/element-hq/matrix-rust-rtc/blob/daf2e37bbf8a05546452ede88d4ae82d6f7ec554/crates/matrix-rtc-core/src/compat/mod.rs)
  (Element Call still speaks the pre-2026 format).
* ruma `RtcNotificationEventContent` (`notification_type` is required):
  [`rtc/notification.rs`](https://github.com/ruma/ruma/blob/5133d4ec2846884b1d80a3769004524c34273c02/crates/ruma-events/src/rtc/notification.rs).
* Element X: [`CallNotificationEventResolver.kt`](https://github.com/element-hq/element-x-android/blob/develop/libraries/push/impl/src/main/kotlin/io/element/android/libraries/push/impl/notifications/CallNotificationEventResolver.kt)
  (rings only for `RING` with `hasRoomCall`),
  [matrix-rust-sdk `room_info.rs`](https://github.com/matrix-org/matrix-rust-sdk/blob/1278a0d747d772b387fd301afbf7ac788c3dfae8/crates/matrix-sdk-base/src/room/room_info.rs)
  (`has_active_room_call` reads `org.matrix.msc3401.call.member` state).
* Element Web: [`Notifier.ts`](https://github.com/element-hq/element-web/blob/develop/apps/web/src/Notifier.ts)
  (`handleRTCNotification`: needs the `m.reference` and a fetchable membership) and
  [`IncomingCallToast.tsx`](https://github.com/element-hq/element-web/blob/develop/apps/web/src/toasts/IncomingCallToast.tsx)
  (`notification_type === "ring"`, decline, expiry).
* matrix-js-sdk [`matrixrtc/types.ts`](https://github.com/matrix-org/matrix-js-sdk/blob/develop/src/matrixrtc/types.ts):
  `parseCallNotificationContent` already reads the slot-based `m.rtc.invite`
  shape (but Element Web does not use it yet: "XXX: should use
  parseCallNotificationContent once the types are exported").
* Synapse push rules for `org.matrix.msc4075.rtc.notification`:
  [`base_rules.rs`](https://github.com/element-hq/synapse/blob/develop/rust/src/push/base_rules.rs).
