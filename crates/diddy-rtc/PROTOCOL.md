# MatrixRTC over LiveKit: interoperability specification for a clean-room Rust client

State of the sources: 2026-12-27. Written for Diddy (`crates/diddy-call`), to replace an AGPL dependency.
This document states wire formats, rules and numbers. It contains no code from any implementation.

## 0. How to read this

### 0.1 Sources and how far to trust them

| Tag | Source | Licence |
|---|---|---|
| `4143`, `4354`, `4140`, `4195`, `4196` | MSC texts as merged, `https://github.com/matrix-org/matrix-spec-proposals/blob/e0a9359671ada422a37fd73515dd3c76800e80cf/proposals/` + `4143-matrix-rtc.md`, `4354-sticky-events.md`, `4140-delayed-events-futures.md`, `4195-matrixrtc-livekit.md`, `4196-matrixrtc-m-call.md` | Apache-2.0 |
| `4075` | open PR, head `4bdec0f9`, `proposals/4075-rtc-notification-event.md` | Apache-2.0 |
| `4310` | closed, absorbed by 4075; head `67687dc3` | Apache-2.0 |
| `4480` | open PR (sliding sync extension for sticky events), head `62788a16` | Apache-2.0 |
| `4512`, `4595`, `4533`, `4515` | open PRs; heads `a25998a5`, `e70a4979`, `d3528bd0`, `55faad85` | Apache-2.0 |
| `4195@2024-12`, `4195@2026-06` | earlier drafts at commits `60727441e6`, `923bfebbbc` (they specify the standalone token service) | Apache-2.0 |
| `js:` | matrix-js-sdk v45.4.0, commit `2675f824`, paths below `src/matrixrtc/` unless given in full | Apache-2.0 |
| `sdk:` | matrix-rust-sdk rev `b57870d3`, paths below `crates/` | Apache-2.0 |
| `ruma-client-api:` 0.26.0, `ruma-events:` 0.36.0, `ruma-common:` 0.21.0 | crates.io sources, paths below `src/` | MIT |
| `lk:` | livekit 0.9.7, libwebrtc 0.3.54, webrtc-sys 0.3.51 | Apache-2.0 |
| `fc:` | `api/crypto/frame_crypto_transformer.{h,cc}`, webrtc-sdk/webrtc branch `m150_release`, commit `55d456ce` (`.cc`); `.h` from the prebuilt `webrtc-a6e4448` | Apache-2.0 (file header) |
| `lkjs:` | client-sdk-js 2.26.3, commit `e2af19f5`, `src/e2ee/` | Apache-2.0 |
| `jwt-doc:` | lk-jwt-service README, `docs/*.md` and release notes only. Its source was not opened | documentation of an AGPL project |
| `ec-doc:` | Element Call README, `docs/*.md` and release notes only. Its source was not opened | documentation of an AGPL project |
| `syn-doc:` | Synapse release notes only | documentation of an AGPL project |
| `rc:` | Rocket.Chat `docs/features/video-conference-federation/{README,protocol}.md` | MIT |
| `diddy:` | our own code, paths below `crates/` | ours |

**`rc:` is a secondary source.** Its authors read Element Call, Element Web and lk-jwt-service and wrote down the
wire format. It is prose and JSON under MIT, and is used here only where no primary permissive source exists. Every
such claim carries the tag, so it can be struck or confirmed by a packet capture. Treat it as evidence, not as proof.

"**[inferred]**" marks a conclusion of this document rather than a statement of a source. "**[recommend]**" marks a design choice.

### 0.2 Names on the wire today

The MSCs are merged but clients are mid-migration. "Sent today" is what matrix-js-sdk 45.4.0 sends, which Element Call
0.30.2 ships (`ec-doc:` release v0.30.2).

| Purpose | Stable name | Unstable name | Sent today | Read by js-sdk 45.4 | [recommend] |
|---|---|---|---|---|---|
| Slot state event | `m.rtc.slot` | `org.matrix.msc4143.rtc.slot` | **unstable** (`js:` ../@types/event.ts:175) | unstable only | send unstable, read both |
| Member sticky event | `m.rtc.member` | `org.matrix.msc4143.rtc.member` | **stable** since 45.3.0 (`js:` MembershipManager.ts:1464; CHANGELOG 45.3.0 "breaking previous users of the unstable sticky event type") | **stable only** (`js:` CallMembership.ts:124) | send stable, read both |
| Encryption type in the slot | `m.per_member` | `org.matrix.msc4143.per_member` | **unstable** (`js:` types.ts:632) | not validated | send unstable, read both |
| Key to-device, to sticky members | `m.rtc.encryption_key` | `io.element.call.encryption_keys` | **stable** since 45.3.0 (`js:` ToDeviceKeyTransport.ts:153) | both (:201) | see 3.1 |
| Key to-device, to state members | none | `io.element.call.encryption_keys` | **unstable** (:150) | both | see 3.1 |
| Pre-2026 member state event | none | `org.matrix.msc3401.call.member` | yes, the default | yes | send and read |
| Call start | `m.rtc.invite` (4075:521) | `org.matrix.msc4075.rtc.notification` | **unstable** (`js:` ../@types/event.ts:199) | unstable only | send unstable, read `m.rtc.invite`, `m.rtc.notification` too |
| Decline | `m.rtc.decline` | `org.matrix.msc4310.rtc.decline` | **unstable** (:204) | unstable only | send unstable, read both |
| Sticky key in content | `sticky_key` | `msc4354_sticky_key` | **unstable** (`js:` MembershipManager.ts:1465) | map uses the unstable one only (`js:` ../models/room-sticky-events.ts:173) | send both with the same value, read both |
| Sticky object in the PDU | `sticky` | `msc4354_sticky` | unstable (server) | unstable | via the SDK |
| Remaining time | `unsigned.sticky_duration_remaining_ms` | `unsigned.msc4354_sticky_duration_ttl_ms` | unstable (server) | unstable | via the SDK |
| Transport type | `m.livekit` | `livekit` | `m.livekit` in `m.rtc.member`, `livekit` in `org.matrix.msc3401.call.member` (`js:` MembershipManager.ts:1506-1510, 1097-1102) | both (`js:` LivekitTransport.ts:110) | same |
| Call intent | `intent`: `m.audio`/`m.video` | `m.call.intent`: `audio`/`video` | stable in sticky, unstable in state and notification (`js:` MembershipManager.ts:1500, 1094; MatrixRTCSession.ts:787) | both | same |
| Slot id of the room call | `m.call#room` (4196:32) | `m.call#ROOM` | **`m.call#ROOM`** (`js:` MatrixRTCSessionManager.ts:65; 4196:262) | `m.call#ROOM` only (see 1.2) | see 1.2 |

### 0.3 The two membership formats

| | "sticky" (current) | "state" (pre-2026) |
|---|---|---|
| Carrier | `m.rtc.member` sticky message event, encrypted in encrypted rooms | `org.matrix.msc3401.call.member` state event, never encrypted |
| Slot | needs an open `m.rtc.slot` | none |
| Member id | random per join | `@user:server:DEVICE` |
| LiveKit identity | hashed | plain (or hashed, see 4.5) |
| Element Call mode | `matrix_2_0`, opt-in, needs `org.matrix.msc4354` on the server and all clients >= 0.17.0 | `compatibility`, **the default** (`ec-doc:` docs/matrix_rtc_modes.md) |

Diddy starts calls in the state format, because Element X and Element Web ring for and show only that one, and joins in
whichever format the running call uses (`diddy:` diddy-core/src/call.rs:1000-1037). Both formats have to be implemented.

A member list is always the union of both formats (`js:` MatrixRTCSession.ts:1031-1065), so one session can hold members of either.

---

## 1. The current format

### 1.1 Slot event

State event, `state_key` = slot id. Fields (4143:94-129):

- `status`: `open` or `closed`, required.
- `application`: required while open; `application.type` must match the slot id's prefix.
- `encryption`: absent means unencrypted. `type` names the mechanism.

As sent today:

```json
{
  "type": "org.matrix.msc4143.rtc.slot",
  "state_key": "m.call#ROOM",
  "content": {
    "status": "open",
    "application": { "type": "m.call" },
    "encryption": { "type": "org.matrix.msc4143.per_member" }
  }
}
```

Rules:

- Anything that is not a valid open slot counts as closed (4143:143-146). Closing sets `status: "closed"` and may keep the other fields (4143:145-148). Slots never close by themselves (4143:151).
- In an encrypted room a slot without `encryption` counts as closed; in an unencrypted room MatrixRTC encryption must not be used (4143:579-589). An unknown encryption type in an encrypted room: do not connect (4143:584-586).
- If room encryption is switched on while in a call and the slot is not updated together with it, leave at once (4143:596-599).
- Slot ids must not be parsed for meaning (4143:84). Max 255 bytes (4143:78).
- Sending needs the state power level: `events["org.matrix.msc4143.rtc.slot"]`, else `state_default`, usually 50. Rooms created as private or trusted-private should include an open slot in `initial_state`, public ones should not (4196:59-80). The reference implementation does not do this yet (4196:265).
- js-sdk opens a slot by comparing the existing content and sending only if `application` or `encryption` differ, preserving unknown keys (`js:` MatrixRTCSession.ts:389-405).

**How strictly the slot is enforced differs**, which matters for who is seen as joined:

| Slot | MSC | js-sdk 45.4 |
|---|---|---|
| open | members count | members count |
| closed or invalid | members do not count | sticky members ignored; state members still count (`js:` MatrixRTCSession.ts:1039-1064) |
| no event at all | members do not count (4143:274) | **sticky members count** (`js:` utils.ts:99-111 returns "undefined" for a missing slot, and only "closed" excludes) |

[recommend] Read like js-sdk (missing slot does not hide members), write like the MSC (open the slot if missing and our power level allows it, join anyway if it does not). Otherwise a call started by Element Call in sticky mode without a slot is invisible to us.

### 1.2 Slot ids: `m.call#ROOM` against `m.call#room`

MSC4196 says `m.call#room` (4196:32-37) and lists `ROOM` as a deviation of the reference implementation (4196:262).
js-sdk uses `ROOM` and ignores members whose slot id part differs from its own, by exact comparison
(`js:` MatrixRTCSession.ts:1008-1013). So **a member with `slot_id: "m.call#room"` is invisible to Element Call 0.30**,
and the slot event has a different state key as well.

lk-jwt-service maps `m.call#ROOM` to `m.call#room`, so both spellings reach the same LiveKit room (`jwt-doc:` release v0.10.0).

[recommend] Treat the two as one slot when reading (members and slot state). If either spelling already has members, or an open slot, join with that spelling. Otherwise use `m.call#ROOM` until js-sdk changes. Keep the choice in one function. Diddy uses `m.call#room` at present (`diddy:` diddy-call/src/session/control.rs, `SLOT_ID`).

In the state format the slot is `call_id: ""`, which js-sdk treats as `m.call#ROOM` (`js:` CallMembership.ts:227-254).

### 1.3 Member event: joining

Fields per 4143:183-231. Content that satisfies both the MSC and js-sdk's validation:

```json
{
  "type": "m.rtc.member",
  "content": {
    "slot_id": "m.call#ROOM",
    "member": {
      "id": "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10",
      "membership": "join",
      "user_id": "@alice:example.com",
      "device_id": "ABCDEFGHIJ"
    },
    "application": {
      "type": "m.call",
      "intent": "m.audio",
      "capabilities": ["m.render_audio", "m.render_video"]
    },
    "transports": {
      "published": [{ "type": "m.livekit", "url": "wss://livekit.example.com" }],
      "can_subscribe": ["m.livekit"]
    },
    "sticky_key": "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10",
    "msc4354_sticky_key": "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10"
  }
}
```

