# gpui_platform_linux (patched)

`gpui_platform_linux` 0.3.0 from crates.io (GPUI's platform for Wayland and X11), patched in through
`[patch.crates-io]` in the workspace `Cargo.toml`.

The changes, each marked "Diddy patch":

- `src/linux/file_list.rs`, `src/linux/platform.rs` (`files_item`) and the two `clipboard.rs`: files
  copied in a file manager are read from the clipboard as files (`ClipboardEntry::ExternalPaths`), as
  on macOS and Windows, with their paths as text beside them. Upstream only reads text and pictures,
  so pasting a file gave its path. The test is in `crates/diddy/tests/file_list.rs`.
- `src/linux/wayland/toplevel_icon.rs`, `icon_pixels.rs` and what `client.rs` calls of them: the icon
  of a window in the taskbar on Wayland (`xdg-toplevel-icon-v1`), from `WindowOptions::icon` when the
  window opens and with `set_toplevel_icon` later. Upstream only has it on X11, and only at the
  start. The test is in `crates/diddy/tests/icon_pixels.rs`.
- `src/linux/x11/client.rs` logs the errors from loading cursor icons and distinguishes them
  from icons that simply were not found.
- `Cargo.toml` asks for `ashpd` 0.14, which the tree has already through `oo7`, instead of 0.13.
  Its inhibit flags need no `enumflags2` (`platform.rs`), and with it comes zbus 6, whose builder
  methods give no `Result` any more (`power.rs`).

When GPUI is upgraded, check whether upstream has them; re-apply what it lacks. When nothing is
left, delete this directory and the patch entry.
