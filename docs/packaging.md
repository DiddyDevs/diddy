# Packaging

How to build the Linux packages and the Nix flake locally. The system packages
needed to *build* Diddy are listed in the [README](../README.md#build); on top
of those you need the tools named per format below.

Releases are built by `.github/workflows/release-linux.yml`, which
`release.yml` calls and which attaches the results to the GitHub release; see
[RELEASING.md](RELEASING.md). Run by hand, the workflow keeps the packages as
artifacts of that run.

## .deb

Requires [`cargo-deb`](https://crates.io/crates/cargo-deb) and `dpkg-deb`
(ships with dpkg):

```sh
cargo install cargo-deb --locked
cargo build --release
cargo deb -p diddy
```

The package lands in `target/debian/diddy_<version>_amd64.deb`. The metadata
(`[package.metadata.deb]` in `crates/diddy/Cargo.toml`) declares the runtime
dependencies beyond what `dpkg-shlibdeps` finds automatically, and installs the
binary, desktop file, AppStream metadata and icon.

## .rpm

Requires [`cargo-generate-rpm`](https://crates.io/crates/cargo-generate-rpm)
(no `rpmbuild` needed — it writes the RPM directly):

```sh
cargo install cargo-generate-rpm --locked
cargo build --release
cargo generate-rpm -p crates/diddy
```

Note the `-p` argument: cargo-generate-rpm takes the package *directory*, not
the crate name, so it is `crates/diddy` here. The package lands in
`target/generate-rpm/`.

## AppImage

Requires `rsvg-convert` (from `librsvg2-bin`) to rasterise the icon; the
script downloads pinned, checksum-verified `linuxdeploy` and `appimagetool`
into `target/appimage-tools`:

```sh
cargo build --release
packaging/linux/build-appimage.sh target/release/diddy
```

The result is `target/appimage/Diddy-<version>-x86_64.AppImage`. To update the
pinned tools, bump the version *and* the sha256 in
`packaging/linux/build-appimage.sh` together (neither upstream publishes
checksums, so the sums there were computed from the downloaded files).

## Flatpak

**The Flatpak does not currently build.** Calls added two requirements that the
manifest does not meet yet:

- **libwebrtc cannot be downloaded.** The build script of `webrtc-sys` fetches a
  prebuilt libwebrtc from the
  [LiveKit releases](https://github.com/livekit/rust-sdks/releases) on GitHub.
  flatpak-builder runs build commands without network access, and
  `cargo-sources.json` only covers crates and git dependencies. The likely fix
  is to add the archive as a source in the manifest (URL and sha256) and point
  the `LK_CUSTOM_WEBRTC` environment variable at the unpacked directory.
- **clang 21 or newer is required** to compile against libwebrtc's libc++, with
  `CC` and `CXX` pointing at it. The 24.08 SDK used by the manifest does not
  provide it; `org.freedesktop.Sdk.Extension.llvm21` exists for the 25.08
  runtime.

The release pipeline builds the Flatpak as part of its Linux job and publishes
nothing unless that job passes.

Building requires `flatpak` and `flatpak-builder`, plus the runtime and SDK:

```sh
flatpak install flathub org.freedesktop.Platform//24.08 org.freedesktop.Sdk//24.08
flatpak install flathub org.freedesktop.Sdk.Extension.rust-stable//24.08
```

Build and run:

```sh
flatpak-builder --user --install --force-clean build-dir packaging/flatpak/app.diddy.Diddy.yml
flatpak run app.diddy.Diddy
```

`packaging/flatpak/cargo-sources.json` holds every crate and git dependency,
plus the cargo config that points cargo at the vendored directory, so cargo
itself needs no network. It is generated from `Cargo.lock` with the cargo
generator from
[flatpak-builder-tools](https://github.com/flatpak/flatpak-builder-tools)
(needs python3 with `tomlkit` and `aiohttp`); regenerate it whenever
`Cargo.lock` changes:

```sh
python3 flatpak-cargo-generator.py Cargo.lock -o packaging/flatpak/cargo-sources.json
```

(`flatpak-cargo-generator.py` lives in the `cargo/` folder of that repository.)

## Nix

The flake at the repository root builds the client with desktop integration
and provides a development shell:

```sh
nix build          # packages.default
nix run            # run it
nix develop        # shell with the toolchain and system libraries
```

Every git dependency needs an output hash in `cargoLock.outputHashes` in
`flake.nix`, one per repository. They are `lib.fakeHash` placeholders: each
`nix build` stops at a hash mismatch that prints the real sha256; paste it in
and build again until none are left. Add an entry when a new git repository
shows up in `Cargo.lock`.

Both outputs use the LLVM 21 stdenv (libwebrtc needs clang 21 or newer) and
include the glib headers. The flake has not been tested with nix, and two
problems are expected:

- `nix build` cannot finish: `webrtc-sys` downloads libwebrtc in its build
  script and the nix sandbox has no network (same cause as for the Flatpak). It
  needs the archive as a fixed-output derivation passed in through
  `LK_CUSTOM_WEBRTC`.
- `Cargo.toml` requires Rust 1.100, which may be newer than the rustc in the
  pinned nixpkgs release.