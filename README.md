<div align="center">

<img src="assets/icons/diddy-pink-rounded.svg" width="112" alt="Diddy icon">

# Diddy

A Matrix client in pure Rust, built with [GPUI](https://www.gpui.rs).

Linux · macOS · Windows

</div>

A rewrite of [the previous Diddy client](https://github.com/Lndr2501/diddy), without Cinny, web views or Electron/Tauri.
The UI is plain [GPUI](https://github.com/zed-industries/gpui) with our own components, the protocol is [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk).

## Build

```sh
cargo run --release
```

System packages:

- **Linux**: the packages in [`.github/actions/linux-deps`](.github/actions/linux-deps/action.yml) (what CI installs), including clang 21 or newer for libwebrtc with `CC=clang-21 CXX=clang++-21`
- **macOS**: Xcode
- **Windows**: Visual Studio Build Tools with "Desktop development with C++"

| Environment variable | Effect |
|---|---|
| `DIDDY_LOG` | Log filter, e.g. `debug,matrix_sdk=info` |
| `DIDDY_PROFILE_DIR` | Use this directory instead of the system data directory |
| `DIDDY_NO_UPDATE_CHECK` | `1` disables the check for new releases |

`diddy --debug-line` (with cargo: `cargo run --release -- --debug-line`) shows the startup time and memory in the bottom-right corner for this run, without changing the settings.

## Installers

Every release on GitHub has `.deb`, `.rpm`, AppImage and Flatpak (Linux x86_64), a `.dmg` (macOS on Apple silicon; Intel Macs are not supported) and a `-setup.exe` (Windows); [`release.yml`](.github/workflows/release.yml) explains the channels.
The macOS and Windows installers are not code-signed, so the OS warns on first start.

Nix (Linux): `nix run github:DiddyDevs/diddy/release` runs the latest stable release (the `release` branch follows it), `github:DiddyDevs/diddy` runs main. The flake offers the binary cache `diddy.cachix.org` for stable and nightly releases (`--accept-flake-config` accepts it without asking). Unreleased commits on main may compile locally.

## License

AGPL-3.0-only

Every installer and [release](https://github.com/DiddyDevs/diddy/releases) comes with the licenses of the third-party software in Diddy (`cargo xtask notices` writes them; [`deny.toml`](deny.toml) is the dependency policy).

Parts of `crates/diddy-ui/src/components/` are adapted from [GPUI Kit](https://github.com/longbridge/gpui-kit) (Apache-2.0); the files say which.
