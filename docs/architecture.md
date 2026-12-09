# Architecture

How Diddy is put together: the crates, the boundary between Matrix logic and
the UI, the executors they run on, the main data flows and where state lives on
disk. Every claim here points at the source; [development.md](development.md)
covers building and changing the code.

## Crates

```
diddy (binary) ──> diddy-ui ──> diddy-core ──> diddy-call
                      │
                      └──────────────────────> diddy-audio
```

| Crate | Path | Role |
|---|---|---|
| `diddy` | `crates/diddy` | The binary. Wiring only: logging, data directory, creating `Core`, starting the GPUI app, actions, menus and key bindings ([`src/main.rs`](../crates/diddy/src/main.rs)), plus the tray icon and system-notification plumbing ([`src/desktop.rs`](../crates/diddy/src/desktop.rs)) and the Windows icon/version resource ([`build.rs`](../crates/diddy/build.rs)). |
| `diddy-core` | `crates/diddy-core` | All Matrix logic on [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk) (`matrix-sdk` + `matrix-sdk-ui`, pinned to a git rev — see below). Owns a Tokio runtime. Talks to the UI only through commands on [`Core`](../crates/diddy-core/src/service.rs) and plain-data [`CoreEvent`](../crates/diddy-core/src/events.rs)s. |
| `diddy-ui` | `crates/diddy-ui` | The GPUI 0.3.0 front end (upstream Zed GPUI, not gpui-component/gpui-kit). Views read [`AppState`](../crates/diddy-ui/src/state.rs) and call `Core` commands; it has no matrix-sdk dependency at all. |
| `diddy-call` | `crates/diddy-call` | A thin adapter between Element's MatrixRTC SDK (`matrix-rust-rtc`) and the UI: call roster as plain data, microphone/speaker I/O, screen capture, video conversion. The `livekit` feature (default) pulls in the media stack; without it every call command fails with a clear message. See [calls.md](calls.md). |
| `diddy-audio` | `crates/diddy-audio` | App sounds (synthesised), the local soundboard and voice message recording, independent of the UI and Matrix. Playback runs on its own thread via `rodio`; recording on its own `cpal` thread. |
| `xtask` | `crates/xtask` | Release tooling run by `release.yml` (`cargo xtask plan`, `cargo xtask set-version`). Not linked into the app; see [RELEASING.md](RELEASING.md). |

Dependency rules that keep this honest:

- `diddy-ui` never depends on `matrix-sdk`, `matrix-sdk-ui`, `tokio` or
  `diddy-call` directly; everything arrives as `diddy-core` types.
- `diddy-call`'s UI-facing types ([`view.rs`](../crates/diddy-call/src/view.rs))
  depend on neither LiveKit, Matrix nor GPUI; the roster mapping
  ([`model.rs`](../crates/diddy-call/src/model.rs)) and the sample and pixel
  conversions ([`pcm.rs`](../crates/diddy-call/src/pcm.rs),
  [`video.rs`](../crates/diddy-call/src/video.rs)) are pure and build with and
  without the `livekit` feature.
- `diddy-audio` depends on neither GPUI nor Matrix.
- `diddy-core` stays platform-neutral, so mobile clients can reuse it later
  (Rust core with native UIs over UniFFI, as Element X does). New code there
  must not depend on the desktop: no tray, windows, desktop notifications,
  file dialogs, opening URLs, global shortcuts or `cfg(target_os = ...)`
  branches. That belongs in `diddy-ui` or the `diddy` binary; core exposes
  plain data and commands for it. If core really needs something per
  platform, put it behind a trait the binary implements, or a cargo feature.
  The self-updater ([`update`](../crates/diddy-core/src/update.rs)) predates
  this rule and is the one desktop-only module in core.

### Pinned git dependencies

`matrix-sdk` and `matrix-sdk-ui` come from a git rev of matrix-rust-sdk, and
`matrix-rtc-*` from a rev of matrix-rust-rtc that was built against exactly
that rev ([`Cargo.toml`](../Cargo.toml), workspace dependencies). All three
must share one copy of `matrix-sdk`, or the `Client`/`Room` types of one crate
are not the other's. Change the two revs together. The same comment block in
`Cargo.toml` explains that `matrix-sdk-ui/unstable-msc4354` makes sliding sync
request the sticky events that carry MatrixRTC call memberships.

## The Core/UI boundary

`diddy-core` exposes one entry point, [`Core`](../crates/diddy-core/src/service.rs):
a cheap-to-clone handle (`Arc<Inner>`) over the Tokio runtime, the logged-in
session and all background state.

**Commands.** Every UI-initiated action is a method on `Core` that returns a
[`CoreFuture<T>`](../crates/diddy-core/src/service.rs) — a pinned, boxed
`Future<Output = Result<T>>`. The method spawns the real work on the core's
Tokio runtime immediately (`Core::run`); the returned future only awaits the
join handle. A caller on any executor (GPUI's foreground or background
executor) can therefore `await` it without touching Tokio:

```rust
// crates/diddy-ui/src/views/workspace.rs
let send = state.core().send_text(room_id, body);
cx.background_spawn(async move {
    if let Err(err) = send.await {
        tracing::warn!("sending failed: {err:#}");
    }
})
.detach();
```

**Events.** The core pushes state changes back through an
`async_channel::unbounded` channel of [`CoreEvent`](../crates/diddy-core/src/events.rs)
(`Core::emit`, which drops events when the UI is gone). Every variant carries
plain data — `String`s, `Vec`s, small enums — never matrix-sdk types:

- `Session(SessionState)`, `Sync(SyncState)`, `SessionExpired`
- `Rooms(Vec<RoomSummary>)`, `Spaces(Vec<SpaceSummary>)`
- `Invites(Vec<InviteSummary>)`, `LeftRooms(Vec<LeftRoomSummary>)`
- `Members { room_id, result: Result<RoomMembers, String> }`
- `Timeline { room_id, update: TimelineUpdate }`, `Typing { room_id, users }`
- `Notification { room_id, event_id, title, body, is_highlight }`
- `Encryption(EncryptionStatus)`, `Verification(VerificationFlow)`
- `Call(diddy_call::CallEvent)`
- `IncomingCall(IncomingCall)`, `IncomingCallEnded { room_id }`
- `OwnPresence(PresenceSettings)`, `Presence(UserPresence)`
- `UpdateAvailable { version, notes_url, asset }`
- `NotificationDefaults(NotificationDefaults)`, `RoomSettings(RoomSettings)`

**Why matrix-sdk never reaches the UI.** Three reasons, all visible in the
code:

1. *Version churn.* matrix-sdk is pre-1.0 and pinned to a git rev for the RTC
   SDK; a UI that imported its types would break on every rev bump. The
   translation layer is [`timeline.rs`](../crates/diddy-core/src/timeline.rs)
   (SDK items and `VectorDiff`s → `TimelineItem`/`TimelineDiff`),
   [`encryption.rs`](../crates/diddy-core/src/encryption.rs) (SDK
   verification/recovery/backup states → plain enums) and
   [`events.rs`](../crates/diddy-core/src/events.rs).
2. *Testability.* The conversions are split into small pure functions
   (`map_message_type`, `describe_membership`, `map_diffs`, …) that are
   unit-tested without a homeserver — see the `#[cfg(test)]` blocks in those
   files.
3. *One direction of truth.* The UI renders what the core says; the core never
   asks the UI for protocol state.

[`AppState`](../crates/diddy-ui/src/state.rs) is a GPUI entity created once in
[`diddy_ui::init`](../crates/diddy-ui/src/lib.rs) and registered as a global.
It owns the event pump (a task draining the channel into
`AppState::apply`), the current session/room/spaces/presence/verification
state and the call UI state. `Timeline`, `Typing`, `Thread` and `Members`
events are re-emitted through GPUI's `EventEmitter<CoreEvent>` so the view that
asked for them ([`TimelineView`](../crates/diddy-ui/src/views/timeline.rs),
the thread panel, the member panel) can apply them; every other event mutates
the entity and calls `cx.notify()`.

