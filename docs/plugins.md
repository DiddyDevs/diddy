# Plugins (work in progress)

Plugins are sandboxed WebAssembly components that extend Diddy with slash commands
and message hooks. The host lives in `crates/diddy-plugins` (no GPUI or Matrix
dependency); the interface is `crates/diddy-plugins/wit/plugin.wit` (`diddy:plugin@1.0.0`).

## Why wasmtime and the component model (not Extism)

* The previous client ran plugins as sandboxed iframes with a `postMessage`
  protocol (storage, resize, open-link). A native client has no browser, so the
  sandbox has to come from the runtime.
* `wasmtime` gives the limits we need directly: fuel (instruction budget), epoch
  interruption (wall clock), and a per-store memory cap. A trap never unwinds into
  the app; the manager drops the instance and restarts or disables the plugin.
* The WIT interface is typed and versioned, and doubles as the author's SDK:
  `wit-bindgen` generates the plugin side for Rust (and other languages).
  Extism would add a second ABI layer on top of an older wasmtime and an untyped
  byte-buffer interface.
* Pure Rust plus Cranelift: builds on Linux, macOS and Windows without extra system libraries.

## Plugin layout

`<data dir>/plugins/<id>/plugin.json` + the `.wasm` named by `entry`;
`<data dir>/plugins/state.json` stores enabled flags and granted permissions.
See `crates/diddy-plugins/src/manifest.rs` for the manifest and `examples/plugins/hello`.

## Status

See the pull request description for what is done and what is missing.
