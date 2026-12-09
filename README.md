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
cargo test --workspace
```

System packages:

- **Linux** (Debian/Ubuntu): `build-essential cmake clang pkg-config libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev libxcb-randr0-dev libxcb-xfixes0-dev libfontconfig-dev libfreetype-dev libssl-dev libasound2-dev libglib2.0-dev`, plus clang 21 or newer for libwebrtc (calls), e.g. from [apt.llvm.org](https://apt.llvm.org), with `CC=clang-21 CXX=clang++-21`
- **macOS**: Xcode
- **Windows**: Visual Studio Build Tools with "Desktop development with C++"

| Environment variable | Effect |
|---|---|
| `DIDDY_LOG` | Log filter, e.g. `debug,matrix_sdk=info` |
| `DIDDY_PROFILE_DIR` | Use this directory instead of the system data directory |

## Documentation

- [Architecture](docs/architecture.md) — crates, data flows, persisted state, module map
- [Development](docs/development.md) — building, testing, code conventions
- [Roadmap](docs/roadmap.md) · [Calls](docs/calls.md) · [Auto-update](docs/auto-update.md) · [Packaging](docs/packaging.md)

## Packaging

Linux packages (.deb, .rpm, AppImage, Flatpak) and the Nix flake are
documented in [docs/packaging.md](docs/packaging.md). Tags matching `v*`
build and publish them automatically via
[.github/workflows/release-linux.yml](.github/workflows/release-linux.yml).

## License

AGPL-3.0-only

Third-party licenses are in `THIRD_PARTY_NOTICES.md`, attached to every [GitHub release](https://github.com/DiddyDevs/diddy/releases). The license policy checks and how to generate the notices locally are in [docs/licenses.md](docs/licenses.md).

Parts of `crates/diddy-ui/src/components/` are adapted from [GPUI Kit](https://github.com/longbridge/gpui-kit) (Apache-2.0); the files say which.
