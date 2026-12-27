# gpui_platform_web (patched)

`gpui_platform_web` 0.3.0 from crates.io (GPUI in the browser), patched in
through `[patch.crates-io]` in the workspace `Cargo.toml`.

The changes are marked "Diddy patch". Most are in `src/canvas_fallback.rs`. It
decides which characters that no loaded font has are drawn with the fonts of the
browser. The others are empty boxes.

- Every sequence of emoji joined by U+200D. Upstream knows people with a
  profession and eleven more sequences, so 🤷‍♂️, 😮‍💨 and 🧔‍♀️ were boxes.
- Symbols, and letters that look the same wherever they stand (𝓗, ᴥ, Ａ, ∀, ⠿),
  with `CanvasFontFallback::EmojiAndCjk`. Names are often written with them.
  Scripts that join or reorder their letters are left out, as upstream does:
  `crates/diddy-browser/src/scripts.rs` loads fonts for those.

The other is in `src/platform.rs`: `on_system_wake`, which upstream leaves empty,
is called when the browser says that the network is back.

The tests are in `crates/diddy-browser/tests/fallback.rs`: the crate is excluded
from the workspace, as `gpui_renderer_wgpu` is.

When GPUI is upgraded, check for each change whether upstream has it; re-apply
the others to the new version. When none is left, delete this directory and the
patch entry.
