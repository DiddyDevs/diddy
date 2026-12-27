# gpui_platform_web (patched)

`gpui_platform_web` 0.3.0 from crates.io (GPUI in the browser), patched in
through `[patch.crates-io]` in the workspace `Cargo.toml`.

The changes are each marked "Diddy patch".

`src/canvas_fallback.rs` decides which characters that no loaded font has are
drawn with the fonts of the browser. The others are empty boxes.

- Every sequence of emoji joined by U+200D. Upstream knows people with a
  profession and eleven more sequences, so 🤷‍♂️, 😮‍💨 and 🧔‍♀️ were boxes.
- Symbols, and letters that look the same wherever they stand (𝓗, ᴥ, Ａ, ∀, ⠿),
  with `CanvasFontFallback::EmojiAndCjk`. Names are often written with them.
  Scripts that join or reorder their letters are left out, as upstream does:
  `crates/diddy-browser/src/scripts.rs` loads fonts for those.

`src/dispatcher.rs` runs the tasks of the page's one thread, and
`src/task_queue.rs` (new) decides in which order and for how long.

- Tasks wait in one queue, which a message on a `MessageChannel` empties for up
  to 5 ms at a time. Upstream sets a timer for each task: browsers hold back a
  timer set from a timer for 4 ms, and for up to a second in a hidden tab, so
  every chain of tasks waited without work to do.
- `Priority` counts: high before medium before low, 6 : 3 : 1 while all of them
  have work. Upstream ignores it here. Delayed tasks are still timers, and
  realtime audio is still a microtask.
- `Cargo.toml` asks web-sys for `MessageChannel` and `MessagePort`.

The tests are in `crates/diddy-browser/tests/fallback.rs` and `task_queue.rs`:
the crate is excluded from the workspace, as `gpui_renderer_wgpu` is.

When GPUI is upgraded, check for each change whether upstream has it; re-apply
the others to the new version. When none is left, delete this directory and the
patch entry.