- `member.id`: fresh for every join of a device, from a CSPRNG (4143:187-192). A UUIDv4 or 16+ random bytes in base64 both work; it is opaque.
- `member.user_id` and `member.device_id` are **not in the MSC** (4143:812-814) but js-sdk **rejects a join without them**, and rejects one whose `user_id` is not the sender (`js:` membershipData/rtc.ts:104-125). Send them. When reading, do not require them: take the user from `sender` and the device from the event's encryption info (1.6), and drop the event if a present `user_id` contradicts the sender.
- js-sdk also requires: `slot_id` starting with `application.type` + `#` and containing exactly one `#`; `transports.published` an array of objects with a string `type`; `transports.can_subscribe` an array of strings; a string sticky key; equal values if both spellings are present (`js:` membershipData/rtc.ts:86-177).
- `sticky_key` must equal `member.id` (4143:230).
- `transports.published` lists what we publish on, one object per transport. Several transports are allowed; js-sdk takes the first `m.livekit`, else the first `livekit`, else the first entry (`js:` CallMembership.ts:470-473).

Updates (camera on, changed transport, refresh) are a new event with the same `member.id` and sticky key (4143:317-322).

### 1.4 Member event: leaving

```json
{
  "type": "m.rtc.member",
  "content": {
    "slot_id": "m.call#ROOM",
    "member": { "id": "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10", "membership": "leave" },
    "leave_reason": { "code": "leave" },
    "sticky_key": "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10",
    "msc4354_sticky_key": "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10"
  }
}
```

- `leave_reason.code`: `leave`, `delayed_leave`, `slot_closed` (4143:221-228); `m.call` adds `transport_error`, `media_error`, `codec_mismatch` (4196:142-150). `reason` is optional text. Only for somebody who really tried to join (4143:218). js-sdk sends no `leave_reason` (`js:` MembershipManager.ts:1519-1525).
- Older clients marked a leave by an event with only `slot_id` and the sticky key (`js:` ../@types/event.ts:396-400). Treat every content that is not a valid join as "left".
- An event whose content holds nothing but the sticky key removes the entry (4354:519-522). The SDK reports it as removal (5: `Replaced`), while a `membership: leave` content stays a *live* entry for the SDK. So "live in the sticky map" is not "joined": the membership has to be read from the content.
- A leave needs at least the sticky duration of the join it replaces, because the highest `origin_server_ts + duration` wins (4354:494, 524-545).

### 1.5 Sticky events (MSC4354)

**Sending.** Query parameter `org.matrix.msc4354.sticky_duration_ms` on `PUT .../send/{type}/{txnId}` (stable `sticky_duration_ms`), body field of the same name on the delayed event endpoint (4354:75-82, 439-440). Integer > 0, capped by servers at 3 600 000 ms (4354:90). Should not be below 5 minutes because of clock skew (4354:321). The recommended duration for members is 1 hour (4143:177), which js-sdk uses (`js:` MembershipManager.ts:115).

A server without support ignores the parameter silently (`sdk:` matrix-sdk/src/room/futures.rs:92-94). Check `org.matrix.msc4354` in `/versions` first. Synapse: metadata since 1.148, v3 sync since 1.150, sliding sync since 1.156 (`syn-doc:`).

**The map.** Key: `(room, sender, type, sticky key)`. Winner: highest `origin_server_ts + duration_ms`, then the lexicographically highest event id (4354:489-496). Arrival order never matters (4354:677-681). Two events with the same key must be sent at least 1 ms apart and in order (4354:498-501); js-sdk serialises sends per (room, type, sticky key) (`js:` ../StickyEventSendQueue.ts).

**Expiry.** Local receive time plus the server's remaining time from `unsigned`; without it `min(origin_server_ts, now) + duration` (4354:203-209; `sdk:` matrix-sdk-base/src/sticky/extract.rs:132-140).

**Delivery.** Sliding sync extension `org.matrix.msc4354.sticky_events` (4480:149): request `{"enabled": true, "limit": 100}`, response `rooms.{id}.events`. A sticky event that is in the timeline of the same response is left out of the extension (4480:47), so both places have to be read. All unexpired events of a room come again on every new connection and when the room re-enters scope (4480:80-91); duplicates are normal (4480:104-106). With more than `limit`, the oldest come first (4480:100): **after connecting, old states may appear before newer ones ("flicker")** (4354:361-377). v3 sync has `rooms.join.{id}.msc4354_sticky.events` (4354:442).

[recommend] For ringing and for "who is in the call", debounce the first snapshot after a sync (re)start by one sync response; Diddy already distrusts an empty map before the room list has synced (`diddy:` diddy-core/src/call.rs, `asks_for_current_call`).

**Encryption.** In an encrypted room the event is `m.room.encrypted` with the sticky object outside; type and sticky key are only known after decryption (4354:547-569). An event that cannot be decrypted yet has to wait for its room key; js-sdk and the Rust SDK both do that. Unencrypted member events in an encrypted room count as left (4143:581-583).

**Redaction** removes stickiness at once, and is how moderators kick (4143:281-283; 4354:219-232).
**The pinned Rust SDK's sticky map does not handle redactions** (no occurrence of redaction handling in `sdk:` matrix-sdk-base/src/sticky/). We have to watch `m.room.redaction` for the event ids of known members ourselves. js-sdk then promotes the superseded event of the same key, if unexpired (`js:` ../models/room-sticky-events.ts:403-460), which a "redact all sticky member events" kick makes harmless.

**When a member expires / resend interval.** A sticky member has no `expires`; it is gone when its stickiness is (4143:278, 319-322). js-sdk resends at `last join time + n * 60 min - 5 s`, i.e. every 59 min 55 s, sticky for 60 min (`js:` MembershipManager.ts:483-492, 1486-1489). [recommend] Resend earlier, for example at 45 minutes: five seconds do not survive one failed request with a retry.

### 1.6 Who counts as joined

All of (4143:270-283):

1. the entry is the current one for its sticky key and not expired or redacted;
2. `member.membership == "join"` and the content is valid;
3. an open slot matches `slot_id` and `application.type` (see 1.1 for how js-sdk softens this);
4. the sender is joined to the room;
5. in an encrypted room, the event was encrypted.

The member's device is the one that encrypted the event (4143:461-466): `EncryptionInfo.sender_device` in the SDK. js-sdk uses the claimed `member.device_id` instead (`js:` CallMembership.ts:73-80). [recommend] Use the encryption info; if `member.device_id` is present and differs, treat the member as not decryptable and warn, since others may address a different device.

Identity of a member across updates: `(sender, member.id)`. js-sdk recognises "itself" by user and device (`js:` types.ts:603), so two memberships of one device (a crash followed by a rejoin) both show until the old one's delayed leave fires. Send keys once per device, not once per membership.

If our own membership disappears although we did not leave, js-sdk joins again from the start: new delayed leave, then the event (`js:` MembershipManager.ts:324-352).

### 1.7 Delayed events (MSC4140), the dead man's switch

| Operation | Request (unstable path as used today) |
|---|---|
| Schedule | `PUT /_matrix/client/unstable/org.matrix.msc4140/rooms/{roomId}/delayed_event/{eventType}/{txnId}` |
| Manage | `POST /_matrix/client/unstable/org.matrix.msc4140/delayed_events/{delay_id}/{restart\|send\|cancel}`, body `{}` |
| Inspect | `GET /_matrix/client/unstable/org.matrix.msc4140/delayed_events/{delay_id}` |

Stable: `/_matrix/client/v3/rooms/.../delayed_event/...` and `/_matrix/client/v1/delayed_events/...`, once `/versions` has `org.matrix.msc4140.stable` (4140:660-687).

Scheduling a sticky leave in an unencrypted room (in an encrypted one type and content are those of `m.room.encrypted`):

```json
{
  "delay_ms": 30000,
  "org.matrix.msc4354.sticky_duration_ms": 3600000,
  "content": { "slot_id": "m.call#ROOM", "member": { "id": "...", "membership": "leave" }, "msc4354_sticky_key": "..." }
}
```

Scheduling a state leave: `{ "delay_ms": 30000, "state_key": "_@alice:example.com_ABCDEFGHIJ_m.call", "content": {} }`.
`state_key` and the sticky duration exclude each other (4354:80-82). Response: `{ "delay_id": "1234567890" }`.

- `restart` sets the due time to now + the original delay (4140:193). The server may send up to 30 s late (4140:97-99).
- Capability `m.delayed_events` / `org.matrix.msc4140.delayed_events` with `max_delay_ms` and `max_scheduled`. Absent or 0 in either means disabled (4140:142-180). Element Call 0.30.1 was a fix for exactly the "supported in `/versions` but disabled by capability" case (`ec-doc:`).
- **Old endpoints.** Older servers take the delay as query parameter `org.matrix.msc4140.delay` on the normal `send`/`state` endpoints, and the action in the body of `POST .../delayed_events/{delay_id}`. Nothing in `/versions` distinguishes them, so js-sdk tries the new form and falls back on `M_UNRECOGNIZED`, remembering the result (`js:` ../client.ts:3234-3295, 3984-3990).

Errors:

| Answer | Meaning | What to do |
|---|---|---|
| 400 `M_DELAY_TOO_LARGE` or `ORG.MATRIX.MSC4140_DELAY_TOO_LARGE` | above the server's maximum (4140:110-114, 668) | clamp to `max_delay_ms`; unknown maximum: halve until accepted, give up when the delay is no longer above the restart interval (`js:` MembershipManager.ts:1181-1231) |
| 400 `M_UNKNOWN` with `org.matrix.msc4140.errcode: M_MAX_DELAY_EXCEEDED` and `org.matrix.msc4140.max_delay` | the same, Synapse before 1.157 (`js:` :1184-1193) | use `max_delay` |
| 429 `M_LIMIT_EXCEEDED` with `Retry-After` | too many scheduled, or rate limited (4140:116-136) | wait; js-sdk: up to 10 times, 5 s if no time is given (`js:` :1252-1282) |
| 403 `M_FORBIDDEN` | disabled by configuration (4140:138) | go on without |
| 404 `M_NOT_FOUND` on an action | unknown or no longer retained (4140:211) | the leave may have been sent: see below |
| 409 on `restart`/`cancel` | already sent, or cancelled (4140:226-229) | the same |
| 404 `M_UNRECOGNIZED` | endpoint missing | old endpoint, else unsupported |

**Client-side timing**

| Parameter | js-sdk default | Element Call, embedded builds since 0.16.3 (`ec-doc:`) | MSC |
|---|---|---|---|
| Delay of the leave | 8 s (`js:` MembershipManager.ts:494) | 90 s | 15-30 s (4143:339) |
| Restart interval | 5 s (:497) | 4 s | periodically |
| Local timeout of one restart request | 2 s (:506) | 10 s | |
| Retry after a network error | 3 s, 10 times (:478, 503) | 0.1 s | |
| `expires` (state format) | 4 h | 2 h | |

[recommend] Delay 30 s, restart every 5 s, request timeout 5 s, no retry beyond the next tick. The Diddy membership hold (`diddy:` diddy-call/src/membership_hold.rs) already assumes 30 s from others.

**Order and recovery** (`js:` MembershipManager.ts:66-109, 576-770, 934-1009):

