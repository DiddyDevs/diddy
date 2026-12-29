# Building Diddy

```sh
cargo run --release
```

System packages:

- **Linux**: the packages in [`.github/actions/linux-deps`](../.github/actions/linux-deps/action.yml) (what CI installs), including clang 21 or newer for libwebrtc with `CC=clang-21 CXX=clang++-21`
- **macOS**: Xcode
- **Windows**: Visual Studio Build Tools with "Desktop development with C++"

| Environment variable | Effect |
|---|---|
| `DIDDY_LOG` | Log filter, e.g. `debug,matrix_sdk=info` |
| `DIDDY_PROFILE_DIR` | Use this directory instead of the system data directory |
| `DIDDY_NO_UPDATE_CHECK` | `1` disables the check for new releases |

`diddy --debug-line` (with cargo: `cargo run --release -- --debug-line`) shows the startup time and memory in the bottom-right corner for this run, without changing the settings.

The app for iPhone and iPad builds on macOS with Xcode: `packaging/ios/build-ipa.sh` writes an unsigned `.ipa` to `dist/`.
The browser client builds with Docker, see [In the browser](install.md#in-the-browser).