## Executors: Tokio vs GPUI

Two executor worlds, deliberately kept apart:

- **The core's Tokio runtime.** `Core::new` builds a multi-thread runtime
  (`thread_name("diddy-core")`, `enable_all()`). All matrix-sdk work, sync,
  timers and file I/O for the session run there. `Inner::drop` uses
  `shutdown_background()` because the last `Core` clone may be dropped from
  inside one of the runtime's own tasks, where a blocking shutdown would
  panic.
- **GPUI's executors.** The UI runs on GPUI's foreground (rendering) and
  background executors. `cx.spawn` / `cx.background_spawn` run the *awaiting*
  side of a `CoreFuture`; the work itself already runs on the core runtime.
  Nothing in `diddy-ui` builds or touches a Tokio runtime.

The `async_channel` between them is unbounded; `Core::emit` uses `try_send` so
a vanished UI receiver can never block the core.

## Main data flows

### Start-up, login and restore

1. [`main.rs`](../crates/diddy/src/main.rs) initialises `tracing` through
   [`logging.rs`](../crates/diddy/src/logging.rs) (filter from `DIDDY_LOG`, default
   `info,matrix_sdk=warn,matrix_sdk_ui=warn,matrix_sdk::http_client=info`; see
   [Log filtering](#log-filtering)), resolves
   the data directory (`DIDDY_PROFILE_DIR` or the system one via
   [`AppPaths`](../crates/diddy-core/src/paths.rs)), picks the account that
   was open last ([`accounts::startup_paths`](../crates/diddy-core/src/accounts.rs),
   see [Several accounts](#several-accounts)), creates the
   [`Audio`](../crates/diddy-ui/src/audio.rs) global and `Core::new` for it.
2. `Core::new` installs the rustls provider (the tree contains both `ring`
   from LiveKit and `aws-lc-rs` from matrix-sdk; rustls cannot choose by
   itself — [`call.rs`](../crates/diddy-core/src/call.rs)
   `install_tls_provider`), starts the runtime and spawns the update checker
   ([`update.rs`](../crates/diddy-core/src/update.rs) `watch`).
3. [`diddy_ui::init`](../crates/diddy-ui/src/lib.rs) loads
   `settings.json`, applies the theme, pushes the settings the core enforces
   (notification switch, typing/read-receipt privacy) into `Core`, and creates
   `AppState`, which starts the event pump and calls `Core::restore()` in the
   background.
4. [`Core::restore`](../crates/diddy-core/src/service.rs): if `session.json`
   exists, build a `Client` with the encrypted SQLite store and passphrase
   from the store, `restore_session` (Matrix or OAuth), then `activate`.
   Failures resolve to `SessionState::LoggedOut` and the login view. Rotated
   tokens are saved from the SDK's session callback, set before the restore
   because the first request may already refresh them.
5. `Core::login` (password sign-in, [`views/login.rs`](../crates/diddy-ui/src/views/login.rs))
   builds a fresh client (`server_name_or_homeserver_url`, `sqlite_store`,
   `handle_refresh_tokens`, encryption settings from
   [`encryption.rs`](../crates/diddy-core/src/encryption.rs)), logs in with
   device name "Diddy Desktop" and a refresh token, saves the session and
   calls `activate`. A failed login deletes the fresh store. Registration
   ([`service/register.rs`](../crates/diddy-core/src/service/register.rs))
   walks the server's UIAA flow (dummy, registration token, terms, captcha or
   e-mail fallback, browser signup) and finishes the same way. "Forget
   Password?" resets the password by email without signing in
   ([`service/password_reset.rs`](../crates/diddy-core/src/service/password_reset.rs)):
   `requestToken` mails a link, and once it is opened `POST /account/password`
   with the `m.login.email.identity` stage sets the new one. OAuth servers
   (MSC3861) get their account page instead.

   Browser login (OAuth 2.0, MSC3861;
   [`service/oauth.rs`](../crates/diddy-core/src/service/oauth.rs), shared UI
   in [`views/oauth.rs`](../crates/diddy-ui/src/views/oauth.rs)):

   - Both views ask `Core::login_options` what the typed homeserver offers
     (the server's OAuth metadata and its classic login flows,
     [`oauth.rs`](../crates/diddy-core/src/oauth.rs) `discover`). The login
     view hides the password form on OAuth-only servers. Where the issuer owns
     the accounts, the register view asks for no username or password and goes
     straight to the browser, with `prompt=create`.
   - `Core::oauth_begin` binds a listener on a random port of `127.0.0.1`,
     registers Diddy with the issuer (once per issuer, remembered in
     `oauth_clients.json`) and returns the authorization URL, which the UI
     opens in the system browser. matrix-sdk adds PKCE and the `state`.
   - `Core::oauth_complete` waits up to five minutes for the redirect. Only a
     request carrying our `state` counts; anything else gets a 404 and the
     wait goes on. It then exchanges the code, saves the session and calls
     `activate`. `Core::oauth_cancel` ends either step and the unused store is
     deleted.
6. `activate` loads the persisted presence, applies it (plus the DND marker in
   `app.diddy.presence` account data), registers a presence-event handler,
   builds a `SyncService` (`with_offline_mode`, room-list timeline limit 20),
   registers the notification handler, registers verification handlers
   *before* the first sync, spawns the watcher tasks and starts sync. Only
   then does it emit `Session(LoggedIn)` — the UI issues commands as soon as
   it sees that event and they need the active client.
7. `Core::logout` stops sync, ends the session on the server
   (`Client::logout`; for OAuth sessions that revokes the tokens at the
   issuer, after refreshing them so that a live one is revoked), then deletes
   the session file, the keychain entry and the store. A server that cannot be
   reached does not stop the local part.

### Several accounts

Diddy keeps several Matrix accounts ("connections", issue #58) and switches
between them in one process. Each account has a `Core` of its own over its
own data directory; only the account on screen has a `Core` that runs.

- The registry is [`accounts.rs`](../crates/diddy-core/src/accounts.rs):
  `accounts.json` in the profile root lists the accounts in order, the active
  one, and the server and Matrix ID of each once known (plain data, no
  secrets). The pure rules (forward-compatible loading, adding, removing,
  server-address checks as in the previous client: `https://`, plain
  `http://` only on loopback) are unit-tested there.
- The account that existed before is the original account `main`, and its
  data directory is the profile root itself, so upgrading moves no files.
  Further accounts live in `accounts/<id>/`
  ([`AppPaths::for_account`](../crates/diddy-core/src/paths.rs)).
- The commands are in
  [`service/accounts.rs`](../crates/diddy-core/src/service/accounts.rs):
  `connection_profiles`, `add_account`, `switch_account` and
  `remove_account`. Switching stops this core's session the way logging out
  does (call, sync, watchers, client; shared `stop_session`), but keeps it
  stored, and returns a new `Core` plus event receiver for the other account.
  An added account that was never signed in to is dropped when it is left.
  Deleting refuses the original and the open account, then removes the
  entry, the session file with its keychain entry and the data directory.
  The session is not ended on the server.
- [`AppState::switch_account`](../crates/diddy-ui/src/state.rs) takes the new
  core: it clears everything of the old account as signing out does, pushes
  the settings into the new core, starts a new event pump (the old one stops
  at the generation check) and calls `restore`. `DiddyRoot` then builds a
  fresh sign-in (pre-filled with the account's server) and workspace.
- The UI is [`views/connections.rs`](../crates/diddy-ui/src/views/connections.rs)
  ("Your connections"), opened with the `OpenConnections` action from the
  sign-in card's "Connections" button and the "Connections…" entry of the
  account menu in the sidebar footer.

Accounts that are not on screen do not sync, so they show no badges and send
no notifications until opened.

### Sync → room list and spaces

[`watch_rooms`](../crates/diddy-core/src/service.rs) subscribes to all room
updates; on every change
[`room_state::load`](../crates/diddy-core/src/room_state.rs) makes one pass
over the joined rooms (display names, unread counts, recency, direct-chat
partners, `m.space.child` state) and
[`spaces::build_spaces`](../crates/diddy-core/src/spaces.rs) orders the space
hierarchy (child `order` values first, dangling children dropped, cycles cut —
all pure and unit-tested). The same pass collects the invited rooms and the
left (or banned) ones. The core emits `Invites`, `LeftRooms`, `Spaces`
**then** `Rooms`, so the UI never sees rooms pointing at unknown spaces.

On the UI side, [`rail.rs`](../crates/diddy-ui/src/rail.rs) (pure, tested)
turns the selection (Home / Direct messages / a space) into list rows and
aggregates unread badges; [`views/sidebar.rs`](../crates/diddy-ui/src/views/sidebar.rs)
renders them.

### Invites, joining, leaving and creating rooms

Sliding sync's room list asks for invited and joined rooms alike (matrix-sdk-ui
leaves the `is_invite` filter unset), so an invite shows up as a room in the
invited state with only its stripped state. It reaches the UI as an
[`InviteSummary`](../crates/diddy-core/src/membership.rs). The rail offers an
"Invites" entry while there are any, badged with their number like a mention;
as in Cinny they do not add to the unread total in the title and tray.

The commands are in
[`service/membership.rs`](../crates/diddy-core/src/service/membership.rs):
`accept_invite`, `decline_invite` (optionally ignoring the sender),
`join_room`, `leave_check` / `leave_room`, `forget_room`, `can_add_to_space`,
`create_room` and `invite_user`. Each re-emits the room state itself instead of
waiting for the next sync. After entering a room they first wait (at most 10 s)
until sync has delivered its create event, so that its name is known and a
joined space is not listed as a room. The UI then calls
`AppState::reveal_room`, which moves the rail to where the room is listed.

The rules are pure and tested in `diddy-core`:
[`room_address.rs`](../crates/diddy-core/src/room_address.rs) parses aliases,
room IDs and `matrix.to` links with their `via` servers;
[`membership.rs`](../crates/diddy-core/src/membership.rs) turns a refused join
into a message, decides what to warn about before leaving (last member, nobody
left who may invite, last admin) and validates new room addresses. A room
created inside a space gets `m.space.parent` in its initial state and then an
`m.space.child` in the space.

Creating a space (the rail's "+") is `Core::create_space` in
[`service/create_space.rs`](../crates/diddy-core/src/service/create_space.rs).
[`create_space.rs`](../crates/diddy-core/src/create_space.rs) checks the
request (a name is required, a public space needs an address on the own
server) and builds the `createRoom` request as the previous client does:
`creation_content.type = "m.space"`, an explicit `m.room.join_rules` (`invite`
or `public`) and `m.room.history_visibility` (`shared`), the matching preset
and `events_default: 50`, so only moderators post into the space room. A public
space gets its alias but is not published in the room directory. Like room
creation, the command waits for the create event and re-emits the room state,
and the UI reveals the new space in the rail.

The member panel is the one view that needs a room's full member list. Opening
it calls `Core::open_members`;
[`service/members.rs`](../crates/diddy-core/src/service/members.rs) loads the
list from the server and sends it again as `Members` whenever a sync update for
that room carries a member or power-level event, until `close_members`. Sorting
and filtering happen in
[`membership_model.rs`](../crates/diddy-ui/src/membership_model.rs), and the
list is virtualised. Presence dots come from the presence events sync happens
to deliver.

### Opening a room → timeline diffs

[`TimelineView::sync_room`](../crates/diddy-ui/src/views/timeline.rs) follows
`AppState::selected_room`: `Core::close_room` for the old room,
`Core::open_room` for the new one
([`service/timelines.rs`](../crates/diddy-core/src/service/timelines.rs)):

- `open_room` gets or builds the room's `matrix_sdk_ui::timeline::Timeline`
  (tracking read markers and receipts), caches it (at most 3, LRU — built
  timelines survive closing so coming back is instant) and subscribes the room
  in the room-list service so sliding sync delivers its events.
- A forwarding task emits `TimelineUpdate::Snapshot` (the full item list) and
  then `TimelineUpdate::Diffs` — the SDK's `VectorDiff`s mapped through
  [`NameCache`](../crates/diddy-core/src/timeline.rs), which resolves display
  names for senders *and* read-receipt users.
- The view applies diffs with
  [`timeline_model::apply_diff`](../crates/diddy-ui/src/timeline_model.rs)
  into a GPUI `ListState` (virtual list, 600 px overdraw, tail-follow mode),
  re-measuring changed rows and their neighbours (whether a row shows a header
  depends on the row above it).
- Scrolling near the top calls `Core::paginate_backwards` (30 events per
  batch, `PAGINATION_BATCH`); rooms with fewer than 25 events load more on
  their own.
- Typing notices stream in the same way (`forward_typing` →
  `CoreEvent::Typing`); the composer side uses the pure `TypingNotifier`
  (renew every 3 s, stop after 4 s idle).

Sending goes through the timeline too, so the message appears as a local echo
immediately: `Core::send_text` → `timeline.send(text_markdown(...))`. Failed
echoes offer Retry/Remove (`Core::retry_send` / `Core::abort_send` by
transaction id). Attachments use the same queue (`Core::send_attachment`);
the SDK encrypts them in encrypted rooms and reports upload progress on the
local echo. Read receipts: the view calls `Core::mark_room_read` when the
newest message is on screen and the window is focused; the core debounces
800 ms and sends a public receipt plus fully-read marker, or a private receipt
when the privacy setting is off.

### Notifications

[`notifications.rs`](../crates/diddy-core/src/notifications.rs) registers a
notification handler on the client; sliding sync evaluates the user's Matrix
push rules and calls it for matches. The handler filters (joined room, event
newer than start-up, not our own message, not already seen — a 512-event
dedup ring — room not suppressed by focus or DND), builds a title/body and
emits `CoreEvent::Notification`.
[`AppState`](../crates/diddy-ui/src/state.rs) shows it via
[`desktop::show_notification`](../crates/diddy-ui/src/desktop.rs) (a GPUI
`SystemNotification` tagged by room id, so a second message replaces the first;
the body is markup-escaped on Linux) and plays the message/mention sound from
the [`Audio`](../crates/diddy-ui/src/audio.rs) global. The room in the focused
window is suppressed through `Core::set_focused_room`, which the UI keeps up
to date on selection and window activation.

How much a room notifies is not a local setting but the account's push rules,
so it follows the user to other clients.
[`room_notifications.rs`](../crates/diddy-core/src/room_notifications.rs)
maps a `NotificationLevel` (default, all messages, mentions and keywords, mute)
to the SDK's `NotificationSettings`. The room menu entries in
[`views/room_menu.rs`](../crates/diddy-ui/src/views/room_menu.rs) call
`Core::set_room_notification_level`; the core writes the rule, then re-emits
`Rooms` with each `RoomSummary::notification_level` filled in. It keeps one
`NotificationSettings` per session because that instance applies its own writes
at once, while the store only learns of them with the next sync. A watcher
re-emits `NotificationDefaults` and the room list when sync brings rules changed
elsewhere. The same module holds the account-wide choices shown in
Settings → Notifications
([`views/notification_settings.rs`](../crates/diddy-ui/src/views/notification_settings.rs)):
the default for direct chats and for group rooms (the underride rules for
encrypted and unencrypted messages), `@room` and keywords. Muted rooms show an icon in the sidebar and add only their mentions
to badges, the window title and the tray count
([`Unread::of`](../crates/diddy-ui/src/rail.rs)).

Where the badge numbers come from is decided per room by
[`select_counts`](../crates/diddy-core/src/room_state.rs), as in Element and
Cinny (matrix-js-sdk tracks unread notifications itself in encrypted rooms
only). Rooms in the clear use the homeserver's counts. The server cannot read
an encrypted message: it counts every one as a notification and never sees a
mention, so a room on "Mentions and keywords" would get a badge for each
message, or none for a mention. Encrypted rooms therefore use the SDK's
client-side counts (`num_unread_notifications` and `num_unread_mentions`, which
the event cache computes from the decrypted events, the push rules and the
read receipt), and so follow the room's level through the push rules; a muted
room counts nothing. The event cache finishes after the sync response was
published as a room update, so `watch_rooms` also rebuilds the list on
`READ_RECEIPT` and `UNREAD_MARKER` room info updates (batched over 150 ms).

### Room settings

[`views/room_settings.rs`](../crates/diddy-ui/src/views/room_settings.rs),
opened from the room menu, calls `Core::watch_room_settings`.
[`room_settings.rs`](../crates/diddy-core/src/room_settings.rs) then emits a
`CoreEvent::RoomSettings` snapshot right away and after every sync update that
changes it, until the returned `RoomSettingsWatch` is dropped with the dialog.
`AppState` forwards the event, like `Timeline`. The snapshot carries a
`SettingsAccess`: for each setting the power levels forbid, the reason, which
the dialog shows below the disabled control. Every edit is one
`Core::change_room(room_id, RoomChange)`; the core checks the permission again,
sends the state event and the new value arrives through the watch. Enabling
encryption cannot be undone, so the dialog asks twice.

### Encryption and verification

[`encryption.rs`](../crates/diddy-core/src/encryption.rs) is the plain-data
model (device/cross-signing/recovery/backup status, verification-flow stages,
recovery-key formatting and recognition, the QR image as a module grid);
[`encryption_service.rs`](../crates/diddy-core/src/encryption_service.rs) is
all the `impl Core` machinery:

- `watch_encryption` re-reads the status on every relevant SDK stream change,
  on demand and every 30 s, emitting `CoreEvent::Encryption` when it changed.
- Verification requests (to-device *and* in-room) are tracked as flows; each
  flow runs to completion (`run_flow` → `run_sas` / `run_qr`) and reports
  `VerificationStage`s. Diddy advertises emoji (SAS), "show QR" and
  reciprocate — never "scan QR", because a desktop client has no camera path;
  the other device scans *our* code.
- Recovery: `setup_recovery` (creates cross-signing identity if needed, may
  come back as `PasswordRequired` for the UIAA step), `recover`,
  `change_recovery_key`, `disable_recovery`, `reset_identity`; `logout_check`
  decides whether signing out would lose the encrypted history.

The UI side is [`views/security.rs`](../crates/diddy-ui/src/views/security.rs)
(the "verify this session" banner, the Security panel and its dialogs) plus
[`components/qr_code.rs`](../crates/diddy-ui/src/components/qr_code.rs), which
draws a `QrImage` without a QR library.

### Calls (MatrixRTC / LiveKit)

See [calls.md](calls.md) for the protocol side. In short:
[`core/src/call.rs`](../crates/diddy-core/src/call.rs) exposes
`join_call`/`leave_call`/mute/deafen/screen-share/device commands and forwards
[`CallEvent`](../crates/diddy-call/src/view.rs)s from the
[`diddy-call`](../crates/diddy-call) session actor into `CoreEvent::Call`.
`watch_room_calls` publishes which rooms have a call running (from the SDK's
reading of the membership events) as `CallEvent::RoomCall`.
[`views/call.rs`](../crates/diddy-ui/src/views/call.rs) renders the header
control and the call panel; remote video arrives as BGRA `FrameSlot`s the view
polls at ~15 fps. Camera capture is not wired up
(`CAMERA_CAPTURE_AVAILABLE = false`).

**Outgoing invitations.** `join_call` tells the SDK whether the room is a
one-to-one chat and whether this join starts the call
([`model.rs`](../crates/diddy-call/src/model.rs) `call_kind`); the SDK then
rings or notifies.

**Incoming calls.**
[`incoming_call_service.rs`](../crates/diddy-core/src/incoming_call_service.rs)
handles every synced timeline event of the call types. The pure rules in
[`incoming_call.rs`](../crates/diddy-core/src/incoming_call.rs) decide whether
an invitation is live and for us, whether it rings, and when it is over
(expiry, withdrawal, everyone leaving, another device answering or declining).
The core emits `IncomingCall` and later `IncomingCallEnded`.
[`CallUiState`](../crates/diddy-ui/src/call_state.rs) keeps what is on offer,
[`views/incoming_call.rs`](../crates/diddy-ui/src/views/incoming_call.rs) draws
the banner, and [`AppState`](../crates/diddy-ui/src/state.rs) raises the system
notification and keeps the ringtone in step. Joining a room that is calling
answers it; `Core::decline_call` and `Core::dismiss_incoming_call` are the
other two ways out. See [calls.md](calls.md#ringing-and-notifications).

### Automatic idle

[`idle.rs`](../crates/diddy-ui/src/idle.rs) records every keystroke (an app-wide
interceptor) and every mouse move, click and scroll in the window (capture-phase
window listeners, so modals and menus do not hide them), and polls every 30 s.
After 10 minutes without input
[`IdleTracker`](../crates/diddy-ui/src/components/status_menu.rs) reports idle
and `AppState` calls `Core::set_idle`; the next input reports the return. It
reports changes only, and nothing while signed out. Being in a call counts as
activity. `set_idle` publishes
`PresenceSettings::effective_presence`, which turns only *Online* into *Idle*:
a chosen *Idle*, *Do Not Disturb* or *Invisible* stays as it is. Input outside
Diddy is not seen, because GPUI offers no system-wide idle time.

### Settings and theme

[`diddy-core/src/settings.rs`](../crates/diddy-core/src/settings.rs) defines
the persisted `Settings` (theme mode, accent, font scale, compact layout,
typing/read-receipt/notification switches); loading is forward compatible
(unknown keys and enum values fall back to defaults, out-of-range sizes are
clamped). [`diddy-ui/src/settings.rs`](../crates/diddy-ui/src/settings.rs)
holds it as a GPUI global entity: every change saves `settings.json`
atomically, rebuilds the theme and refreshes all windows.
[`theme.rs`](../crates/diddy-ui/src/theme.rs) holds the light/dark palettes
(System mode follows the OS appearance per window), the accent presets and the
rem size that scales all text. [`diddy_ui::init`](../crates/diddy-ui/src/lib.rs)
observes the store and pushes the core-enforced switches
(`apply_settings_to_core`) into `Core` after every change.

### Log filtering

matrix-sdk logs every failed request as ERROR from `matrix_sdk::http_client`
(`Error while sending request: …`), also the ones it handles itself: an account
without recovery or key backup gets 404s for
`account_data/m.secret_storage.default_key`, `room_keys/version` and similar
optional resources on every login. Turning the target off would also hide
timeouts, connection failures, 5xx and unexpected 4xx from the logs users send
us, so [`logging.rs`](../crates/diddy/src/logging.rs) does it per event:

- The event only carries the error's debug text. The method, URI and status are
  fields of the enclosing `send` span, which the SDK records as the request goes.
  The default filter therefore enables that span (`matrix_sdk::http_client=info`;
  the module logs nothing else at info or above but real failures), and the fmt
  layer prints it in front of a failed request, so the log says which URI failed.
- `ExpectedNotFound`, a `tracing_subscriber` per-layer filter combined with the
  `EnvFilter`, copies those fields into the span's extensions and drops a
  `matrix_sdk::http_client` event when `is_expected_not_found` accepts its
  request: status 404, method GET, path containing one of `OPTIONAL_RESOURCES`
  (account data, `room_keys/version`, dehydrated device, `m.room.encryption` and
  `m.room.pinned_events` state). Anything else is logged as before.
- A new optional resource that logs noise on login is one more entry in
  `OPTIONAL_RESOURCES`. Only add resources for which the SDK itself maps the 404
  to "not set".
- `DIDDY_LOG` replaces the whole default, `ExpectedNotFound` included.

### Auto-update

[`update.rs`](../crates/diddy-core/src/update.rs) checks the GitHub releases
API 30 s after launch and every 6 h (disable with `DIDDY_NO_UPDATE_CHECK=1`),
compares semver and emits `UpdateAvailable` with the platform asset (AppImage
via `$APPIMAGE`, Windows installer, macOS disk image) when the release has it
plus `SHA256SUMS`. [`update/install.rs`](../crates/diddy-core/src/update/install.rs)
downloads, verifies the checksum and installs (atomic AppImage replace,
Inno Setup launch, `open` for the .dmg). The banner UI is
[`views/update_banner.rs`](../crates/diddy-ui/src/views/update_banner.rs).
See [auto-update.md](auto-update.md).

## Persisted state

Everything lives in one profile directory
([`AppPaths`](../crates/diddy-core/src/paths.rs)):
`~/.local/share/diddy` (Linux), `~/Library/Application Support/app.diddy.Diddy`
(macOS) or `%APPDATA%\diddy\Diddy\data` (Windows), or `DIDDY_PROFILE_DIR` —
which is how two separate instances run side by side. The original account's
files are in the profile directory itself; every further account has the
per-account files (session, stores, presence, OAuth client ids, emoji recents)
in `accounts/<id>/` (see [Several accounts](#several-accounts)).

| File | Written by | Contents |
|---|---|---|
| `session.json` | [`session.rs`](../crates/diddy-core/src/session.rs) | Homeserver URL, store directory, user/device id, the OAuth client id for browser logins — and, only when the keychain is unavailable, the tokens and store passphrase (file mode 0600). Atomic write via temp file + rename. |
| OS keychain | [`keychain.rs`](../crates/diddy-core/src/keychain.rs) | Access token, refresh token, store passphrase under service `app.diddy.Diddy`, account `<user_id>/<device_id>` (so profiles do not collide). Keychain Services / Credential Manager / Secret Service via the `keyring` crate. Saving migrates old secret-carrying files. |
| `accounts.json` | [`accounts.rs`](../crates/diddy-core/src/accounts.rs) | The accounts in order, the active one, and each one's server and Matrix ID. No secrets. Missing means the original account only. App-wide. |
| `accounts/<id>/` | [`service/accounts.rs`](../crates/diddy-core/src/service/accounts.rs) | The data directory of every account but the original one, with its own `session.json`, `stores/`, `presence.json`, `oauth_clients.json`, `emoji-recents.json`. Deleted with the account. |
| `oauth_clients.json` | [`oauth.rs`](../crates/diddy-core/src/oauth.rs) | The client id each OAuth issuer gave Diddy (not a secret). Safe to delete; the next login registers again. |
| `settings.json` | [`settings.rs`](../crates/diddy-core/src/settings.rs) | User preferences, forward compatible. App-wide. |
| `presence.json` | [`service.rs`](../crates/diddy-core/src/service.rs) | The selected presence preset and status message (automatic idle is not persisted). |
| `stores/<name>/` | login/registration | One encrypted SQLite store per login (passphrase in the keychain). Deleted on logout and on failed login. |
| `emoji-recents.json` | [`emoji/mod.rs`](../crates/diddy-ui/src/emoji/mod.rs) | The 30 most used emoji, ranked by frequency then recency. |
| `soundboard/` | [`soundboard.rs`](../crates/diddy-audio/src/soundboard.rs) | `soundboard.json` metadata plus `<uuid>.<ogg|mp3|wav|flac>` clip files (≤ 1 MB each), guarded by a lock file. |

The window title, tray icon and macOS dock badge show the summed unread count
([`desktop.rs`](../crates/diddy-ui/src/desktop.rs),
[`crates/diddy/src/desktop.rs`](../crates/diddy/src/desktop.rs)); the tray is
a StatusNotifierItem over DBus on Linux (ksni) and `tray-icon` on macOS and
Windows.

## Module map

One line per file. Paths are relative to the repository root.

### `crates/diddy` (binary)

- [`build.rs`](../crates/diddy/build.rs) — Windows: embeds the icon and version resource into `diddy.exe` via `winresource`.
- [`src/main.rs`](../crates/diddy/src/main.rs) — Entry point: data directory, `Core`, GPUI app, actions, menus, key bindings.
- [`src/logging.rs`](../crates/diddy/src/logging.rs) — `tracing` setup: the default filter and `ExpectedNotFound`, the filter that drops the SDK's expected-404 errors (see [Log filtering](#log-filtering)).
- [`src/desktop.rs`](../crates/diddy/src/desktop.rs) — Tray-icon plumbing: action loop (show/quit), unread badge icon rendered from the bundled SVG with resvg.
- [`src/desktop/linux.rs`](../crates/diddy/src/desktop/linux.rs) — Linux tray as a ksni StatusNotifierItem over DBus (zbus).
- [`src/desktop/native.rs`](../crates/diddy/src/desktop/native.rs) — macOS/Windows tray via the `tray-icon` crate, plus the macOS dock badge (NSDockTile).

### `crates/diddy-core` (Matrix logic)

- [`src/lib.rs`](../crates/diddy-core/src/lib.rs) — Crate docs, public re-exports, the device display name.
- [`src/service.rs`](../crates/diddy-core/src/service.rs) — `Core`: runtime, `run`/`spawn`/`emit` plumbing, login/restore/logout/activate, the watcher tasks, presence application, room sorting.
- [`src/service/membership.rs`](../crates/diddy-core/src/service/membership.rs) — Invites, join, leave, forget, create room (optionally in a space) and invite as `Core` commands.
- [`src/service/accounts.rs`](../crates/diddy-core/src/service/accounts.rs) — Several accounts as `Core` commands: list, add, switch (stop this session, hand over the other account's `Core`), delete.
- [`src/service/create_space.rs`](../crates/diddy-core/src/service/create_space.rs) — Creates a space as a `Core` command.
- [`src/service/members.rs`](../crates/diddy-core/src/service/members.rs) — Watches the member list of the open member panel (`CoreEvent::Members`).
- [`src/service/register.rs`](../crates/diddy-core/src/service/register.rs) — Registration: UIAA flow handling (token, terms, captcha/e-mail fallback), browser-signup fallback, username normalisation.
- [`src/service/oauth.rs`](../crates/diddy-core/src/service/oauth.rs) — Browser login as `Core` commands: login options, begin/complete/cancel, account management link.
- [`src/service/password_reset.rs`](../crates/diddy-core/src/service/password_reset.rs) — Password reset by email ("Forget Password?") as `Core` commands: request the mail (or name the account page of OAuth servers), set the new password once the link was opened, cancel.
- [`src/service/oauth/tests.rs`](../crates/diddy-core/src/service/oauth/tests.rs) — Browser login, restore, token rotation and logout against a mock homeserver and issuer.
- [`src/service/timelines.rs`](../crates/diddy-core/src/service/timelines.rs) — Room timelines: build/cache (LRU 3), open/close, back-pagination, read receipts (debounced), typing, send/retry/abort.
- [`src/service/message_actions.rs`](../crates/diddy-core/src/service/message_actions.rs) — Replies, edits, deletions, reactions and threads as `Core` commands; open/close/paginate the thread timeline (`CoreEvent::Thread`), room permissions.
- [`src/events.rs`](../crates/diddy-core/src/events.rs) — `CoreEvent` and the plain-data summaries (`RoomSummary`, `SpaceSummary`, `SessionState`, `SyncState`, `UserPresence`).
- [`src/paths.rs`](../crates/diddy-core/src/paths.rs) — `AppPaths`: profile root, per-account data directory and the locations of every persisted file.
- [`src/accounts.rs`](../crates/diddy-core/src/accounts.rs) — The account registry (`accounts.json`): forward-compatible load/save, add/remove/activate, `ConnectionProfile`, server-address checks, the account to start with.
- [`src/session.rs`](../crates/diddy-core/src/session.rs) — `StoredSession` (Matrix or OAuth tokens), `session.json` load/save/remove with keychain integration and atomic writes.
- [`src/oauth.rs`](../crates/diddy-core/src/oauth.rs) — OAuth building blocks: client metadata, server discovery (`LoginOptions`), the loopback redirect listener, the per-issuer client id store.
- [`src/password_reset.rs`](../crates/diddy-core/src/password_reset.rs) — Password reset rules: email and new-password checks, the `m.login.email.identity` stage, reading the server's answers and their wording.
- [`src/keychain.rs`](../crates/diddy-core/src/keychain.rs) — `Keychain` trait (testable) and `OsKeychain` over the `keyring` crate.
- [`src/settings.rs`](../crates/diddy-core/src/settings.rs) — `Settings` struct, forward-compatible load/save, font-scale clamping.
- [`src/room_state.rs`](../crates/diddy-core/src/room_state.rs) — One pass over the known rooms into `RoomState` (names, counts, DM partners, space children, invites, left rooms).
- [`src/membership.rs`](../crates/diddy-core/src/membership.rs) — Plain-data invites, members and roles; pure rules for leave warnings, join errors and new room addresses.
- [`src/create_space.rs`](../crates/diddy-core/src/create_space.rs) — The create-space request: pure checks (name, address) and the `createRoom` request it becomes.
- [`src/room_address.rs`](../crates/diddy-core/src/room_address.rs) — Parses what the "join room" field accepts: alias, room ID or `matrix.to` link with `via` servers; `route_to` builds the join route for rooms listed by a directory or a space.
- [`src/directory.rs`](../crates/diddy-core/src/directory.rs) — `Core::public_rooms`: one page of a server's public room directory (search term, other servers, `since` paging) as plain `PublicRoom`s with a join route.
- [`src/space_hierarchy.rs`](../crates/diddy-core/src/space_hierarchy.rs) — `Core::load_space_children`: a space's children from the server's `/hierarchy` (joined or not, `suggested`, join route) via matrix-sdk-ui's `SpaceRoomList`, one level and page at a time.
- [`src/spaces.rs`](../crates/diddy-core/src/spaces.rs) — Pure space-hierarchy builder: child ordering, dangling/duplicate children, cycle cutting, parent computation.
- [`src/stickers.rs`](../crates/diddy-core/src/stickers.rs) — MSC2545 image packs (`im.ponies.user_emotes`, `im.ponies.room_emotes` of the room and its spaces, global packs from `im.ponies.emote_rooms`): pure parsing and merging into stickers and custom emoji, `sticker_packs` and `send_sticker` (`m.sticker`).
- [`src/timeline.rs`](../crates/diddy-core/src/timeline.rs) — Plain-data timeline DTOs and the SDK→DTO conversion (`NameCache`, message/state wording, receipt ordering).
- [`src/message_actions.rs`](../crates/diddy-core/src/message_actions.rs) — Plain-data `MessageRelations` on each event: grouped reactions, reply previews, thread summaries, edit/delete eligibility and power-level checks.
- [`src/notifications.rs`](../crates/diddy-core/src/notifications.rs) — Push-rule notification handler: live/own/dedup/focus filters, title/body building.
- [`src/room_notifications.rs`](../crates/diddy-core/src/room_notifications.rs) — Notification levels per room, account defaults, `@room` and keywords, all as Matrix push rules through the SDK's `NotificationSettings` (`CoreEvent::NotificationDefaults`).
- [`src/inbox.rs`](../crates/diddy-core/src/inbox.rs) — Inbox > Notifications: pages of `GET /notifications` (all or highlights only) as plain `InboxNotification`s, local decryption, the plain-text body labels.
- [`src/saved_messages.rs`](../crates/diddy-core/src/saved_messages.rs) — Saved messages in the previous client's `app.diddy.saved_messages` account data: parse, merge with removal markers, limits, read-change-write with a re-merge when another device wrote in between.
- [`src/room_settings.rs`](../crates/diddy-core/src/room_settings.rs) — `RoomSettings` snapshot and its watcher, the power-level check per setting, and `change_room` (name, topic, avatar, main address, encryption, join rule, history visibility).
- [`src/search.rs`](../crates/diddy-core/src/search.rs) — `search_messages`: message search over the server `/search` API (newest first, one room or all, `next_batch` paging; unencrypted rooms only), with the hit conversion (edits fold into their original, snippet around the match) and the error wording as pure functions.
- [`src/presence.rs`](../crates/diddy-core/src/presence.rs) — Presence presets ↔ Matrix states (DND as `unavailable` + account-data marker), persisted settings.
- [`src/media.rs`](../crates/diddy-core/src/media.rs) — Authenticated media/thumbnail fetches with a 64 MiB process-wide LRU byte cache.
- [`src/media_message.rs`](../crates/diddy-core/src/media_message.rs) — Images, stickers, video, audio and files: SDK→DTO conversion, preview choice, upload preparation (size limit, thumbnail, blurhash), `fetch_media_source` and `send_attachment`.
- [`src/voice.rs`](../crates/diddy-core/src/voice.rs) — Voice messages: `VoiceClip`, waveform rules (levels → 0..1024, at most 256 values), file name, and `send_voice_message` (an `m.audio` with the MSC3245 voice flag and MSC1767 duration/waveform, built by matrix-sdk from `AttachmentInfo::Voice`).
- [`src/encryption.rs`](../crates/diddy-core/src/encryption.rs) — Plain-data encryption model: status enums, verification stages, recovery-key helpers, QR image, cancel messages.
- [`src/encryption_service.rs`](../crates/diddy-core/src/encryption_service.rs) — `impl Core`: status watcher, verification flows (SAS/QR), recovery commands, logout check.
- [`src/call.rs`](../crates/diddy-core/src/call.rs) — `impl Core`: call commands (join/leave/mute/deafen/share/devices), room-call indicator, TLS provider installation; the join and media paths are `livekit`-gated.
- [`src/incoming_call.rs`](../crates/diddy-core/src/incoming_call.rs) — Pure rules for incoming calls: parsing MSC4075/MSC4310 events, live-and-for-us, ring or notify, expiry, and the state of the calls on offer.
- [`src/incoming_call_service.rs`](../crates/diddy-core/src/incoming_call_service.rs) — `impl Core`: the sync event handler, the `IncomingCall` events, expiry timers, call-membership watching, decline and dismiss.
- [`src/update.rs`](../crates/diddy-core/src/update.rs) — GitHub release checker: semver comparison, platform asset selection, `UpdateAvailable`.
- [`src/update/install.rs`](../crates/diddy-core/src/update/install.rs) — Update installation: SHA-256 verification, AppImage replacement, Windows installer, macOS disk image.

### `crates/diddy-ui` (GPUI front end)

- [`src/lib.rs`](../crates/diddy-ui/src/lib.rs) — `init` (settings, theme, `AppState`, idle tracking, settings→core push), main window open/show, quit-handles-call.
- [`src/state.rs`](../crates/diddy-ui/src/state.rs) — `AppState` entity: event pump, `apply` for every `CoreEvent`, room/rail selection, focused room, switching to another account's `Core` and reporting idle changes to the core.
- [`src/settings.rs`](../crates/diddy-ui/src/settings.rs) — `SettingsStore` global: load, edit-and-save, theme re-apply, window refresh.
- [`src/theme.rs`](../crates/diddy-ui/src/theme.rs) — Light/dark palettes, accent colours, system-appearance following, rem size for font scaling.
- [`src/rail.rs`](../crates/diddy-ui/src/rail.rs) — Pure rail/room-list logic: selection validity, list rows, unread aggregation, Matrix-ID shape check.
- [`src/explore_model.rs`](../crates/diddy-ui/src/explore_model.rs) — Pure paging state of the Explore directory list: stale-answer guard, dedupe, retry, end detection.
- [`src/space_model.rs`](../crates/diddy-ui/src/space_model.rs) — Pure tree of the space lobby: lazy levels, unfolding, paging, retry, cycle guard, row order.
- [`src/timeline_model.rs`](../crates/diddy-ui/src/timeline_model.rs) — Pure timeline view-model: diff application, row bookkeeping, grouping, receipt collapsing, typing sentences, date labels, `TypingNotifier`.
- [`src/membership_model.rs`](../crates/diddy-ui/src/membership_model.rs) — Pure view-model for invites and the member list: grouping, wording, ordering, filtering.
- [`src/message_model.rs`](../crates/diddy-ui/src/message_model.rs) — Pure view-model for message actions: composer modes (reply/edit), last editable message, reaction tooltips, available actions.
- [`src/images.rs`](../crates/diddy-ui/src/images.rs) — Decoded-image cache per MXC URI and size; fetches thumbnails through the core, sniffs the format from bytes.
- [`src/media_cache.rs`](../crates/diddy-ui/src/media_cache.rs) — Decoded timeline pictures and blurhash placeholders, and the state of "Save" downloads.
- [`src/media_model.rs`](../crates/diddy-ui/src/media_model.rs) — Pure helpers for media: box sizes, labels, upload progress, safe file names.
- [`src/audio.rs`](../crates/diddy-ui/src/audio.rs) — `Audio` global wrapping the `diddy-audio` player and soundboard.
- [`src/desktop.rs`](../crates/diddy-ui/src/desktop.rs) — App identity, system notifications (tagged per room), unread totals, window title.
- [`src/assets.rs`](../crates/diddy-ui/src/assets.rs) — Compiled-in SVG assets (logo, app icon, spinner) as a GPUI `AssetSource`.
- [`src/idle.rs`](../crates/diddy-ui/src/idle.rs) — Feeds keyboard and window-wide mouse activity into `AppState` and runs the inactivity timer.
- [`src/call_state.rs`](../crates/diddy-ui/src/call_state.rs) — `CallUiState`: which rooms have calls, our session, join/error state from `CallEvent`s, and the incoming calls on offer.
- [`src/components/mod.rs`](../crates/diddy-ui/src/components/mod.rs) — Widget re-exports, `v_flex`/`h_flex` helpers, text-input key binding.
- [`src/components/avatar.rs`](../crates/diddy-ui/src/components/avatar.rs) — Avatar: image or initials, presence dot.
- [`src/components/blink.rs`](../crates/diddy-ui/src/components/blink.rs) — Blinking cursor for text inputs (adapted from GPUI Kit, Apache-2.0).
- [`src/components/button.rs`](../crates/diddy-ui/src/components/button.rs) — Button with primary/ghost variants and a loading state.
- [`src/components/context_menu.rs`](../crates/diddy-ui/src/components/context_menu.rs) — Right-click menu floating above everything.
- [`src/components/modal.rs`](../crates/diddy-ui/src/components/modal.rs) — Dialog centred over a dimmed backdrop.
- [`src/components/qr_code.rs`](../crates/diddy-ui/src/components/qr_code.rs) — Draws a `QrImage` module grid on a canvas, with quiet zone.
- [`src/components/segmented.rs`](../crates/diddy-ui/src/components/segmented.rs) — Segmented control (used for the theme mode picker).
- [`src/components/spinner.rs`](../crates/diddy-ui/src/components/spinner.rs) — Animated SVG spinner.
- [`src/components/status_menu.rs`](../crates/diddy-ui/src/components/status_menu.rs) — Presence picker with status message; `IdleTracker`, the pure logic behind automatic idle.
- [`src/components/text_input.rs`](../crates/diddy-ui/src/components/text_input.rs) — Single-line text field: IME, selection, clipboard, undo, blinking cursor, context menu, password masking.
- [`src/components/toggle.rs`](../crates/diddy-ui/src/components/toggle.rs) — Toggle switch.
- [`src/components/tooltip.rs`](../crates/diddy-ui/src/components/tooltip.rs) — Hover tooltip bubble.
- [`src/components/undo.rs`](../crates/diddy-ui/src/components/undo.rs) — Undo history for text fields (snapshot-based, GPUI Kit grouping rules).
- [`src/emoji/mod.rs`](../crates/diddy-ui/src/emoji/mod.rs) — Emoji metadata, search and ranking, shortcode replacement/completion, usage recents (`emoji-recents.json`).
- [`src/emoji/picker.rs`](../crates/diddy-ui/src/emoji/picker.rs) — Searchable, virtualised emoji picker with category tabs and skin tones.
- [`src/emoji/sticker_picker.rs`](../crates/diddy-ui/src/emoji/sticker_picker.rs) — Sticker board of the composer: one tab per pack, a grid of stickers, click sends.
- [`src/rich_text/mod.rs`](../crates/diddy-ui/src/rich_text/mod.rs) — Re-exports for the rich-text pipeline.
- [`src/rich_text/parse.rs`](../crates/diddy-ui/src/rich_text/parse.rs) — Parses Matrix-formatted HTML (html5ever) or plain text into a safe document model: runs, blocks, links, mentions, spoilers.
- [`src/rich_text/render.rs`](../crates/diddy-ui/src/rich_text/render.rs) — Renders the document as GPUI elements; spoiler reveal state; emoji-only enlargement.
- [`src/views/mod.rs`](../crates/diddy-ui/src/views/mod.rs) — View re-exports.
- [`src/views/root.rs`](../crates/diddy-ui/src/views/root.rs) — `DiddyRoot`: switches between login, registration, workspace and the settings overlay; window title and focus handling.
- [`src/views/login.rs`](../crates/diddy-ui/src/views/login.rs) — Login form: password and/or "Continue with <server>", depending on what the homeserver offers.
- [`src/views/register.rs`](../crates/diddy-ui/src/views/register.rs) — Registration wizard UI driven by `RegistrationStep`s, or just the browser sign-up where the server requires it.
- [`src/views/connections.rs`](../crates/diddy-ui/src/views/connections.rs) — "Your connections": the accounts with Open / Delete ("Really delete?") and "Open a separate login" for another server.
- [`src/views/oauth.rs`](../crates/diddy-ui/src/views/oauth.rs) — Shared by login and register: server lookup while typing, opening the browser, the waiting/cancel state.
- [`src/views/reset_password.rs`](../crates/diddy-ui/src/views/reset_password.rs) — The reset-password page behind "Forget Password?": email and new password, "Verification Request Sent" with Continue, or the account website on OAuth servers.
- [`src/views/sidebar.rs`](../crates/diddy-ui/src/views/sidebar.rs) — Space rail, room list (with sub-space headers), new-DM form, account footer (presence menu, security, sign out).
- [`src/views/sidebar/membership.rs`](../crates/diddy-ui/src/views/sidebar/membership.rs) — The invite list, the left rooms and the sidebar's create/join/leave menus.
- [`src/views/explore.rs`](../crates/diddy-ui/src/views/explore.rs) — Explore page (rail compass): search, other servers, endless scroll, join/open per row.
- [`src/views/listing.rs`](../crates/diddy-ui/src/views/listing.rs) — Shared row of rooms one may not be in yet (directory, space browser).
- [`src/views/lobby.rs`](../crates/diddy-ui/src/views/lobby.rs) — Space lobby page ("Lobby" above a space's rooms): unfold sub-spaces, join or open each child, suggested markers.
- [`src/views/room_dialogs.rs`](../crates/diddy-ui/src/views/room_dialogs.rs) — Dialogs to join, create, leave and forget rooms, to create a space and to invite someone.
- [`src/views/member_panel.rs`](../crates/diddy-ui/src/views/member_panel.rs) — Right-hand member list with search, roles and presence.
- [`src/views/room_menu.rs`](../crates/diddy-ui/src/views/room_menu.rs) — The notification and settings entries of the room menus (sidebar right-click, header "⋯"), and the dialogs they open.
- [`src/views/room_settings.rs`](../crates/diddy-ui/src/views/room_settings.rs) — The room settings dialog: General and Security tabs, controls disabled with a reason when not permitted.
- [`src/views/timeline.rs`](../crates/diddy-ui/src/views/timeline.rs) — The message list: virtual list, snapshot/diff application, pagination, read receipts, typing line, rich text.
- [`src/views/workspace.rs`](../crates/diddy-ui/src/views/workspace.rs) — Sidebar + timeline + composer layout; sending, typing notices, emoji picker, banners.
- [`src/views/workspace/actions.rs`](../crates/diddy-ui/src/views/workspace/actions.rs) — Reply/edit composer modes, Up to edit the last message, delete confirmation, opening the thread panel.
- [`src/views/workspace/membership.rs`](../crates/diddy-ui/src/views/workspace/membership.rs) — The member panel's lifetime, the room header menu and where the room dialogs go.
- [`src/views/message_actions.rs`](../crates/diddy-ui/src/views/message_actions.rs) — Hover bar with quick reactions, message context menu, reaction chips, reply quote, thread summary; shared by timeline and thread panel.
- [`src/views/thread_panel.rs`](../crates/diddy-ui/src/views/thread_panel.rs) — Right-hand thread panel with its own message list and composer.
- [`src/views/media_message.rs`](../crates/diddy-ui/src/views/media_message.rs) — Pictures and file cards in the room timeline and thread panel, with upload progress.
- [`src/views/image_viewer.rs`](../crates/diddy-ui/src/views/image_viewer.rs) — Full-size picture overlay.
- [`src/views/attachments.rs`](../crates/diddy-ui/src/views/attachments.rs) — Files waiting to be sent (picked, dropped or pasted), in a bar above the composer.
- [`src/views/voice_recorder.rs`](../crates/diddy-ui/src/views/voice_recorder.rs) — The composer's microphone button: records with `diddy-audio`, shows timer/discard/send while recording, hands the clip to the workspace.
- [`src/views/security.rs`](../crates/diddy-ui/src/views/security.rs) — Security center: verify banner, verification dialogs (emoji/QR), recovery key and backup dialogs, logout warning.
- [`src/views/notification_settings.rs`](../crates/diddy-ui/src/views/notification_settings.rs) — The account's notification rules in Settings → Notifications: defaults for direct and group rooms, `@room`, keywords.
- [`src/views/settings.rs`](../crates/diddy-ui/src/views/settings.rs) — Settings modal: appearance (theme, accent, text size), privacy, notifications, about.
- [`src/views/call.rs`](../crates/diddy-ui/src/views/call.rs) — Room-header call control and the call panel: participants, video tiles, mute/deafen/share controls.
- [`src/views/call_devices.rs`](../crates/diddy-ui/src/views/call_devices.rs) — Shared camera/microphone/speaker pickers for the call panel's Devices popover and the Voice & video settings.
- [`src/views/incoming_call.rs`](../crates/diddy-ui/src/views/incoming_call.rs) — Incoming-call banner: caller, room, Join / Decline / Dismiss.
- [`src/views/update_banner.rs`](../crates/diddy-ui/src/views/update_banner.rs) — Update banner and its install/download/restart state machine.

### `crates/diddy-call` (call adapter)

- [`src/lib.rs`](../crates/diddy-call/src/lib.rs) — Crate docs; gates the media modules behind the `livekit` feature.
- [`src/view.rs`](../crates/diddy-call/src/view.rs) — Plain-data call state for the UI: `CallEvent`, `CallSessionView`, `CallStatus`, `VideoFrame`, `FrameSlot` (bounded latest-frame slot), `ShareSource`.
- [`src/model.rs`](../crates/diddy-call/src/model.rs) — Pure mapping from the MatrixRTC SDK's roster and status to the UI view (who is speaking, local flags, wording).
- [`src/pcm.rs`](../crates/diddy-call/src/pcm.rs) — Pure sample handling: downmixing, resampling, 10 ms framing, playback mixing with a bounded queue.
- [`src/video.rs`](../crates/diddy-call/src/video.rs) — Pure I420→BGRA conversion with subsampling of large frames.
- [`src/session.rs`](../crates/diddy-call/src/session.rs) — The call actor (`livekit`): joins through the MatrixRTC SDK, owns the audio and screen pipelines, serves commands and SDK events, emits `CallEvent`s.
- [`src/session/camera_track.rs`](../crates/diddy-call/src/session/camera_track.rs) — The published camera track: feeds captured I420 frames to LiveKit at the frame interval and keeps the local preview slot.
- [`src/observe.rs`](../crates/diddy-call/src/observe.rs) — Watches who is in a room's call without joining it (`livekit`).
- [`src/audio.rs`](../crates/diddy-call/src/audio.rs) — Microphone capture and participant playback on dedicated threads (`rodio`/`cpal`), libwebrtc echo cancellation and noise suppression in between.
- [`src/screen.rs`](../crates/diddy-call/src/screen.rs) — Screen/window capture via libwebrtc's desktop capturer (X11/PipeWire, ScreenCaptureKit, DXGI/GDI), converted to I420.
- [`src/camera.rs`](../crates/diddy-call/src/camera.rs) — Camera capture via `camera-rs` (V4L2, AVFoundation, Media Foundation), device listing, JPEG/RGB decoding and I420 conversion.
- [`src/camera_unsupported.rs`](../crates/diddy-call/src/camera_unsupported.rs) — Stub camera backend for other targets: no devices, capture fails with a clear error.

### `crates/diddy-audio` (app sounds, voice recording)

- [`src/lib.rs`](../crates/diddy-audio/src/lib.rs) — `AppSound` enum, `AudioConfig` (master volume, per-sound switches), re-exports.
- [`src/playback.rs`](../crates/diddy-audio/src/playback.rs) — `AudioPlayer`: a cloneable command handle over a dedicated `rodio` thread; plays synthesised sounds and clips.
- [`src/decode.rs`](../crates/diddy-audio/src/decode.rs) — Symphonia decoding of clips to interleaved PCM (≤ 5 s).
- [`src/soundboard.rs`](../crates/diddy-audio/src/soundboard.rs) — The clip library in `<data dir>/soundboard`: metadata JSON, import/rename/emoji/volume/delete, lock file.
- [`src/recorder.rs`](../crates/diddy-audio/src/recorder.rs) — `VoiceRecorder`: microphone capture for voice messages on its own `cpal` thread (the call microphone setting, no call processing), with elapsed time and loudness levels.
- [`src/voice_encode.rs`](../crates/diddy-audio/src/voice_encode.rs) — Resampling to 48 kHz, the loudness meter and streaming Ogg/Opus encoding (24 kb/s, pure-Rust `opus-pure`), gapless at the end.
- [`src/synthesis.rs`](../crates/diddy-audio/src/synthesis.rs) — Synthesised app sounds (sine/triangle waveforms) as rodio sources.

### `crates/xtask` (release tooling)

- [`src/main.rs`](../crates/xtask/src/main.rs) — `cargo xtask` entry point: `plan` and `set-version <ver> [--if-newer]`.
- [`src/plan.rs`](../crates/xtask/src/plan.rs) — `plan`: reads the workflow environment, asks GitHub (through `gh`) for releases and CI runs, writes channel, commit, version and tag.
- [`src/gate.rs`](../crates/xtask/src/gate.rs) — Pure release decisions: whether an automatic run publishes a nightly, whether a commit's checks have to run again.
- [`src/version.rs`](../crates/xtask/src/version.rs) — Versions, tags and names of the stable, nightly and preview channels.
- [`src/files.rs`](../crates/xtask/src/files.rs) — Reads and rewrites the version in `Cargo.toml` and `Cargo.lock` as plain text edits, keeping formatting.
- [`src/time.rs`](../crates/xtask/src/time.rs) — UTC calendar arithmetic, so the tooling needs no date crate.