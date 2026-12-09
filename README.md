<div align="center">

<img src="assets/icons/diddy-pink-rounded.svg" width="112" alt="Diddy icon">

# Diddy

A Matrix client in pure Rust, built with [GPUI](https://www.gpui.rs).

Linux · macOS · Windows

</div>

A rewrite of [the previous Diddy client](https://github.com/Lndr2501/diddy), without Cinny, web views or Electron/Tauri.
The UI is GPUI through [GPUI Kit](https://gpui-kit.com), the protocol is [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk).

## Build

```sh
cargo run --release
cargo test --workspace
```

System packages:

- **Linux** (Debian/Ubuntu): `build-essential cmake clang pkg-config libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libssl-dev`
- **macOS**: Xcode
- **Windows**: Visual Studio Build Tools with "Desktop development with C++"

| Environment variable | Effect |
|---|---|
| `DIDDY_LOG` | Log filter, e.g. `debug,matrix_sdk=info` |
| `DIDDY_PROFILE_DIR` | Use this directory instead of the system data directory |

## License

AGPL-3.0-only
