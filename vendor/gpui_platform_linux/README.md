# gpui_platform_linux (patched)

`gpui_platform_linux` 0.3.0 from crates.io (GPUI's platform for Wayland and X11), patched in through
`[patch.crates-io]` in the workspace `Cargo.toml`.

The changes, each marked "Diddy patch":

- `src/linux/file_list.rs`, `src/linux/platform.rs` (`files_item`) and the two `clipboard.rs`: files
  copied in a file manager are read from the clipboard as files (`ClipboardEntry::ExternalPaths`), as
  on macOS and Windows, with their paths as text beside them. Upstream only reads text and pictures,
  so pasting a file gave its path. The test is in `crates/diddy/tests/file_list.rs`.

When GPUI is upgraded, check whether upstream has them; re-apply what it lacks. When nothing is
left, delete this directory and the patch entry.
