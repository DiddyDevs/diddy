# gpui_platform_linux (patched)

`gpui_platform_linux` 0.3.0 from crates.io (GPUI's platform for Wayland and X11), patched in through
`[patch.crates-io]` in the workspace `Cargo.toml`.

The changes, each marked "Diddy patch":

- `src/linux/file_list.rs`, `src/linux/platform.rs` (`files_item`) and the two `clipboard.rs`: files
  copied in a file manager are read from the clipboard as files (`ClipboardEntry::ExternalPaths`), as
  on macOS and Windows, with their paths as text beside them. Upstream only reads text and pictures,
  so pasting a file gave its path. The test is in `crates/diddy/tests/file_list.rs`.
- `src/linux/clipboard_offer.rs`, the two `clipboard.rs` and what the two `client.rs` call of them:
  a copied picture reaches other programs. On Wayland it is offered as what it is (upstream offers
  text only and sends the text whatever is asked for), written to a pipe that does not block, and
  dropped once another program copies. On X11 it keeps its format (upstream copies text only, and
  its unused `set_image` calls everything PNG), goes in pieces if it is larger than the server's
  largest request, is held once, and one request that fails no longer ends the thread that answers
  them all. The primary selection stays text only. The test is in
  `crates/diddy/tests/clipboard_offer.rs`.
- `src/linux/wayland/toplevel_icon.rs`, `icon_pixels.rs` and what `client.rs` calls of them: the icon
  of a window in the taskbar on Wayland (`xdg-toplevel-icon-v1`), from `WindowOptions::icon` when the
  window opens and with `set_toplevel_icon` later. Upstream only has it on X11, and only at the
  start. The test is in `crates/diddy/tests/icon_pixels.rs`.
- `src/linux/wayland/background_blur.rs`, `blur_support.rs` and what `client.rs` calls of them:
  `blurs_behind_windows` tells whether the compositor blurs what is behind a window, from the
  `capabilities` of `ext-background-effect-v1` or from KDE's older protocol being there, and the
  windows report a changed appearance when that changes. Upstream asks for the blur without looking
  whether there is any. The test is in `crates/diddy/tests/blur_support.rs`.
- `src/linux/x11/client.rs` logs the errors from loading cursor icons and distinguishes them
  from icons that simply were not found.
- `src/linux/x11/monitor.rs`, `client.rs` and `window.rs`: a window on X11 draws at the rate of
  the monitor that shows most of it, also after it moves or the monitors change. Upstream takes the
  rate of the first monitor, once. It also asks for Mailbox as on Wayland, so that a timer that runs
  ahead of the display does not block the UI thread. The test is in
  `crates/diddy/tests/x11_monitor.rs`.
- `src/linux/dispatcher.rs`: two to four threads for background work instead of one per core of
  the processor. Each keeps its stack and a heap of its own.
- `Cargo.toml` asks for `ashpd` 0.14, which the tree has already through `oo7`, instead of 0.13.
  Its inhibit flags need no `enumflags2` (`platform.rs`), and with it comes zbus 6, whose builder
  methods give no `Result` any more (`power.rs`).

When GPUI is upgraded, check whether upstream has them; re-apply what it lacks. When nothing is
left, delete this directory and the patch entry.
