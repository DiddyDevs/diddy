# Development

Building, running, testing and changing Diddy. For what the code does, see
[architecture.md](architecture.md); for the release packages, see
[packaging.md](packaging.md) and [packaging-macos-windows.md](packaging-macos-windows.md).

## Building

### Prerequisites

A stable Rust toolchain (`rust-toolchain.toml` pins the channel and adds
`rustfmt` and `clippy`; `rust-version` is 1.100, edition 2024) plus the
system packages:

- **Linux** (Debian/Ubuntu):
  `build-essential cmake clang pkg-config libxkbcommon-dev libxkbcommon-x11-dev
  libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev libxcb-randr0-dev
  libxcb-xfixes0-dev libfontconfig-dev libfreetype-dev libssl-dev
  libasound2-dev libglib2.0-dev`, plus **clang 21 or newer** for libwebrtc
  (calls), e.g. from [apt.llvm.org](https://apt.llvm.org), built with
  `CC=clang-21 CXX=clang++-21`.
- **macOS**: Xcode.
- **Windows**: Visual Studio Build Tools with "Desktop development with C++".

The clang requirement comes from `webrtc-sys` inside the `livekit` feature: it
compiles against libwebrtc's hermetic libc++, which needs clang ≥ 21. CI does
exactly this ([.github/workflows/checks.yml](../.github/workflows/checks.yml)).

### The `livekit` feature

The `livekit` feature (default, in `diddy-core` and `diddy-call`) downloads a
prebuilt libwebrtc at build time and enables calls. Build with
`--no-default-features` to skip the media stack entirely: the crate still
compiles, and every call command then fails with "This build of Diddy was made
without call support." Use it when you change nothing around calls and want
the fast build.

### Build and run

```sh
cargo run            # dev profile; dependencies are optimised (see below)
cargo run --release  # thin LTO, single codegen unit, stripped
cargo test --workspace --profile ci
```

The first build of a fresh checkout takes several minutes (libwebrtc alone is
large). Be patient with it; subsequent builds are incremental.

Two patches in the workspace `Cargo.toml` matter on Linux: Zed's forks of
`calloop` (idle callbacks must not starve input) and `khronos-egl` (return an
error instead of panicking on misreporting EGL drivers). They implement fixes
GPUI recommends for applications that no release has shipped yet — leave them
in place.

## The `ci` profile

CI runs clippy and tests and builds the app with `--profile ci`
([`Cargo.toml`](../Cargo.toml)):

```toml
[profile.ci]
inherits = "dev"
debug = false
incremental = false

[profile.ci.package."*"]
opt-level = 0
```

Why: dependencies compile and link much faster unoptimised and without debug
info, and the tests need neither. A clean `--profile ci` build takes minutes
instead of half an hour. The dev profile is the opposite trade — our crates
rebuild fast while dependencies stay optimised (`opt-level = 2` for
`[profile.dev.package."*"]`) — so use dev for running the app and `ci` for
checks. Match CI locally before pushing:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --locked --profile ci -- -D warnings
cargo build --workspace --all-targets --locked --profile ci
cargo test --workspace --locked --profile ci
```

The build step links the app itself, not only the test binaries. Those do not
reach every native library the app needs (libwebrtc's screen capture needs GIO
on Linux), so a missing library shows up only in the app. With `--all-targets`
the features match the test build, so `cargo test` compiles nothing again.

## Running

Environment variables (all read once at start-up):

| Variable | Effect |
|---|---|
| `DIDDY_LOG` | `tracing` env-filter, e.g. `DIDDY_LOG=debug,matrix_sdk=info`. Default: `info,matrix_sdk=warn,matrix_sdk_ui=warn,matrix_sdk::http_client=info`, plus the expected-404 filter described in [architecture.md](architecture.md#log-filtering). Setting `DIDDY_LOG` replaces both: nothing is filtered but what your directives drop. |
| `DIDDY_PROFILE_DIR` | Use this directory instead of the system data directory — run two separate instances side by side, or test against a clean profile: `DIDDY_PROFILE_DIR=/tmp/diddy-test cargo run`. |
| `DIDDY_NO_UPDATE_CHECK` | `1` disables the GitHub release check (see [auto-update.md](auto-update.md)). |

The data directory holds `session.json`, `settings.json`, `presence.json`,
the encrypted SQLite stores and the soundboard/emoji files — listed in
[architecture.md](architecture.md#persisted-state). Deleting it is the hard
reset; signing out keeps `settings.json` and `presence.json`.

There is no test mode or fixture server: the app talks to a real homeserver.
For UI work without an account, any homeserver with registration open works;
`matrix.org` is the pre-filled default.

## Testing

The codebase is structured so that most logic is testable without a
homeserver, a display or audio hardware:

- **Pure logic lives in plain functions and structs** with `#[cfg(test)]`
  modules next to them: the timeline conversion
  ([`timeline.rs`](../crates/diddy-core/src/timeline.rs)), space hierarchy
  ([`spaces.rs`](../crates/diddy-core/src/spaces.rs)), notification filters
  ([`notifications.rs`](../crates/diddy-core/src/notifications.rs)), session
  persistence against an in-memory keychain fake
  ([`session.rs`](../crates/diddy-core/src/session.rs)), the rail and
  timeline view-models ([`rail.rs`](../crates/diddy-ui/src/rail.rs),
  [`timeline_model.rs`](../crates/diddy-ui/src/timeline_model.rs)), the call
  roster mapping ([`model.rs`](../crates/diddy-call/src/model.rs)) and the
  PCM/video conversions.
- **Follow that pattern for new code.** If a change has rules (wording,
  ordering, filtering, clamping), put the rules in a pure function and test
  it; keep the GPUI/SDK glue around it thin. The brief for contributors and
  agents alike is: verify with unit tests and compile checks where there is no
  display server.
- **Platform-specific code** is `cfg`-gated and only compiled where it runs;
  CI builds the whole workspace on Linux, macOS and Windows, so a break on
  any platform fails the build. When you cannot test a platform change, say
  so in the commit.
- Run everything with `cargo test --workspace --profile ci` (or
  `cargo test -p diddy-core` for one crate). Doc comments and `why` matter
  more than test counts here: existing tests pin the *wording* of state lines
  and notification texts on purpose.

## Code conventions

Taken from [AGENTS.md](../AGENTS.md) and the existing code:

- **Before every commit:** `cargo fmt --all`,
  `cargo clippy --workspace --all-targets --profile ci -- -D warnings`,
  `cargo test --workspace --profile ci`. All three must pass.
- **Every feature ships on Linux, macOS and Windows.** Use `cfg`-gated code
  where the platforms differ. If one platform cannot be supported, say which
  and why in the commit message.
- **Style:** small modules; doc comments that explain *why*, not *what*;
  no `unwrap()` outside tests (the workspace lint `unwrap_used` is a warning,
  `clippy.toml` allows it in tests); clippy clean with `-D warnings`;
  `unsafe_code` is forbidden workspace-wide.
- **English** for code, comments, commit messages and UI strings.
- **Shared hot files stay small and additive.** `crates/diddy-core/src/service.rs`,
  `crates/diddy-core/src/events.rs`, `crates/diddy-ui/src/state.rs` and
  `crates/diddy-ui/src/views/workspace.rs` are touched by many changes:
  append enum variants and match arms rather than reshuffling, put new
  functionality into new modules, and don't reformat or rename unrelated
  code. This keeps parallel work mergeable.
- **Roadmap:** tick the matching checkbox in [docs/roadmap.md](roadmap.md)
  when (and only when) the item is really done.
- **Pinned revs:** `matrix-sdk`/`matrix-sdk-ui` and `matrix-rtc-*` must stay
  on revs that share one `matrix-sdk` (see the comment in
  [`Cargo.toml`](../Cargo.toml)). Never add a second GPUI (e.g. through
  gpui-kit) — the workspace uses upstream Zed GPUI 0.3 only; a few components
  are *adapted* from GPUI Kit and say so in their headers.

## Adding a command and a `CoreEvent`, end to end

The pattern every feature follows. Example: a hypothetical "mark a room as
unread again" — a command on `Core`, and (because the room list must change)
the existing `CoreEvent::Rooms` re-emitted. Where a genuinely new event is
needed, step 3 shows that too; the reference implementation to copy is
`CoreEvent::Typing` (added in the same shape as everything else).

**1. Decide the data shape first.** New cross-boundary types are plain data in
`diddy-core`: `String`s, `Vec`s, small `Copy` enums, `Clone + Debug +
PartialEq` where the UI compares them. Never a matrix-sdk type
([`events.rs`](../crates/diddy-core/src/events.rs) shows the vocabulary;
[`timeline.rs`](../crates/diddy-core/src/timeline.rs) shows the conversion
style). If the shape needs SDK types to be built, the conversion belongs in
`diddy-core`, split into pure functions you can unit-test.

**2. Add the command** in `diddy-core`, in a new module or the closest
existing one (see the module map in [architecture.md](architecture.md#module-map)).
The shape is always the same — clone `self`, wrap the work in `self.run`,
emit events with `self.emit`:

```rust
// crates/diddy-core/src/mute.rs (a new module; `impl Core` works from anywhere
// in the crate)
impl Core {
    /// Marks `room_id` unread again.
    pub fn mark_unread(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            // ... SDK work here ...
            // Re-emit the room list so the UI sees the change. (`service.rs`
            // has a private `emit_room_state` helper that does exactly this.)
            let state = crate::room_state::load(&client).await;
            core.emit(CoreEvent::Spaces(state.spaces));
            core.emit(CoreEvent::Rooms(state.rooms));
            Ok(())
        })
    }
}
```

Re-export anything the UI needs from [`lib.rs`](../crates/diddy-core/src/lib.rs).
`CoreFuture<T>` is just a boxed future; the caller awaits it on whatever
executor it likes, so never block inside and never touch GPUI from here.

**3. Add a `CoreEvent` variant only if existing ones cannot carry the
change.** Then:

- Declare it in [`events.rs`](../crates/diddy-core/src/events.rs) (plain data,
  documented like its neighbours).
- Emit it from the core task that knows (`self.emit(...)`); remember the
  ordering rules that already exist — `Spaces` before `Rooms`, `Session`
  before the commands that need it.
- Handle it in [`AppState::apply`](../crates/diddy-ui/src/state.rs): mutate
  the entity and fall through to `cx.notify()`, or `cx.emit(event)` and
  return early if only a view should see it (that is what `Timeline` and
  `Typing` do). Events for a room the UI no longer has open must be ignored
  there or in the view (`is_current`).

**4. Consume it in the UI.** Read state from `AppState` (an entity:
`state.read(cx)`), run the command off the UI thread and log failures — the
established pattern:

```rust
// crates/diddy-ui/src/views/…
let request = state.read(cx).core().mark_unread(room_id);
cx.background_spawn(async move {
    if let Err(err) = request.await {
        tracing::warn!("marking unread failed: {err:#}");
    }
})
.detach();
```

For anything the user must see fail (login, sending, calls), keep the error
in the entity or view and render it — see
[`views/login.rs`](../crates/diddy-ui/src/views/login.rs) or
[`views/call.rs`](../crates/diddy-ui/src/views/call.rs).

**5. Persist settings the feature adds** (if any) in
[`diddy-core/src/settings.rs`](../crates/diddy-core/src/settings.rs): add the
field with a `Default`, keep loading forward compatible, push it to the core
from [`apply_settings_to_core`](../crates/diddy-ui/src/lib.rs) if the core
enforces it, and add the control in
[`views/settings.rs`](../crates/diddy-ui/src/views/settings.rs).

**6. Test and ship.** Unit-test the pure parts (step 1) next to the code;
run the three commands from
[the conventions above](#code-conventions); tick the roadmap checkbox if the
change completes one; name the platforms in the commit if any is missing.

## Where things live (quick index)

- Crate layout and data flows: [architecture.md](architecture.md)
- Calls protocol details: [calls.md](calls.md)
- Auto-update and release assets: [auto-update.md](auto-update.md)
- Linux packaging and Nix: [packaging.md](packaging.md)
- macOS/Windows packaging: [packaging-macos-windows.md](packaging-macos-windows.md)
- Feature status: [roadmap.md](roadmap.md)