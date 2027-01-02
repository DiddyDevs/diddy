# gpui_renderer_wgpu (patched)

`gpui_renderer_wgpu` 0.3.0 from crates.io (GPUI's Linux renderer and text
system), patched in through `[patch.crates-io]` in the workspace `Cargo.toml`.

The changes, each marked "Diddy patch":

- `src/cosmic_text_system.rs`: families loaded as members of a font's fallback
  list (`FontFallbacks`) no longer need a glyph for `m`. Upstream skips such
  faces, so Noto Color Emoji never joined Diddy's emoji fallback list and
  cosmic-text drew emoji with DejaVu Sans' monochrome glyphs instead (#644).
  Primary fonts keep the check.
- `src/best_face.rs` instead of the `font-kit` feature: which face of a family a
  font asks for. It was all Linux took from `font-kit`, which brought FreeType and
  the fontconfig bindings; glyphs are drawn with `swash`. The tests are in
  `crates/diddy/tests/best_face.rs`.
- `src/cosmic_text_system.rs`, `layout_line`: the lines laid out last are kept
  (`src/recent.rs`), up to 2 MB and with texts up to 2048 bytes. GPUI's own cache
  only has the last frame, so another room, a message scrolled back to and every
  menu were shaped again. They are found by all that the layout depends on (text,
  font size, font runs) and dropped when fonts are added. Nothing is kept while a
  sink wants to hear of missing glyphs. The tests are in
  `crates/diddy/tests/recent.rs` and `kept_lines.rs`.
- `src/cosmic_text_system.rs`: without system fonts (the browser), the system
  font that was asked for falls back to the bundled Inter when it was not added.
  GPUI's web platform asks for IBM Plex Sans, so text outside the window's root
  style (tooltips, drag previews) and unknown families panicked. The test is in
  `crates/diddy/tests/browser_fonts.rs`.
- `src/cosmic_text_system.rs`, `is_emoji`: what Unicode wants as a coloured
  emoji is drawn with the colour font of the fallback list, also where the
  primary font has a plain sign for it. Upstream asks the primary font first, so
  ❤️, ☀️, ⚠️, 1️⃣ and ⬜ were Inter's. The test is in
  `crates/diddy/tests/emoji_font.rs`.
- `src/cosmic_text_system.rs`, `prewarm`: reads the installed fonts on a thread
  of its own. `CosmicTextSystem::new` then takes them over and waits for them
  only when something needs a font (`LazyState`); fonts added before that are
  kept and added after them, as always. Upstream opens and parses every font
  file on the main thread before anything else. Without `prewarm` nothing
  changes. The test is in `crates/diddy/tests/installed_fonts.rs`.
- `src/colr_v1.rs`: emoji of COLRv1 fonts are painted with `vello_cpu`. swash
  draws only COLRv0 layers and bitmaps, so with the Noto Color Emoji that Fedora
  ships, which has neither, every emoji was invisible. The test is in
  `crates/diddy/tests/colr_emoji.rs`.
- `src/wgpu_context.rs`, `WgpuContext::for_window`: the OpenGL driver is only
  loaded when it could win. Upstream starts Vulkan and OpenGL together, and an
  OpenGL context that is never used costs about 30 MB of Mesa's heap and its
  threads. `AdapterRank` is upstream's order of adapters as plain data; a
  Vulkan adapter that ranks before every possible OpenGL one (hardware, the GPU
  of the display server or the one of `GPUI_DEVICE_ID`) is taken at once.
  Otherwise, and when no such adapter can draw to the window or there is no
  Vulkan at all, OpenGL is asked too and all adapters are tried in upstream's
  order. The driver that is not chosen is dropped again. The tests are in
  `crates/diddy/tests/graphics_adapter.rs`.
- `src/wgpu_context.rs`, `instance`: no validation of indirect draws. The
  renderer has none, and the validation keeps compute pipelines.
- `src/wgpu_context.rs`, `SHARED_BLOCK`: the memory blocks that small textures
  share stay at 4 MB instead of growing from 8 to 64 MB. The allocator always
  keeps one, and video must not leave a large one behind.
- `src/wgpu_atlas.rs`: the first page of each kind of tile is 256 × 256 and the
  others are 512 × 512, instead of 1024 × 1024 for all (4 MiB in colour), and images over 128 pixels get
  a texture of their own, which goes with them. On shared pages they left holes
  that the avatars next to them kept alive.
- `src/wgpu_atlas.rs`: such an image goes to its texture when it is added and
  not through a copy that waits for the frame, unless red and blue have to change
  places or a lot is waiting already (`upload_texture`). When it is removed, its
  texture is kept for up to a second for the next image of the same size, at most
  two and 32 MB (`src/spares.rs`, not in the browser): a video needs a new one
  with every frame. The test is in `crates/diddy/tests/spares.rs`.
- `src/canvases.rs`, with `get_or_insert_with` and `copy_canvas` in `src/wgpu_atlas.rs` (browser
  only): `show_canvas` gives an image the picture of a canvas, which the browser copies to the
  texture (`copy_external_image_to_texture`). Upstream takes only pixels, so each picture of a
  video was read back from the graphics card, copied into WebAssembly and written out again. The
  textures of images can be drawn to there, which WebGPU asks for. The caller must check that the
  browser can copy canvases (`crates/diddy-browser/web/frames.js`), as wgpu panics without the call.
- `src/planar.rs` and `src/planar.wgsl`, with `get_or_insert_with` and `show_planes` in
  `src/wgpu_atlas.rs` (not in the browser): `show_planes` gives an image the picture of a video in the
  planes it was decoded to. They are written to one texture, and a pass of its own draws them to the
  texture of the image, converted and scaled. Upstream takes only BGRA. Software adapters are left
  out, and after an error the processor converts the pictures again (`converts_planes`). The tests
  are in `crates/diddy/tests/planar_video.rs`.
- `src/wgpu_renderer.rs`: the depth buffer has 16 instead of 32 bits for a pixel, and the buffer
  for instances starts with 256 KiB instead of 2 MiB and grows as before.
- `Cargo.toml`: no Metal and WebGPU backends of `wgpu` on Linux and FreeBSD.
- `src/wgpu_renderer.rs`: no pipeline for `surfaces`, which this renderer never
  draws. The graphics context goes with the last window (`impl Drop for
  WgpuRenderer`), so an app in the tray keeps no driver memory; the next
  window creates it again.
- `src/wgpu_renderer.rs`: the pipelines are made for the first frame
  (`ensure_pipelines`) and not with the renderer. A window on Wayland starts
  transparent and learns that it is opaque before that frame, and upstream made
  all of them twice. They are made side by side, a thread each
  (`src/side_by_side.rs`), except with OpenGL, whose one context the threads
  would only wait for, and in the browser. The test is in
  `crates/diddy/tests/side_by_side.rs`.
- Removed the upstream text layout benchmark and its Criterion dependency.
  Its font fixtures are absent from this tree.
- Removed the unused surface shader entry points and bindings in
  `src/shaders.wgsl`. This renderer does not submit surface batches.

When GPUI is upgraded, check for each change whether upstream has it; re-apply
the others to the new version. When none is left, delete this directory and the
patch entry.

The crate is excluded from the workspace: its tests need GPUI's test fonts,
which are not part of the published crate.
