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

Every release on GitHub has `.deb`, `.rpm`, AppImage and Flatpak (Linux x86_64), a `.dmg` (macOS on Apple silicon; Intel Macs are not supported), a `-setup.exe` (Windows) and an `.ipa` (iPhone and iPad, iOS 16 or newer; a nightly has it only when that app changed); [`release.yml`](.github/workflows/release.yml) explains the channels.
The macOS and Windows installers are not code-signed, so the OS warns on first start.
The `.ipa` is not signed either: [AltStore](https://altstore.io), [SideStore](https://sidestore.io), [Sideloadly](https://sideloadly.io) or [xtool](https://xtool.sh) sign it with your own Apple ID and install it. With a free Apple ID it has to be signed again every 7 days, and there are no push messages: Diddy stays connected in the background instead (Settings → Notifications).

## Nix and NixOS

```sh
nix run github:DiddyDevs/diddy/channel/nightly --accept-flake-config
```

| Flake reference | What you get |
|---|---|
| `github:DiddyDevs/diddy/channel/nightly` | the newest nightly or stable release |
| `github:DiddyDevs/diddy/channel/stable` | the newest stable release (appears with the first one) |
| `github:DiddyDevs/diddy` | main; may compile locally |

The channels move once a release is in the binary cache `diddy.cachix.org` (x86_64 and aarch64), so nothing compiles on your machine. In a system flake:

```nix
# flake.nix: no `inputs.nixpkgs.follows`, only Diddy's own pin is in the cache
inputs.diddy.url = "github:DiddyDevs/diddy/channel/nightly";

# configuration.nix
environment.systemPackages = [ inputs.diddy.packages.${pkgs.stdenv.hostPlatform.system}.default ];
nix.settings.extra-substituters = [ "https://diddy.cachix.org" ];
nix.settings.extra-trusted-public-keys = [ "diddy.cachix.org-1:73iFGm9IC5DPpy7NDTOnfL81noA5mkkOmQeJ0qzqMCc=" ];
```

`nix.settings` takes effect after a switch, so pass `--option extra-substituters https://diddy.cachix.org --option extra-trusted-public-keys diddy.cachix.org-1:73iFGm9IC5DPpy7NDTOnfL81noA5mkkOmQeJ0qzqMCc=` to the first `sudo nixos-rebuild switch`.

Diddy does not check for updates when it comes from Nix (`DIDDY_NO_UPDATE_CHECK=0` turns that back on). Update with the flake input:

```sh
nix flake update diddy
sudo nixos-rebuild switch --flake .
```

Or let NixOS do it, for a system flake in a local git repository:

```nix
system.autoUpgrade = {
  enable = true;
  flake = "/etc/nixos#my-host";
  flags = [ "--update-input" "diddy" "--commit-lock-file" ];
  dates = "hourly";
};
```

## License

AGPL-3.0-only

Every installer and [release](https://github.com/DiddyDevs/diddy/releases) comes with the licenses of the third-party software in Diddy (`cargo xtask notices` writes them; [`deny.toml`](deny.toml) is the dependency policy).

Parts of `crates/diddy-ui/src/components/` are adapted from [GPUI Kit](https://github.com/longbridge/gpui-kit) (Apache-2.0); the files say which.
