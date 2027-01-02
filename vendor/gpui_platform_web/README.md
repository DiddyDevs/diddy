# gpui_platform_web (patched)

`gpui_platform_web` 0.3.0 from crates.io (GPUI in the browser), patched in
through `[patch.crates-io]` in the workspace `Cargo.toml`.

The patches are marked "Diddy patch".

`src/events.rs` captures clipboard files while the paste event still has
access to them. The browser client supplies virtual paths through
`set_file_paste_handler`, exported in `src/gpui_platform_web.rs`. This needs
the `FileList` feature of `web-sys`. Image-only pastes keep the upstream path.

`src/platform.rs` names an active window only while the page is visible and has the focus, and
`activate` in `src/window.rs` no longer claims that it is. Upstream names the window for as long as
it is open, so GIFs and nameplate videos went on in a background tab (#1502).

`src/canvas_fallback.rs` decides which characters that no loaded font has are drawn with the fonts of the
browser. The others are empty boxes.

- Every sequence of emoji joined by U+200D. Upstream knows people with a
  profession and eleven more sequences, so 🤷‍♂️, 😮‍💨 and 🧔‍♀️ were boxes.
- Symbols, and letters that look the same wherever they stand (𝓗, ᴥ, Ａ, ∀, ⠿),
  with `CanvasFontFallback::EmojiAndCjk`. Names are often written with them.
  Scripts that join or reorder their letters are left out, as upstream does:
  `crates/diddy-browser/src/scripts.rs` loads fonts for those.

`src/task_queue.rs` and `schedule_runnable` in `src/dispatcher.rs` run the tasks of the main thread
from a queue with priorities, one for each message of a `MessageChannel`. Upstream gives every task
its own `setTimeout`, which browsers delay by 4 ms in chains and by seconds or minutes in hidden
tabs, and which has no priorities. This needs the `MessageChannel` and `MessagePort` features of
`web-sys`.

The tests of the font fallback and of the queue are in `crates/diddy-browser/tests/fallback.rs` and
`tests/task_queue.rs`: the crate is excluded from the workspace, as `gpui_renderer_wgpu` is.

When GPUI is upgraded, check for each change whether upstream has it; re-apply
the others to the new version. When none is left, delete this directory and the
patch entry.