1. Schedule the delayed leave **before** the membership is sent. If scheduling is unsupported or fails for good, send the membership anyway.
2. Send the membership, then restart the delayed leave at once, to see that it still exists. (Synapse before 1.127 cancelled a user's delayed state event when they sent a newer state event with the same key, `syn-doc:`.)
3. Restart periodically. If the restart fails and the due time has passed, assume we have been removed ("probably left") and join again.
4. On 404/409: if the due time has not passed, it was lost: schedule a new one, keep the membership. If it has passed, it fired: join again from scratch, with a new delayed leave first.
5. Before every refresh of the membership, restart the delayed leave successfully first. Otherwise a laptop that wakes up could re-announce a membership that nothing will clean up.
6. Leaving: action `send` on the delayed event. On 404/409 or any other failure send the leave event directly.
7. Rejoin while an old `delay_id` is known: cancel it first, or it removes the new membership (state format).

**An encrypted delayed leave is encrypted when scheduled**, with the room key at that time. Restarting does not re-encrypt it, and people who join the room later cannot read it (`sdk:` matrix-sdk/src/room/futures.rs:237-242). They would see us in the call until the stickiness ends. [recommend] When somebody joins the room during the call, schedule a new delayed leave and cancel the old one.

**Without delayed events** at all: only the expiry cleans up. Use a shorter life and refresh more often: the sticky duration should not be below 5 min (4354:321). [recommend] 5 min life, refresh every 2 min, in both formats.

### 1.8 Delegating the leave to the server

`POST /_matrix/client/v1/rtc/livekit/delegate_delayed_leave` (unstable prefix `/_matrix/client/unstable/io.element.msc4195`), body `url`, `room_id`, `slot_id`, `member_id`, `delay_id`, answer `{}` (4195:566-608). The server then restarts the event while we are connected to **its own** SFU and sends it when we drop. The delay must be long, at least 1 hour (4195:592-594), so:

- schedule a separate, long delayed leave for delegation, or accept a long ghost if delegation fails after scheduling;
- it does not work for a remote SFU (4195:632), nor on servers without the endpoint (404 `M_UNRECOGNIZED`);
- the identity that the server watches is the hashed one, derived from user and `member_id` (4195:610-612). With a plain legacy identity it would watch somebody who never comes **[inferred]**.

[recommend] Leave this out of the first version. Client-side restarts work everywhere.

---

## 2. The pre-2026 format

### 2.1 Event

State event `org.matrix.msc3401.call.member`. State keys seen (`ruma-events:` call/member/member_state_key.rs:17-31):

| State key | Use |
|---|---|
| `_@alice:example.com_ABCDEFGHIJ_m.call` | sent today: `_` + user + `_` + device + `_` + application + slot part, where the slot part is empty for the room call (`js:` MembershipManager.ts:1058-1066) |
| `@alice:example.com_ABCDEFGHIJ_m.call` | the same without `_`, for rooms whose version checks owners of `@user...` keys (MSC3757/3779). `rc:` 3.1 says older js-sdks chose by room version; 45.4 always sends `_` |
| `_@alice:example.com_ABCDEFGHIJ` | older; the SDK's widget capabilities still list it (`sdk:` ../bindings/matrix-sdk-ffi/src/widget.rs:599-611) |
| `@alice:example.com` | the 2023 format with `{"memberships": [...]}`; ignore it (`js:` MatrixRTCSession.ts:992-995) |

Take nothing from the state key when reading: the user is `sender`, the device is `content.device_id`. The leading `_` exists because auth rules reject keys starting with `@` that are not exactly the sender (`js:` MembershipManager.ts:1064).

Joined:

```json
{
  "application": "m.call",
  "call_id": "",
  "scope": "m.room",
  "device_id": "ABCDEFGHIJ",
  "membershipID": "@alice:example.com:ABCDEFGHIJ",
  "expires": 14400000,
  "m.call.intent": "audio",
  "focus_active": { "type": "livekit", "focus_selection": "multi_sfu" },
  "foci_preferred": [
    {
      "type": "livekit",
      "livekit_service_url": "https://matrix-rtc.example.com/livekit/jwt",
      "url": "wss://livekit.example.com",
      "livekit_alias": "!room:example.com"
    }
  ]
}
```

| Field | Meaning and reading rule |
|---|---|
| `application`, `call_id`, `device_id` | strings, required (`js:` membershipData/session.ts:114-150). `call_id: ""` is the room's call |
| `focus_active.type` | string, required to be valid, otherwise unused by js-sdk (:46-52). Values of `focus_selection`: `multi_sfu` (today), `oldest_membership` (old) |
| `foci_preferred` | the transports this member publishes on (today), chosen as in 1.3. May be missing |
| `membershipID` | the id used as `member_id` in key messages. Missing or empty: `sender:device_id` (`js:` CallMembership.ts:89-95). Always send `user:device` (:1088-1091) |
| `created_ts` | absent on the first event; on updates the `origin_server_ts` of the first one (`js:` MembershipManager.ts:1103) |
| `expires` | ms, relative to `created_ts` or else the event's `origin_server_ts`; default 14 400 000 (4 h) (`js:` CallMembership.ts:39, 407-417) |
| `m.call.intent` | optional |
| `scope` | `m.room`; deprecated but still sent. **ruma requires it**, as well as `expires` and `focus_active`, or the whole event fails to parse (`ruma-events:` call/member/member_data.rs, `SessionMembershipData`, `CallApplicationContent`) |
| `livekit_alias` | the room id. The room name comes from the token; the field was dropped in Element Call 0.17 and **brought back in 0.28.1** (`ec-doc:` release notes), so something still reads it. Send it |

The transport type must stay `livekit` here: ruma-based clients that know only that type fail to parse the whole membership if they meet `m.livekit` (`js:` MembershipManager.ts:1097-1099).

Left: the same state key with content `{}`. ruma also knows `{"leave_reason": "m.lost_connection"}` (`ruma-events:` call/member.rs, `EmptyMembershipData`, `LeaveReason`). Treat any content without a valid join as left.

### 2.2 Expiry and refresh

- Expired when `now >= created_ts_or_origin_server_ts + expires` (`js:` CallMembership.ts:415, 447). State does not vanish by itself, so the reader needs a timer for the next expiry (`js:` MatrixRTCSession.ts:737-756).
- [recommend] Clamp `created_ts` to `origin_server_ts` when reading; a value in the future would make a ghost immortal. ruma documents the join time as the minimum of the two (member_data.rs, doc of `expires`).
- Refresh: same content with `created_ts` pinned and `expires` raised by one period, so the end moves forward: 4 h, 8 h, 12 h... (`js:` MembershipManager.ts:1015-1016). The interval is `min(4 h, 60 min)` minus 5 s, i.e. hourly (:486-492). The content must change each time, or the server treats it as a no-op and nobody notices.
- Rejoin after a leave: a new chain, so no `created_ts`. If it were inherited, the end could lie in the past (:873-886).
- The sender must be joined to the room (`js:` MatrixRTCSession.ts:1020).
- Synchronised clocks are assumed; Diddy extends members whose media still arrives (`diddy:` diddy-call/src/membership_hold.rs, `outlast_our_clock`).

### 2.3 Choosing the focus

- **Multi-SFU (today).** Everybody publishes on their own SFU and connects to everybody else's. `foci_preferred[0]` is where the member publishes. Element Call's default since 0.21.0; "legacy mode" was removed in 0.25.0 (`ec-doc:` release notes).
- **Oldest membership (before).** All use one SFU: `foci_preferred[0]` of the member with the smallest `created_ts` (or `origin_server_ts`) (4195@2024-12, "LiveKit oldest membership Focus selection algorithm"). Marked `focus_selection: "oldest_membership"`. When the oldest member leaves, the focus changes.
- js-sdk 45.4 ignores `focus_active` when reading and takes each member's own list (`js:` CallMembership.ts:464-473). A member still in oldest-membership mode publishes on the oldest member's SFU, which its own `foci_preferred` need not name. [recommend] Do not implement the old mode for sending. For reading, if a member has `oldest_membership` and no participant with its identity appears on its own SFU, look for it on the connections we have anyway: identities are unique, so matching a participant to a member must not depend on which connection it came from.

### 2.4 Leave

Delayed leave = delayed **state** event with content `{}` and the same state key; everything in 1.7 applies. Leaving on purpose = action `send` on it, or the event itself.

### 2.5 Power level

`org.matrix.msc3401.call.member` must be sendable by ordinary members: `events["org.matrix.msc3401.call.member"] = 0`, which Element Web sets when it creates a room (`rc:` protocol.md 8; `diddy:` diddy-core/src/call_permissions.rs does the same).

---

## 3. Media keys

### 3.1 Events and content

Each member has its own sender key (`m.per_member`, 4143:443-445). It goes to each other device in the call as an Olm-encrypted to-device message.

To a member with `m.rtc.member`: type `m.rtc.encryption_key`:

```json
{
  "room_id": "!room:example.com",
  "member_id": "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10",
  "media_key": { "index": 0, "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8" },
  "member": { "claimed_device_id": "ABCDEFGHIJ" }
}
```

To a member with the state event: type `io.element.call.encryption_keys`:

```json
{
  "room_id": "!room:example.com",
  "member_id": "@alice:example.com:ABCDEFGHIJ",
  "media_key": { "index": 0, "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8" },
  "keys": { "index": 0, "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8" },
  "member": { "id": "@alice:example.com:ABCDEFGHIJ", "claimed_device_id": "ABCDEFGHIJ" }
}
```

(`js:` ToDeviceKeyTransport.ts:104-157; 4143:470-495, 819-825.)

- `member_id` is always **our own** member id (the format we joined in), whichever event type the recipient gets.
- The type follows the format of the **recipient's** membership (`js:` ToDeviceKeyTransport.ts:136-140).
- **`member.claimed_device_id` is not in the MSC but js-sdk drops a key without it**, in both types (:257-261).
- `keys` is one object here, not an array. Older content also had `session` and `sent_ts` (`rc:` 7); nothing in js-sdk 45.4 reads them. Older receivers read `keys` and `member.id`, hence both (:121-127).
- A sticky member that still uses the type `org.matrix.msc4143.rtc.member` was built before js-sdk 45.3, which introduced `m.rtc.encryption_key`. Send it `io.element.call.encryption_keys` **[inferred]** from the changelog.
- An even older form sent keys as encrypted *room* events of type `io.element.call.encryption_keys` with an array `keys` and `device_id`, `call_id` (`js:` types.ts:69-74; 4143:734-739). js-sdk 45.4 neither sends nor reads it. Skip it.

### 3.2 The key

- 32 random bytes (`js:` RTCEncryptionManager.ts:518-522; 4195:656). The MSC notes 16 bytes for the reference implementation (4195:957), which was true before. **Accept any length >= 16**: the bytes go into a KDF.
- `index`: 0-255, wraps to 0 (4143:492-495). js-sdk starts every join at 0 (`js:` RTCEncryptionManager.ts:371-376, 511-516). Do the same: older peers may have a smaller key ring than 256.
- Encoding: the MSC says unpadded base64 (4143:491); js-sdk sends **padded** standard base64 (`js:` RTCEncryptionManager.ts:469 with ../base64.ts:47-49). Send unpadded standard. Accept padded, unpadded, and the URL-safe alphabet, as js-sdk's decoder does (../base64.ts, `decodeBase64`).

### 3.3 When to send, rotate and switch

Terms: *grace* = age below which the current key may be given to a newcomer without a rotation; *delay* = wait between sending a new key and encrypting with it.

| | MSC4143 | js-sdk default | Element Call embedded |
|---|---|---|---|
| delay | 5 s (4143:518-520) | 1 s (`js:` RTCEncryptionManager.ts:267) | 5 s (`wait_for_key_rotation_ms`, `ec-doc:` v0.16.3) |
| grace | 10 s in the example (4143:556) | 10 s (:268) | not documented |
| periodic rotation | should (4143:515) | none | unknown |
| participant limit | none | none; optional: at or above it no rotation, the current key still goes to joiners (:39-48, 432-438) | configurable since 0.25.0 |

Behaviour of js-sdk (`js:` RTCEncryptionManager.ts:291-315, 367-495):

1. **First key**: generated and put into our own key ring at once, without delay, then sent to everybody.
2. **Somebody joined, nobody left**: key younger than *grace*: send the current key to the newcomers only. Older: new key to **everybody**, wait *delay*, then use it. (So a newcomer cannot decrypt until the delay is over, even if the key is there: MatrixRTCSession.ts:251-254.)
3. **Somebody left**: always a new key to all who remain, wait *delay*, use it. Leavers can still decrypt until then.
4. **One rollout at a time.** Changes during a rollout, including its delay, are merged into exactly one more rollout afterwards. This is how a burst of leaves costs two rotations (4143:525-554).
5. A device whose `created_ts` changed counts as new (it may have lost its keys), and gets the key again.
6. A failed to-device request is only logged (`js:` ToDeviceKeyTransport.ts:164-177) and the devices are still recorded as served, so they get nothing until the next rotation. A flaw to avoid.

[recommend] for our implementation:

- State per device: `(user, device, member.id, created_ts)` → the last key index delivered. In the sticky format use `member.id` and **not** the event timestamp. js-sdk uses the timestamp (`js:` CallMembership.ts:391-397), so each hourly refresh and each camera toggle of anybody looks like a rejoin and rotates its key; harmless for us, but expect frequent new keys from js peers.
- Switch exactly *delay* after the first send attempt of the rotation finished, also if some devices failed. Retry failed devices with backoff (1, 2, 4 ... 30 s) with the *current* key, as long as they are members.
- Delay 5 s after a leave or a rotation; 0 for the first key.
- Never reuse the key of an earlier join.

### 3.4 Receiving

Checks, in this order:

1. Olm-encrypted, else drop (4143:497; `js:` ToDeviceKeyTransport.ts:206-212). In the SDK: `ToDeviceMessage.encryption_info` is `Some`.
2. `room_id` is the call's room (:225-235). Keys for other rooms may belong to another session of ours: route, do not reject globally.
3. `media_key` valid, or for the legacy type `keys`; `index` an integer 0-255; key non-empty.
4. `member_id`; for the legacy type `member.id`; else `sender:device` (:191, 245-256).
5. The sending user **and device** (from the encryption info, not the claimed ones) equal those of the member event that has this `member.id`, otherwise drop (4143:499-502). For state members the event is not encrypted, so compare with `sender` and `content.device_id`. js-sdk compares only the claimed values (`js:` RTCEncryptionManager.ts:231-236).
6. Trust: devices not cross-signed by their owner should be refused (4143:504; MSC4153). Diddy's setting decides: by default every attributable device, except users we verified whose identity changed or who use an unsigned device; with "Only verified devices" cross-signed ones only (`diddy:` diddy-core/src/call.rs:10-25).

**Early keys.** A key may arrive before the member event. Keep it and try again on every membership change (4143:521-523; `js:` RTCEncryptionManager.ts:212-224, 237-243). [recommend] Bound it: per `(user, device)` at most 8 keys, dropped after 2 minutes.

**Late or out of order.** js-sdk remembers per member and index the time of the last key and ignores older ones, but since the messages no longer carry a timestamp the time is that of arrival (`js:` ToDeviceKeyTransport.ts:195, utils.ts:36-49). So in practice **the last to arrive wins per index**. A key for a new index never invalidates others: old frames still in flight need the old one. Media names its key by index in the frame trailer.

**Which identity a key belongs to.** A key belongs to the member, and is installed for *every* LiveKit identity the member may have (`js:` RTCEncryptionManager.ts:244-246), see 4.5. The same goes for our own key and our own identity (:379-385).

### 3.5 Unencrypted rooms

No keys are made or sent, LiveKit is joined without E2EE (4143:588). In encrypted rooms the opposite: **ignore streams that are not encrypted** (4143:583-584).

### 3.6 LiveKit frame encryption

| Parameter | Value | Source |
|---|---|---|
| KDF | HKDF-SHA-256 over the raw key bytes. **Not PBKDF2**, which is for passphrases | 4195:656-660; `lkjs:` utils.ts `createKeyMaterialFromBuffer` |
| Salt | the 20 ASCII bytes `LKFrameEncryptionKey` | 4195:666; `lkjs:` constants.ts |
| Info | **128 zero bytes** (not empty) | `lkjs:` utils.ts `getAlgoOptions`; `fc:` .cc:241-246 |
| Output | 16 bytes, AES-128-GCM | 4195:664; `lkjs:` constants.ts `keySize: 128` |
| Key ring | 256 slots | 4195:665 |
| IV | 12 bytes: SSRC, RTP timestamp, timestamp - (counter mod 0xFFFF), each u32 big endian | `fc:` .cc:933-949. The receiver takes it from the frame, so only uniqueness matters |
| Additional data | the clear header bytes | `fc:` .cc:597-599 |
| Clear header | audio 1 byte; VP8 key frame 10, delta 3; VP9 0; H.264/H.265 up to 2 bytes into the first slice NALU. AV1 0 natively, but **livekit-client throws for encrypted AV1**, so do not publish AV1 in encrypted calls | `fc:` .cc:158-234; `lkjs:` constants.ts `UNENCRYPTED_BYTES`, worker/FrameCryptor.ts:953-965 |
| Frame | header, ciphertext with 16-byte tag, IV, `0x0C`, key index | `fc:` .cc:573-582, 616-639 |

H.264/H.265 frames additionally get emulation prevention over everything after the header. All of this is inside libwebrtc and livekit-client; it is listed for the test vectors and for debugging.

**`KeyProviderOptions` in livekit 0.9.7** (`lk:` livekit src/room/e2ee/key_provider.rs:23-49). The defaults do **not** fit:

| Field | Default | Must be | Why |
|---|---|---|---|
| `key_derivation_algorithm` | `PBKDF2` | **`HKDF`** | otherwise nothing can be decrypted by anybody |
| `key_ring_size` | 16 | **256** | a frame with index >= ring size is dropped as MissingKey (`fc:` .cc:776), while `set_key` wraps the index silently (`fc:` .h `SetKeyFromMaterial`) |
| `ratchet_salt` | `LKFrameEncryptionKey` | the same | |
| `ratchet_window_size` | 16 | **0** [recommend] | MatrixRTC never ratchets (4143:668-674). With a window, every undecryptable frame costs up to 16 derivations and decryptions, and afterwards writes the *old* material back into the slot (`fc:` .cc:852-895), which can overwrite a key that arrived meanwhile |
| `failure_tolerance` | -1 | -1 | -1 never marks a key invalid (`fc:` .h `DecryptionFailure`). js uses 10 (`lkjs:` constants.ts) and revives the slot when a key is set. Purely local, no effect on others |

Pass them through `RoomOptions.encryption = Some(E2eeOptions { encryption_type: EncryptionType::Gcm, key_provider })` (`lk:` livekit src/room/mod.rs:443-463). There is no key-size option in 0.9.7; the C++ default is 128 bits (`fc:` .h `KeyProviderOptions`), which is right.

**Traps in livekit 0.9.7:**

1. **The sending index is per track, not per key provider.** `KeyProvider::set_key` alone does not change what we encrypt with. Each local track's `FrameCryptor` has its own index, **starting at 0** (`fc:` .h `key_index_ = 0`; .cc:552, 575). To switch: `room.e2ee_manager().frame_cryptors()`, take those with our identity, call `set_key_index(i)` (`lk:` livekit src/room/e2ee/manager.rs:232; libwebrtc src/native/frame_cryptor.rs, `FrameCryptor::set_key_index`).
2. **A track published after a rotation starts at index 0**, encrypting with our first key if it is still in the ring. Newcomers cannot decrypt it and leavers can. Set the index right after `publish_track` returns and feed no media before. This includes `RoomEvent::LocalTrackRepublished`: after a full reconnect livekit republishes every track by itself (`lk:` livekit src/room/mod.rs:1742-1812), so set the index on that event too, and gate the media sources from `Reconnecting` until then.
3. Do not use `set_key_index(-1)`: the key would be the ring's latest, but the trailer would carry 255 (`fc:` .cc:552-575).
4. An unencrypted remote track gets no decryptor and simply plays (`lk:` manager.rs:147-149). In an encrypted call check `publication.encryption_type() != EncryptionType::None` before using a track, and say so to the user.
5. Missing key: outgoing frames are dropped, not sent in clear (`fc:` .cc:552-562). Incoming ones are dropped as well (:776-787).
6. State changes arrive as `RoomEvent::E2eeStateChanged { participant, state }`; `MissingKey` is reported once per transition, not per frame.
7. Data packets are encrypted with the index last set for *anybody* (`KeyProvider::get_latest_key_index`, key_provider.rs:92-96; e2ee/data_track.rs). MatrixRTC uses no data channel. Do not start without fixing that.
8. The ring cannot be emptied slot by slot. A new `KeyProvider` per `Room` is the way to forget keys. One provider can be shared by the connections to several SFUs, since identities are unique.

In the browser: the livekit-client `BaseKeyProvider` with `keyringSize: 256`, `ratchetWindowSize: 0`, and the key imported as an `HKDF` key (`lkjs:` KeyProvider.ts, `onSetEncryptionKey(key, identity, index)`). There the *key handler* of the identity has the current index, and setting a key also makes it current (`lkjs:` worker/ParticipantKeyHandler.ts, `setKey`). So on the web a new own key must only be **set** after the delay, while natively it can be set at once and *selected* after the delay.

---

## 4. LiveKit transport

### 4.1 Discovery

In this order:

1. `/versions` has `org.matrix.msc4143.stable`: `GET /_matrix/client/v1/rtc/transports`, answer in **`transports`** (4143:387-410; `js:` ../client.ts:6513-6519).
2. `/versions` has `org.matrix.msc4143`: `GET /_matrix/client/unstable/org.matrix.msc4143/rtc/transports`, answer in **`rtc_transports`** (4143:815-817; :6520-6527).
3. `.well-known/matrix/client`, `org.matrix.msc4143.rtc_foci` (also `m.rtc_foci` in 4195@2024-12): an array of the same objects.

```json
{
  "transports": [
    { "type": "m.livekit", "url": "wss://matrix-rtc.example.com", "livekit_service_url": "https://matrix-rtc.example.com/livekit/jwt" },
    { "type": "livekit", "url": "wss://matrix-rtc.example.com", "livekit_service_url": "https://matrix-rtc.example.com/livekit/jwt" }
  ]
}
```

(the configuration that `jwt-doc:` deployment.md, "Supporting older clients", recommends)

- Ordered by the server's preference (4143:405). Selection: first `m.livekit`, else first `livekit` (`js:` LivekitTransport.ts:143-150).
- A transport has `url` (the SFU, use the client-server token endpoint), `livekit_service_url` (the token service, use its endpoints), or both (`js:` LivekitTransport.ts:91-104).
- MSC4195's final text has only `url`, plus `server_name` where the SFU belongs to another server (4195:73-152).
- The well-known way was dropped from the MSC (4143:724-732) and from Element Call 0.24, while Element Web and Element X keep it as a fallback (`ec-doc:` v0.24.0). Keep it as the last step: many servers have only that.
- An empty list differs from "endpoint missing": the first means no SFU, though the well-known may still name one. [recommend] Fall back in both cases.

### 4.2 Token from the homeserver (current)

`POST /_matrix/client/v1/rtc/livekit/get_token` when `/versions` has `org.matrix.msc4195.stable`, else `POST /_matrix/client/unstable/io.element.msc4195/rtc/livekit/get_token`. The unstable form has no flag of its own: just try (`js:` ../client.ts:6549-6561; 4195:912-926).

```json
{
  "server_name": "bob.example",
  "url": "wss://livekit.bob.example",
  "room_id": "!room:example.com",
  "slot_id": "m.call#ROOM",
  "member_id": "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10"
}
```

→ `{ "jwt": "..." }`. No SFU address comes back; it is the `url` we sent.

- `member_id` is always **our own**, also for somebody else's SFU (4195:268).
- `server_name`: from the publisher's transport, else the domain of the publisher's `sender`; omit it for our own server (4195:276-281).
- Our homeserver forwards the request over federation for a remote server (4195:324-370). Synapse does that itself since 1.167.0 (`jwt-doc:` how-it-works.md).
- One token per SFU serves publishing and subscribing (4195:283-286).

| Answer | Meaning |
|---|---|
| 403 `M_FORBIDDEN` | we, or the remote server, are not in the room (4195:304-307, 347-351) |
| 400 `M_INVALID_PARAM` | `url` is not one of that server's SFUs (4195:308) |
| 502 `M_UNKNOWN` | the remote server failed (4195:355) |
| 404 `M_UNRECOGNIZED` | no support → 4.3 |
| 429 | rate limited |

### 4.3 Token from the service (legacy)

First an OpenID token: `POST /_matrix/client/v3/user/{userId}/openid/request_token`, body `{}`, answer `access_token`, `token_type: "Bearer"`, `matrix_server_name`, `expires_in` (seconds) ([client-server API](https://spec.matrix.org/v1.19/client-server-api/#post_matrixclientv3useruseridopenidrequest_token)).

**`POST {livekit_service_url}/get_token`** (4195@2026-06:174-230):

```json
{
  "room_id": "!room:example.com",
  "slot_id": "m.call#ROOM",
  "openid_token": { "access_token": "...", "token_type": "Bearer", "matrix_server_name": "example.com", "expires_in": 3600 },
  "member": { "id": "...", "claimed_user_id": "@alice:example.com", "claimed_device_id": "ABCDEFGHIJ" }
}
```

**`POST {livekit_service_url}/sfu/get`** (body as in `rc:` 5.4; the MSC draft of 2024 described a different body that was apparently never deployed):

```json
{
  "room": "!room:example.com",
  "openid_token": { "access_token": "...", "token_type": "Bearer", "matrix_server_name": "example.com", "expires_in": 3600 },
  "device_id": "ABCDEFGHIJ"
}
```

Both answer `{ "url": "wss://livekit.example.com", "jwt": "..." }`. Both also take `delay_id`, `delay_timeout`, `delay_cs_api_url` for delegation (4195@2026-06:183-186); leave them out.

| | `/get_token` | `/sfu/get` |
|---|---|---|
| Identity in the token | `H([user, claimed_device_id, member.id])`, the retired 3-part hash (`rc:` 5.4; the derivation in 4195@2026-06, appendix) | `user:device`, plain (`rc:` 5.4) |
| Slot | as given | the room's call |
| Errors | 400 `M_BAD_JSON`, 401 `M_UNAUTHORIZED`, 429 `M_LIMIT_EXCEEDED`, 403 `M_USER_LIMIT_EXCEEDED`, 500 `M_UNKNOWN` (4195@2026-06:241-247) | not specified |

lk-jwt-service 0.11.0 still serves these endpoints, runs only as an application service, and lets remote users **subscribe but not publish** there (`jwt-doc:` security.md). Self-hosters run old versions for years; keep both.

**Security.** `livekit_service_url` of *another* member is chosen by that member, and we send it an OpenID token, with which its holder can pose as us towards any service that accepts Matrix OpenID, other token services included. [recommend] Only `https`; no redirects; a fresh OpenID token per host and join, never reused for another host; prefer 4.2 whenever the transport has a `url`, because then nothing of ours goes to a third party. Rocket.Chat additionally sends tokens only to hosts named by the member's homeserver (`rc:` 5.4).

### 4.4 Which way to get a token

Element Call uses the legacy endpoint for its own SFU in the state format, and for remote SFUs tries the newer endpoint first and falls back to the legacy one (`ec-doc:` docs/matrix_rtc_modes.md; since 0.30.0 it prefers the client-server endpoints when possible). [recommend], consistent with that and with the identities others expect:

| Connection | Our format | Order |
|---|---|---|
| Our own SFU, publishing | state | `livekit_service_url` present → `/sfu/get`, publish both `url` and `livekit_service_url`. Only `url` → 4.2, publish `url` |
| | sticky | `url` present → 4.2, publish **only** `type` and `url`. Only `livekit_service_url` → `/sfu/get`, publish only that |
| Somebody else's, subscribing | any | transport has `url` → 4.2 with `server_name`; on 404 `M_UNRECOGNIZED`, or if there is no `url`: `/get_token`, then `/sfu/get` on any error |

Reason for the first two rows: others compute our identity from what we publish (4.5). In the state format the plain identity is the only one that clients before the hashed derivation understand (`rc:` 4.1), and js-sdk 45.4 accepts it whenever `livekit_service_url` is published. **What we advertise and how we got the token must match**, or everybody sees an unknown participant and hears nothing.

On a subscribe-only connection our identity does not have to match anything, but peers should warn about participants they cannot map (4195:879-882; 4143:758-765).

If a remote SFU refuses us, keep the call and mark the affected members; retry when the set of SFUs changes and with backoff.

### 4.5 Participant identity

`H(array) = unpadded_base64(SHA-256(UTF-8(canonical JSON of the array of strings)))`, standard alphabet (4195:214-222, 944-947).

Candidates for a member; a LiveKit participant belongs to the member if its identity equals any of them (`js:` CallMembership.ts:147-160, 182-186; `ec-doc:` v0.29.0 "For each member, aggregate tracks from all matching participants"):

| Published transport has | Candidate |
|---|---|
| `url` | `H([sender, member_id])` |
| `livekit_service_url` | `sender:device_id` |
| `livekit_service_url`, sticky member of the unstable type | additionally `H([sender, device_id, member_id])`, used by clients until autumn 2026 (`rc:` 4.1) |

`member_id` is `member.id`, or in the state format `membershipID`, default `sender:device_id`. A state member with only `url` therefore has `H([sender, "sender:device"])`.

Use `sender`, never a claimed user id (4195:224-226). Two members with the same candidate are impossible for honest clients; on a collision prefer the newer membership.

Our own identity: read `sub` from the JWT payload (base64url, no signature check needed) *before* connecting. If it is not among the candidates that our published membership implies, that is a configuration error worth logging. The own key must be set for this identity, because livekit takes the sender's identity from the server's join answer (`lk:` livekit src/room/mod.rs:613-627; e2ee/manager.rs:167).

### 4.6 LiveKit room name

Take it from the token (`video.room`); never derive it. The derivation is the server's business (4195:171-205), and lk-jwt-service now also mixes in its server name (`jwt-doc:` how-it-works.md, "Several homeservers sharing one SFU"). `livekit_alias` is a relic (2.1).

### 4.7 Multi-SFU

- Publish on one SFU only: our homeserver's if it has one (4195:126-129).
- Connect to the SFU of every other joined member, one connection per distinct SFU, subscribe there (4195:276-286). Key for "the same SFU": the normalised `url`; for transports with only a service URL the `url` from the token answer. Members naming the same SFU by `url` and by service URL must end up on one connection, or our two connections with one identity would kick each other out.
- Our own server has no SFU: publish on another member's SFU, with `server_name` in our transport (4195:127-152). Only works if that server allows it. MSC4595 made that optional, and lk-jwt-service 0.11 **denies it by default** (`jwt-doc:` release v0.11.0). Check `canPublish` in the token's `video` grant before publishing, and tell the user that they can only listen.
- Close a connection when no member uses it any more, after a pause (say 10 s), since memberships flicker.
- Privacy: each SFU sees our IP address, and each member can name an SFU of their own (4195:833-849).
- Only connect to `wss:` URLs taken from other people's events.

### 4.8 MSC4512 and other current additions

- **4512** (open): homeservers may hand path prefixes to application services. lk-jwt-service uses it to serve the endpoints of 4.2. Invisible to clients.
- **4502** (open): membership queries for application services. Invisible to clients.
- **4595** (open): see 4.7.
- **4515, 4533** (open): widget actions for the transport list, the token and delegation. Only for hosts of widgets.
- **4519**: transports registry, an intermediate home of `/rtc/transports`; the merged 4143 contains the endpoint itself.

---

## 5. Notifications

### 5.1 The event

Type `org.matrix.msc4075.rtc.notification`. What js-sdk 45.4 sends (`js:` MatrixRTCSession.ts:765-823):

```json
{
  "slot_id": "m.call#ROOM",
  "m.mentions": { "user_ids": [], "room": true },
  "notification_type": "ring",
  "m.relates_to": { "rel_type": "m.reference", "event_id": "$our_member_event" },
  "sender_ts": 1798380000000,
  "lifetime": 90000,
  "m.call.intent": "audio",
  "msc4354_sticky_key": "m.call#ROOM"
}
```

The final 4075 text has only `slot_id`, `sender_ts`, `lifetime`, `m.mentions` and `sticky_key` (4075:24-52). The other three are leftovers (4075:545-552) **that receivers still need**:

- `notification_type` (`ring`, `notification`): ruma refuses to parse the event without it (`ruma-events:` rtc/notification.rs), so Element X would not ring (`diddy:` diddy-core/src/call.rs, doc of `plan_join`).
- `m.relates_to` to our own member event: Element Web shows nothing without it (`rc:` 6.1). In the state format it is the id of the state event.
- `m.call.intent`: `audio` or `video`.

Trap: ruma's `RtcNotificationEventContent` has the type `m.rtc.notification`, not the one on the wire. **Send raw** under `org.matrix.msc4075.rtc.notification`. `RtcDeclineEventContent` has the right type but no sticky key.

- `lifetime`: 90 s recommended, at most 2 min (4075:30-31).
- Sticky for `lifetime + 20 s` (`js:` MatrixRTCSession.ts:808-810). Without sticky support as a normal event. Encrypted in encrypted rooms (4075:80); `send_raw` does that.
- `m.mentions`: either the room or users (4075:32-35). js-sdk always mentions the room, which only counts if the sender has the `notifications.room` level, 50 by default (4075:102). In a one-to-one room [recommend] name the other person in `user_ids`, and additionally set `room: true` only if our level allows it.

### 5.2 Who sends it, and when not

- Only who **starts** the session: our own membership has appeared, and nobody was joined before (`js:` MatrixRTCSession.ts:917-932; 4075:141). It is decided once per join; as soon as anybody else is in, the duty is gone.
- After our member event has been accepted, because it is referenced.
- Not when joining a running call, not when answering, not again on a rejoin after a connection loss, not while another active invitation for the slot exists (4075:139-141).
- `ring` for a one-to-one room, `notification` otherwise (`diddy:` `call_kind`; Element Call does the same for its DM intents, `rc:` 6.1).
- Whether "nobody joined" is true needs a settled view: after a start wait for the sticky events of the first sync, or two calls start side by side.

**Withdrawing**: the same sticky key and nothing else in the content, with at least the same sticky duration (4075:143-145). js-sdk recognises a content with only `msc4354_sticky_key` (`js:` types.ts:259-264); `isWithdrawal` there does not know the stable spelling, so **send only the unstable key in a withdrawal**. Withdraw when we leave and nobody else is in the call (4075:147-148), and when the ring times out.

### 5.3 Receiving

Ring or notify if all hold (4075:87-135; `js:` types.ts:299-455):

1. The sender is not us (on any of our devices).
2. We are mentioned: in `user_ids`, or `room: true` and the sender may mention the room.
3. Not expired: `end = min(basis + min(lifetime, 120 s), now + 120 s)`, where the basis is `sender_ts`, unless it is **later** than `origin_server_ts` by more than 20 s; then `origin_server_ts` (`js:` types.ts:239-249; 4075:122-125, 552).
4. If sticky: it is the current entry for `(sender, type, slot)`, and not a withdrawal.
5. The slot is open (js-sdk's parser requires that; Element Web does not, `rc:` 6.1). For a call in the state format there is no slot: do not require one.
6. We are not joined to the slot on any device, and did not leave it after the notification was sent.
7. We have not declined it.

A notification without `slot_id` belongs to the slot of the member event it references (`js:` types.ts:283-318).
Only rooms of two should ring, whatever the sender asks for (`diddy:` diddy-core/src/incoming_call.rs, `incoming_kind`).
Push rules `.org.matrix.msc4075.rule.rtc.invite_for_me` and `.invite_for_room` (4075:239-302) do not work on the server in encrypted rooms (4075:334-336). The room's mute has to be respected by us.

Which format to answer in: that of the members in the call. Diddy today takes `notification_type` as the sign for the state format (`diddy:` incoming_call.rs, `is_legacy_format`). **js-sdk now sends the same content in both modes**, so this no longer holds: resolve `m.relates_to.event_id`, or look at who is joined.

### 5.4 Declining

```json
{
  "type": "org.matrix.msc4310.rtc.decline",
  "content": {
    "m.relates_to": { "rel_type": "m.reference", "event_id": "$notification" },
    "msc4354_sticky_key": "$notification"
  }
}
```

Sticky for 2 min, a normal event without support (`js:` ../client.ts:4156-4172). Our other devices stop ringing on it. The caller stops when the other person of a one-to-one call declines. In a group a decline changes at most that person's display (4310:80-90). Accepting has no event of its own: joining is the answer.

### 5.5 Legacy

`org.matrix.msc4075.call.notify` with `{ "application": "m.call", "m.mentions": {...}, "notify_type": "ring"|"notify", "call_id": "" }` (`js:` types.ts:163-175). Element Call stopped sending it in 0.17.0 (`ec-doc:`), js-sdk 45.4 does not send it. Do not send it; reading it is optional.

---

## 6. Reactions and raised hand

There is **no MSC and no permissively licensed implementation**. What is public:

- The event types exist and are asked for by Element Call: `io.element.call.reaction`, separate from `m.reaction` because it can be sent several times to one event; `m.reaction` raises the hand and a redaction lowers it (`sdk:` ../bindings/matrix-sdk-ffi/src/widget.rs:182-195, comments).
- Content fields `emoji` and `name` (`sdk:` ../bindings/matrix-sdk-ffi/src/room/message_like_events.rs, test type; `diddy:` diddy-call/src/reactions.rs, module doc).
- Relations and the emoji of the hand (`rc:` README.md, "Hands and reactions").

| | Event | Content |
|---|---|---|
| Raise | `m.reaction` | `{ "m.relates_to": { "rel_type": "m.annotation", "event_id": "$member", "key": "🖐️" } }` |
| Lower | redaction of that event | |
| React | `io.element.call.reaction` | `{ "m.relates_to": { "rel_type": "m.reference", "event_id": "$member" }, "emoji": "👍", "name": "thumbsup" }` |

- `$member` is the **sender's own current** member event: the state event id, or the sticky event id. Only count events that relate to a membership of their own sender (`rc:`).
- Every refresh gives the member event a new id. A raised hand has to be raised again on the new event and the old reaction redacted, since readers count only hands on the current one (`rc:`). When reading, [recommend] accept a hand on any event id seen for the current membership chain of that member, so that it does not drop for a moment.
- The key is U+1F590 U+FE0F. Compare without the variation selector.
- Encryption: `m.reaction` is always sent in clear, also in encrypted rooms (`sdk:` matrix-sdk/src/room/futures.rs:403-407), so the server sees who raises a hand. `io.element.call.reaction` is encrypted by `send_raw`, but its `m.relates_to` stays outside in clear (`sdk:` matrix-sdk-crypto/src/olm/group_sessions/outbound.rs:592-596).
- Late joiners learn raised hands from the relations of the member event (`/relations`, or the timeline).

**Not verified**: how long Element Call shows a reaction, its list of names and sounds, whether it limits the rate, whether it accepts hands on superseded events, and behaviour in sticky mode. Diddy's present values come from the AGPL crate (`KNOWN_REACTIONS`, `DEFAULT_REACTION_ACTIVE_MS`) and **must be chosen anew**: the emoji and names on our own, an unknown `name` treated as generic. Confirm the rest by watching a call, not by reading the source.

---

## 7. Call intent and other optional fields

| Field | Where | Values | Use |
|---|---|---|---|
| `application.intent` | sticky | `m.audio`, `m.video` | whether the member joins with video; update it when the camera is switched (4196:92-95) |
| `application."m.call.intent"` | sticky, older clients | `audio`, `video` | read as fallback, `intent` wins (`js:` CallMembership.ts:285-287) |
| `m.call.intent` | top level, state and notification | `audio`, `video` | the same |
| `application.capabilities` | sticky; `capabilities` at top level in state | `m.render_audio`, `m.render_video`, `m.exposes_e2ee` | absent = unknown; present without a value = not supported (4196:96-109). Warn if somebody has `m.exposes_e2ee` |
| `leave_reason` | sticky leave | 1.4 | |

- Map `audio`→`m.audio`, `video`→`m.video` on reading, keep unknown strings, and map back for the state format (`js:` CallIntent.ts).
- The intent of the call is the common value of all who state one, else unknown (`js:` MatrixRTCSession.ts:681-690). If all others say audio, join without a camera track by default. A video intent must not turn the camera on without the user (4196:136-140, 232-242).
- Each update is a full member event. Switching the camera quickly should be merged (say 2 s), as every update costs js peers a key rotation (3.3).

---

## 8. What the pinned SDK offers

matrix-rust-sdk rev `b57870d3`. Everything below exists natively and on wasm32 unless stated; futures are `Send` natively and not on wasm (`sdk:` matrix-sdk-common/src/lib.rs, `boxed_into_future!`, `BoxFuture`), so traits of ours need the same split.

### 8.1 Features to enable

- `matrix-sdk-ui/unstable-msc4354` turns on `matrix-sdk/unstable-msc4354` and `ruma/unstable-msc4480` (Cargo.toml of matrix-sdk-ui:28, matrix-sdk:103, matrix-sdk-base:81). Diddy's workspace has it natively. `RoomListService` then enables the extension by itself (`sdk:` matrix-sdk-ui/src/room_list_service/mod.rs:182-189).
- `matrix-sdk/experimental-send-custom-to-device` (matrix-sdk/Cargo.toml:59). `diddy-core` and `diddy-to-device` enable it already, `diddy-call` only for wasm. Whichever crate gets the Matrix port has to list it for native builds as well.
- `ruma/unstable-msc4075, 4140, 4143, 4195, 4310, 3401` are on in the SDK's workspace.

### 8.2 Sticky events

- `Room::sticky_events(&self) -> &StickyEvents` (matrix-sdk-base/src/room/mod.rs:160; through `Deref` on `matrix_sdk::Room`).
- `StickyEvents::live(&self) -> Vec<StickyEvent>`, `unexpired(&self) -> Vec<StickyEvent>` (with removals), `subscribe(&self) -> broadcast::Receiver<StickyEventsUpdate>` (matrix-sdk-base/src/sticky/mod.rs:247-265). Channel of 32; after `Lagged` read `live()` again.
- `StickyEvent { key: StickyKey { sender, event_type, sticky_key }, event_id, kind, expires_at }`, `raw()`, `encryption_info() -> Option<&Arc<EncryptionInfo>>` (:80-118).
- `StickyEventsUpdate { added, updated, removed }`; `RemovalReason::{Expired, Replaced, RoomLeft}` (:120-159).
- Handles: ordering, ties, tombstones, expiry timer, waiting for room keys, both spellings of the sticky key (map.rs, decrypt.rs, extract.rs:113-117).
- Does not: redactions (1.5); persist anything (mod.rs:29-30); our own events before they come back through sync.
- Up to 5000 entries per room.

### 8.3 Sending

- `Room::send_raw(&self, event_type: &str, content: impl IntoRawMessageLikeEventContent) -> SendRawMessageLikeEvent` (matrix-sdk/src/room/mod.rs:2819), with
  `.with_sticky_duration(Duration)`, `.with_transaction_id(&TransactionId)`, `.with_request_config(RequestConfig)`, `.into_delayed(Duration)` (matrix-sdk/src/room/futures.rs:187-254). Result: `SendMessageLikeEventResult { response, encryption_info }`; delayed: `send_delayed_event::msc4140::Response { delay_id }`. Encrypts if the room is.
- `Room::send_state_event_raw(&self, event_type: &str, state_key: &str, content: impl IntoRawStateEventContent) -> SendRawStateEvent` (room/mod.rs:3517), `.into_delayed(Duration)` (futures.rs:566).
- `Client::update_delayed_event(&self, delay_id: String, action: UpdateAction, request_config: Option<RequestConfig>) -> Result<Response>` (client/mod.rs:3358). `UpdateAction::{Restart, Send, Cancel}`. Sends the access token.
- `Client::supports_sticky_events(&self) -> HttpResult<bool>` (client/mod.rs:3332); `Client::unstable_features(&self) -> HttpResult<BTreeSet<FeatureFlag>>` (:2878); `Client::homeserver_capabilities()` (:743). ruma has no type for `m.delayed_events`: read the raw value (`Capabilities::get`, `ruma-client-api:` discovery/get_capabilities.rs:251).

Gaps:

- `into_delayed` and `update_delayed_event` know only the new endpoints. For older servers (1.7) ruma has `delayed_events::delayed_state_event::msc4140`, `delayed_message_event::msc4140` and `update_delayed_event::msc4140_v1`, sent with `Client::send`. That covers the state format. For sticky leaves the old request has no sticky field and the SDK's encryption step is private (futures.rs:381), so treat such a server as having no delayed sticky events.
- ruma maps only `ORG.MATRIX.MSC4140_DELAY_TOO_LARGE`, not `M_DELAY_TOO_LARGE` (`ruma-common:` api/error/kind.rs:866). Compare the errcode as a string.
- `CallMemberEventContent` (ruma) has no `membershipID`, and calls `multi_sfu` a custom value. Write the state event as raw JSON.

### 8.4 To-device

- `Client::send_encrypted_to_device(&self, event_type: &ToDeviceEventType, recipients: BTreeMap<OwnedUserId, Vec<DeviceIdOrAllDevices>>, content: Raw<AnyToDeviceEventContent>) -> Result<BTreeMap<OwnedUserId, Vec<OwnedDeviceId>>>` (matrix-sdk/src/encryption/mod.rs:1025). Returns who did not get it. Always `CollectStrategy::AllDevices`.
- `Encryption::encrypt_and_send_raw_to_device(&self, recipient_devices: Vec<&Device>, event_type: &str, content: Raw<AnyToDeviceEventContent>, share_strategy: CollectStrategy) -> Result<Vec<(OwnedUserId, OwnedDeviceId)>>` (:2432). For Diddy's trust setting: `AllDevices` or `IdentityBasedStrategy`. The latter fails as a whole while our own device is unverified (`sdk:` matrix-sdk-crypto/src/session_manager/group_sessions/share_strategy.rs:598-613).
- `Encryption::get_user_devices(&self, user_id: &UserId) -> Result<UserDevices>` (:1399).
- `Client::subscribe_to_custom_to_device_messages(&self, event_types: Vec<ToDeviceEventType>) -> impl Stream<Item = ToDeviceMessage>` (client/mod.rs:1575). `ToDeviceMessage { raw, encryption_info: Option<EncryptionInfo> }`; `None` = arrived in clear. Subscribe **before** our membership is sent; nothing is replayed.
- `EncryptionInfo { sender, sender_device, verification_state, algorithm_info, .. }` (matrix-sdk-common/src/deserialized_responses.rs:334). `VerificationState::Unverified(VerificationLevel::{UnverifiedIdentity, VerificationViolation, UnsignedDevice, None(..), MismatchedSender})` maps onto Diddy's rules (3.4, 6).

Behaviour worth knowing:

- Both send functions claim one-time keys for **all** devices of the users that lack a session, not just the recipients (:2441-2444), behind one lock. This is the slow part of a join: `/keys/query` and `/keys/claim` are federated. It can be done ahead (9.3), though `claim_one_time_keys` is crate-private.
- `encrypt_and_send_raw_to_device` uses `send_inner` with short retries, which **does not refresh an expired access token**; that lives in `Client::send` (client/futures.rs:130-210). The devices then come back as failures. Diddy's vendored copy works around this today (#839, root Cargo.toml). Do an authenticated `Client::send` request first (the OpenID or token request does that), and retry failures once.
- One content per call. Two event types (3.1) = two calls.

### 8.5 Transports, token, OpenID

- `Client::discover_rtc_transports(&self) -> HttpResult<Option<Vec<RtcTransport>>>` (client/mod.rs:3208): cached, with the well-known fallback. `reset_rtc_transports()` (:3176).
  **It asks only the unstable endpoint** (:3164-3169), although ruma has `rtc::transports::v1` with `transports`. On a server that offers just the stable one it reports "not implemented". Send `transports::v1::Request` ourselves when `org.matrix.msc4143.stable` is advertised.
- `RtcTransport::{LiveKit(LiveKitRtcTransport { url, service_url }), LegacyLiveKit(..), _Custom}` (`ruma-client-api:` rtc.rs). An `m.livekit` entry **without** `url` fails to parse, and with it the whole answer.
- `Client::rtc_livekit_get_token(&self, url: String, room_id: OwnedRoomId, slot_id: String, member_id: String, server_name: Option<OwnedServerName>) -> HttpResult<Response { jwt }>` (:3237). Picks stable or unstable by `/versions`.
- `Client::rtc_livekit_delegate_delayed_leave(&self, url, room_id, slot_id, member_id, delay_id)` (:3273).
- OpenID: `Client::send(ruma::api::client::account::request_openid_token::v3::Request::new(user_id))`; the widget driver does the same (matrix-sdk/src/widget/matrix.rs:84-91).
- Requests to `livekit_service_url` need an HTTP client of our own (`reqwest`, also on wasm; the service sends CORS headers, `rc:` 5.4).

### 8.6 Reading calls

- State format: `Room::has_active_room_call()`, `active_room_call_participants() -> Vec<OwnedUserId>`, `is_device_in_active_room_call(user, device)`, `active_room_call_consensus_intent()` (matrix-sdk-base/src/room/call.rs:46-77). They need `scope: m.room`, and lose memberships that ruma cannot parse. Good for the room list, not for the call itself: there use `Room::get_state_events(StateEventType::CallMember)` as raw JSON plus an event handler or `subscribe_to_updates()`.
- Sticky format: nothing beyond the map.
- Encryption of the room: `Room::latest_encryption_state()` (matrix-sdk/src/room/mod.rs:1247).

### 8.7 Widget driver as a model

`sdk:` matrix-sdk/src/widget/matrix.rs (Apache-2.0) shows each step in small functions: sending with sticky duration and delay (:252-327), merging sticky updates and the timeline without duplicates (:360-414), cleartext to-device filtering (:423-499), and encrypted to-device sending (:504-584). It may be reused under its licence.

---

## 9. Joining: what depends on what (#1000)

### 9.1 Steps

| # | Step | Needs | Network |
|---|---|---|---|
| A | encryption state, power levels, members in the call, format | local store | none |
| B | server features, capabilities, transports | nothing | cached; warm them after login |
| C | member id, own key (32 bytes, index 0) | nothing | none |
| D | subscribe to key messages, sticky updates, state | nothing | none |
| E | open the slot (sticky, if missing) | A | 1 request |
| F | schedule the delayed leave | A, C (member id) | 1 request |
| G | send our membership | B (transport), C, **F finished**, E finished | 1 request |
| H | get our SFU token | B, C | 1-2 requests |
| I | connect to our SFU (WebSocket, ICE, DTLS) | H; key provider made beforehand | seconds |
| J | device lists and Olm sessions of the members | A | 0-2 federated requests |
| K | send our key | A, C, J | 1 request per 250 devices |
| L | set our key for our identity | C, identity (from H, or computed) | none |
| M | publish | I, L, and the gate of 9.2 | 1 round trip |
| N | tokens and connections to the other SFUs | A, B, C | per SFU |
| O | peers' keys | G, then their sync and their sending | 0.2 s to seconds |
| P | notification | G (event id) | 1 request |

### 9.2 What may overlap, and what must hold

**The token does not need our membership.** The homeserver checks only that we are in the room; it cannot read the encrypted member event (4195:866-870). MSC4195's own diagram fetches the token and connects *before* sending the membership (4195:393-406). So H and I depend on neither F, G nor K, and connecting can run beside the sending of keys. That is #1000.

Three chains can run side by side after A-D:

```
chain 1:  F ──► G ──► P            (visible to others; peers start sending us their keys)
chain 2:  H ──► I ─────────┐
chain 3:  J ──► K ─────────┼──► M  (publish)
chain 4:  N (each SFU by itself; frames without a key are dropped until O)
```

Invariants:

1. **Nothing unencrypted, ever.** In an encrypted room `RoomOptions.encryption` is set *at connect time*; it cannot be added later (`lk:` e2ee/manager.rs:69-70). Decide A before I. If the encryption state is unknown, ask the server, and treat an error as encrypted.
2. **L before M.** With no key the cryptor drops frames, so a mistake costs sound, not secrecy (3.6, trap 5). The cryptor is attached in `publish_track` right after the sender is created, without an await in between, and RTP flows only after the following negotiation (`lk:` livekit src/room/participant/local_participant.rs:454-513). Feeding the source only after `publish_track` has returned and the index is set makes this independent of that detail.
3. **F before G**, or a crash leaves a ghost.
4. **G as early as possible.** O is the longest wait for *hearing* others, and it starts with G. Do not make G wait for I. If I fails for good, leave at once (send the delayed leave).
5. **K before M, with a limit.** Others can decrypt our first frame only if the key got there first. Wait for K to finish before *feeding media*, but not longer than about 2 s; then start, and let retries catch up. Late keys lose sound for a moment, or video until the next key frame; they never break the stream.
6. K may come before G: receivers must store keys without a membership (4143:521), js-sdk does. But a peer that has not yet joined the session itself is not listening.
7. A member that appears during the join gets the first key like any newcomer. K has to look at the member list again before it finishes.
8. **One abort path.** If the user cancels, or one chain fails: stop the media sources, close the rooms, send the leave, stop the restarts, in this order, and wait for the tasks. The leave must also be sent if G's request is still in flight: wait for its result, or schedule the leave afterwards.
9. The order *delayed leave restart* → *membership refresh* (1.7) also applies to a slow join: if G takes longer than half the delay, restart first.

### 9.3 Ahead of time

- After login, and again when `/versions` changes: B.
- When a room with a running call is opened, or rings: J. `get_user_devices` for its members; there is no public function to claim one-time keys alone.
- Microphone, speakers and camera are opened in parallel already (`diddy:` diddy-call/src/session.rs, `join`).
- The HTTP client for token services is shared, so that TLS and connections are reused.

---

## 10. What Diddy needs from the replacement

From the uses in `diddy:` diddy-call and diddy-core:

- join with format, slot, one-to-one or group, announce or not, intent; leave with a guarantee that the leave was attempted (`LEAVE_WITHIN`, 45 s);
- watch: member list with user, device, member id, format; status connecting / calling (ringing) / connected / degraded / ended with a reason (declined, unanswered, others left, slot closed, connection lost, refused, never connected, no token endpoint);
- observe rooms without joining, cheaply, for many rooms;
- publish microphone, camera, screen, screen sound as tracks fed with PCM and I420, with limits per encoding, mute, unpublish, statistics; subscribe with demand (size, on/off) per stream;
- per member: media connected or not, key received or refused and why, streams;
- a filter on the state memberships before the session sees them (`membership_hold`);
- hand and reactions; notification, withdrawal, decline of our ring, timeout;
- media key trust: all attributable devices, or verified only, changeable per join;
- `Room` access for round-trip statistics.

[recommend] Split: a pure core (membership parsing, sticky/state merge, joined rules, expiry, key schedule, delayed-leave state machine, identity hash, ring rules) that takes events and a clock and returns actions, checked with `diddy-spec`; a Matrix port (8.) and a media port (LiveKit native, livekit-client on the web). The two traps of 3.6 (index per track, set versus select) belong into the media port, so that the core has one operation "encrypt with index i from now on".

---

## 11. Uncertain or contradictory

1. **Slot id** `room` (MSC) against `ROOM` (js-sdk, exact match). Sending the MSC's value hides us from Element Call in sticky mode (1.2).
2. **Slot required or not**: MSC yes, js-sdk only if a slot event exists (1.1). Whether Element Call opens the slot itself is not documented.
3. **js-sdk 45.4 requires fields the MSCs dropped**: `member.user_id`, `member.device_id`, `member.claimed_device_id`, `msc4354_sticky_key`. Following the MSCs alone gives a client that Element Call ignores.
4. **Key size** 16 (note in the MSC) against 32 (MSC rule, js-sdk code). **Base64** unpadded (MSC) against padded (js-sdk code). Accept all.
5. **Delay before using a new key**: 5 s (MSC), 1 s (js-sdk default), 5 s (Element Call embedded). What Element Call on the web configures today is unknown.
6. **Notification clock rule.** The MSC and js-sdk fall back to `origin_server_ts` only if `sender_ts` is too far *ahead*. ruma's `expiration_ts` and Diddy's `expires_at_ms` do so in both directions. For a sender whose clock is 10 minutes slow, js-sdk treats the ring as expired, and we would ring.
7. **`notification_type` as a sign of the format** (Diddy's assumption) no longer holds (5.3).
8. **`/sfu/get` body and identities** of both legacy endpoints: only `rc:`. Confirm against a real lk-jwt-service 0.4.4, 0.10 and 0.11.
9. **Retired 3-part identity**: when exactly clients stopped using it, and whether sticky members with the unstable type still exist in the wild.
10. **Mode of old Element Call builds**: key ring size and ratchet window of deployed versions are not documented. Starting at index 0 is the known-good choice.
11. **Reactions**: see 6.
12. **Element X.** Which js/ruma generation the current apps embed was not checked; Diddy's notes say they need `notification_type` and the state format.
13. **Synapse and the dedicated delayed-event endpoint**: the release notes do not say since when; feature-detect.
14. **The stable names of sticky events** (`sticky_duration_ms`, `sticky`, `sticky_key`): no source shows a server or SDK using them yet, though the MSC is merged. The Rust SDK reads only `msc4354_sticky`.
15. **Remote publishing** default flipped between lk-jwt-service 0.10 (allowed) and 0.11 (denied).
16. **`livekit_alias`** was removed and reintroduced by Element Call; why is not stated.
17. MSC4075 and MSC4480 are not merged, their formats may still change.

---

## 12. Test vectors

Computed for this document with the scripts below (Python standard library, and WebCrypto in Node 24 as an independent second implementation; the HKDF values agree).

### 12.1 Identity and room name

| Case | Canonical JSON | SHA-256 | Unpadded base64 |
|---|---|---|---|
| Room name, MSC vector | `["!roomid:example.com","slot1234"]` | `3bce37ed6dfe8e6ccc563a083f7b4dc1b9be5f11d093688aa4e03b6aac37a927` | `O8437W3+jmzMVjoIP3tNwbm+XxHQk2iKpOA7aqw3qSc` |
| Identity, MSC vector | `["@alice:example.com","memberABC"]` | `337567b0b5eb91bc480c83573bae2ef0f6731720fd6581624142d1d9db21598b` | `M3VnsLXrkbxIDINXO64u8PZzFyD9ZYFiQULR2dshWYs` |
| Identity, UUID | `["@alice:example.com","2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10"]` | `1da46caf9ad8f73e7628831dc6b9cf3847803c8b7a1c85201d3de3337d9c48f5` | `HaRsr5rY9z52KIMdxrnPOEeAPIt6HIUgHT3jM32cSPU` |
| Identity, escapes: member id is `é"\/` and U+0001 | `["@alice:example.com","é\"\\/\u0001"]` | `d95809e56aea4a24dc17ab20927baff68c0763864021937497735881bc485d7f` | `2VgJ5WrqSiTcF6sgknuv9owHY4ZAIZN0l3NYgbxIXX8` |
| State member with `url` | `["@alice:example.com","@alice:example.com:DEVICE123"]` | `4771ab687d7364b7aac2974038fe1caf62e61fcd1720c0a861c63c5e2f79c332` | `R3GraH1zZLeqwpdAOP4cr2LmH80XIMCoYcY8Xi95wzI` |
| Retired 3-part identity | `["@alice:example.com","DEVICE123","memberABC"]` | `27e4f8e6d1abbb173e1eb50ea89265c90495df79bbdbc0a67b8fafb7cfd25ab5` | `J+T45tGruxc+HrUOqJJlyQSV33m728Cme4+vt8/SWrU` |
| Plain | | | `@alice:example.com:DEVICE123` |

The first two equal MSC4195's appendix (4195:946-947), the retired one that of 4195@2026-06.

### 12.2 Key derivation

Salt `LKFrameEncryptionKey`, info 128 zero bytes, SHA-256.

| Key (hex) | On the wire, unpadded | AES-128 key (HKDF, 16 bytes) | One ratchet step (HKDF, 32 bytes) |
|---|---|---|---|
| `000102...1f` (32) | `AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8` | `6d0dd7b3d6f4efde47ab9a9e15abde76` | `6d0dd7b3d6f4efde47ab9a9e15abde7635c45a13bddf5da15eed01f40178d328` |
| `000102...0f` (16) | `AAECAwQFBgcICQoLDA0ODw` | `4086b4641064e1ae8b63d4eb83ad3e7e` | `4086b4641064e1ae8b63d4eb83ad3e7e878c21ab850a1f6b36c5954be5919e3a` |
| `ff` x 32 | `//////////////////////////////////////////8` | `b47ba12f140db1215485e8ecf25e603d` | `b47ba12f140db1215485e8ecf25e603dd84204ffa398946f4b43dcb2009bd8dc` |

Wrong settings give, for the first key: PBKDF2 (livekit's default) `74884f8739e616fffc831a2172ff98b7`; HKDF with empty info `1d407ed077f31645a83bcc0d2188a9d0`.

livekit exports only the material (`get_key` returns what was set), not the derived key. A native test therefore has to use a frame:

### 12.3 One audio frame

Key `000102...1f`, header `78`, payload `opus payload`, SSRC `11223344`, timestamp `00000960`, IV `11223344 00000960 0000095b`:

```
plain          786f707573207061796c6f6164
key index 0    786bec14d9970578b9d359a6b736c8f66aa35fcfedc65ba8ab3ddcf81a11223344000009600000095b0c00
key index 200  786bec14d9970578b9d359a6b736c8f66aa35fcfedc65ba8ab3ddcf81a11223344000009600000095b0cc8
```

Index 200 also checks the key ring size.

### 12.4 Rules (by hand from the cited rules)

| Rule | Input | Expected |
|---|---|---|
| Sticky winner (1.5) | A: ts 1000, duration 3 600 000, `$a`; B: ts 2000, duration 300 000, `$b` | A |
| | A: ts 1000, 60 000, `$a`; B: the same, `$b` | B |
| State expiry (2.2) | origin 1000, no `created_ts`, no `expires` | valid at 14 400 999, expired at 14 401 000 |
| | `created_ts` 1000, origin 3 600 000, `expires` 28 800 000 | ends at 28 801 000 |
| State key (2.1) | `@alice:example.com`, `ABCDEFGHIJ`, room call | `_@alice:example.com_ABCDEFGHIJ_m.call` |
| Ring end (5.3), now = 1 010 000, origin 1 000 000, lifetime 90 000 | `sender_ts` 1 000 500 | 1 090 500 |
| | `sender_ts` 1 020 000 (exactly 20 s ahead) | 1 110 000 |
| | `sender_ts` 1 020 001 | 1 090 000 |
| | `sender_ts` 400 000 | expired |
| | `sender_ts` 1 000 500, lifetime 600 000 | 1 120 500 |
| Key index (3.2) | after 255 | 0 |
| Newcomer (3.3), grace 10 s | key 9 999 ms old | current key to the newcomer only |
| | key 10 000 ms old | new key to everybody |
| Early key (3.4) | key for member X, then X's member event | installed when the event comes |
| | the event comes from another device than the key | dropped |
| Slot (1.1) | encrypted room, slot without `encryption` | closed |
| Candidates (4.5) | sticky, transport with `url` and `livekit_service_url` | `H([sender, member.id])` and `sender:device` |

### 12.5 Live checks

1. Element Call 0.30 in both modes against Diddy natively and in the browser, in an encrypted and an unencrypted room: sound both ways within 2 s.
2. Three participants, one leaves: the remaining two hear each other without a gap; afterwards publish a camera and check that its first frame carries the *current* index (trap 2 of 3.6).
3. Cut the network for 60 s: others see us leave after the delay, and we come back by ourselves.
4. Force a full reconnect (`Room::simulate_scenario`) after a rotation: index as in 2.
5. A server with an old lk-jwt-service (0.4.4), and one with only the stable endpoints.
6. Capture `/sfu/get` and `/get_token` as Element Call sends them, to settle item 8 of section 11.

### 12.6 Scripts

`vectors.py` (run with `python3 -I`):

```python
"""Test vectors for the MatrixRTC spec. Standard library only."""
import base64, hashlib, hmac, json

def canon(a): return json.dumps(a, separators=(",", ":"), ensure_ascii=False).encode()
def b64(b): return base64.b64encode(b).decode().rstrip("=")
def h(a):
    d = hashlib.sha256(canon(a)).digest()
    return d.hex(), b64(d)

def hkdf(secret, salt, info, n):
    prk = hmac.new(salt, secret, hashlib.sha256).digest()
    out, t, i = b"", b"", 1
    while len(out) < n:
        t = hmac.new(prk, t + info + bytes([i]), hashlib.sha256).digest()
        out += t; i += 1
    return out[:n]

print("== hashes")
for name, a in [
    ("room name, MSC4195 vector", ["!roomid:example.com", "slot1234"]),
    ("identity, MSC4195 vector", ["@alice:example.com", "memberABC"]),
    ("identity, uuid member", ["@alice:example.com", "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10"]),
    ("identity, non-ASCII and escapes", ["@alice:example.com", "é\"\\/\u0001"]),
    ("identity, url transport in the state format", ["@alice:example.com", "@alice:example.com:DEVICE123"]),
    ("identity, retired 3-tuple", ["@alice:example.com", "DEVICE123", "memberABC"]),
    ("room name m.call#ROOM", ["!roomid:example.com", "m.call#ROOM"]),
    ("room name m.call#room", ["!roomid:example.com", "m.call#room"]),
]:
    print(name, "|", canon(a).decode(), "|", *h(a), sep=" ")

SALT = b"LKFrameEncryptionKey"
INFO = bytes(128)
K32 = bytes(range(32)); K16 = bytes(range(16)); KFF = bytes([0xff] * 32)
print("== key derivation")
for name, k in [("K32=00..1f", K32), ("K16=00..0f", K16), ("KFF=ff*32", KFF)]:
    print(name)
    print("  wire unpadded", b64(k))
    print("  wire padded  ", base64.b64encode(k).decode())
    print("  HKDF 128 bit ", hkdf(k, SALT, INFO, 16).hex())
    print("  HKDF 256 bit = one ratchet step", hkdf(k, SALT, INFO, 32).hex())
    print("  HKDF 128 bit, WRONG empty info ", hkdf(k, SALT, b"", 16).hex())
    print("  PBKDF2 128 bit (WRONG for MatrixRTC)", hashlib.pbkdf2_hmac("sha256", k, SALT, 100000, 16).hex())
```

`vectors.mjs` (run with `node`):

```js
// The same derivation with WebCrypto, and one encrypted audio frame.
const { subtle } = globalThis.crypto;
const hex = (b) => Buffer.from(b).toString("hex");
const salt = new TextEncoder().encode("LKFrameEncryptionKey");
const seq = (n) => Uint8Array.from({ length: n }, (_, i) => i);
for (const [name, k] of [["K32", seq(32)], ["K16", seq(16)], ["KFF", new Uint8Array(32).fill(255)]]) {
  const m = await subtle.importKey("raw", k, "HKDF", false, ["deriveBits"]);
  const alg = { name: "HKDF", hash: "SHA-256", salt, info: new ArrayBuffer(128) };
  console.log(name, "HKDF 128", hex(await subtle.deriveBits(alg, m, 128)));
  console.log(name, "HKDF 256", hex(await subtle.deriveBits(alg, m, 256)));
}
const m = await subtle.importKey("raw", seq(32), "HKDF", false, ["deriveBits"]);
const raw = await subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info: new ArrayBuffer(128) }, m, 128);
const key = await subtle.importKey("raw", raw, "AES-GCM", false, ["encrypt"]);
// IV: ssrc 0x11223344, RTP timestamp 0x00000960, timestamp - counter(5)
const iv = Uint8Array.from([0x11,0x22,0x33,0x44, 0,0,0x09,0x60, 0,0,0x09,0x5b]);
const header = Uint8Array.from([0x78]);
const body = new TextEncoder().encode("opus payload");
const ct = new Uint8Array(await subtle.encrypt({ name: "AES-GCM", iv, additionalData: header }, key, body));
for (const index of [0, 200]) {
  const frame = Buffer.concat([header, ct, iv, Uint8Array.from([12, index])]);
  console.log("audio frame, key index", index, hex(frame));
}
console.log("plain frame", hex(Buffer.concat([header, body])));
```

---

## 13. Clean-room record

Read: the sources in 0.1. Not opened: any checkout or web page of `matrix-rust-rtc`, any source file in `vendor/matrix-rtc-matrix-sdk` or `crates/diddy-call/src/browser`, and the source of Element Call, Element Web, Element X, lk-jwt-service and Synapse.

To be known by whoever judges this:

- **Breach, small:** a search of Diddy's `Cargo.toml` files for a feature name had a wrong exclusion pattern and printed three lines of `vendor/matrix-rtc-matrix-sdk/Cargo.toml` (lines 45, 58, 79): a comment fragment, and the names of two `matrix-sdk` features it switches on. No source code. Nothing in this document rests on it.
- **Breach, small:** a GitHub-wide code search for `io.element.call.reaction` returned, among others, the *names* of two files of `matrix-rust-rtc` (`CHANGELOG.md`, `ARCHITECTURE.md`). They were not opened, and no content was shown.
- READMEs, `docs/` and release notes of AGPL projects were read (tags `jwt-doc:`, `ec-doc:`, `syn-doc:`).
- `rc:` is MIT, but its authors read AGPL sources. Everything resting on it alone is tagged.
- Diddy's own files that were read call the AGPL crate, so its type and function names appear in them, and Diddy's comments state some of its behaviour. No signature or structure of it is proposed here.
