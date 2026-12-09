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

The manifest packs an already built release binary instead of compiling one
inside flatpak-builder. The release pipeline builds that binary once on Ubuntu
22.04 for the .deb, .rpm and AppImage, so its glibc is old enough for any
runtime, and the freedesktop runtime has every library it links (GLib/GIO,
ALSA, xcb, xkbcommon). Requires `flatpak` and `flatpak-builder` plus the
runtime and SDK:

```sh
flatpak install flathub org.freedesktop.Platform//26.08 org.freedesktop.Sdk//26.08
```

Build and run:

```sh
cargo build --release --locked -p diddy
flatpak-builder --user --install --force-clean build-dir packaging/flatpak/app.diddy.Diddy.yml
flatpak run app.diddy.Diddy
```

In CI the `Flatpak` job of `release-linux.yml` does the same with the binary of
the `.deb, .rpm and AppImage` job, in the
`ghcr.io/flathub-infra/flatpak-github-actions:freedesktop-26.08` container
(which has the runtime and SDK installed).

### Flathub

Flathub only accepts builds from source, which this manifest is not. A Flathub
manifest needs, on top of the files installed here:

- the crates vendored for offline builds, generated from `Cargo.lock` with
  `flatpak-cargo-generator.py` from
  [flatpak-builder-tools](https://github.com/flatpak/flatpak-builder-tools),
  regenerated whenever `Cargo.lock` changes;
- libwebrtc as a source (URL and sha256 of the
  [LiveKit release](https://github.com/livekit/rust-sdks/releases) that
  `webrtc-sys` downloads), with `LK_CUSTOM_WEBRTC` pointing at it: its build
  script downloads it otherwise, and flatpak-builder has no network;
- clang 21 or newer (`org.freedesktop.Sdk.Extension.llvm21` or later) with
  `CC`/`CXX` pointing at it, and the `rust-stable` SDK extension.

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