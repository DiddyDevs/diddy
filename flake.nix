# Nix flake for Diddy.
#
#   nix build            # packages.default: the client plus desktop integration
#   nix run              # run the built client
#   nix develop          # shell with the toolchain and the system libraries
#
# Every git dependency in Cargo.lock needs its output hash in
# cargoLock.outputHashes: one entry per repository, keyed by any one crate from
# it. When Cargo.lock moves a git revision, or adds a repository, `nix build`
# stops at a hash mismatch that prints the real sha256. Paste it in.
# The Nix workflow checks changes to git and WebRTC packages in Cargo.lock
# before merge.
#
# Calls need clang 21 or newer (libwebrtc's hermetic libc++) and the glib
# headers, so both outputs use the LLVM 21 stdenv.
#
# libwebrtc: webrtc-sys downloads a prebuilt archive in its build script, which
# the nix sandbox forbids. The archive is fetched here as its own fixed-output
# derivation and LK_CUSTOM_WEBRTC points at it. When webrtc-sys moves to another
# libwebrtc release, update `webrtcTag` and the two hashes (build once with
# lib.fakeHash and copy the hash from the error).
#
# Rust: Cargo.toml requires a newer rustc than nixpkgs ships, so the toolchain
# comes from oxalica/rust-overlay: the latest stable it knows (flake.lock), not
# necessarily the exact version rust-toolchain.toml pins for CI.
#
# nixpkgs: the graphics driver of the user's system (/run/opengl-driver) is
# loaded into this process, so the glibc here must be at least as new as the
# system's, or Diddy stops at "No GPU adapters found". Follow nixos-unstable
# and refresh flake.lock when it moves to a new glibc.
#
# Channels: release.yml moves `channel/nightly` and `channel/stable` once a
# release is in the binary cache (.github/scripts/nix_channel.py).
#
# Only Linux is covered; macOS would need the Apple SDK, a different libwebrtc
# archive and the app bundle step, none of which is done here.
{
  description = "Diddy, a Matrix client in pure Rust with a GPUI front end";

  # Release pushes nightly and stable builds to Cachix. Follow a `channel/*`
  # branch for cache hits. Nix asks once, or accepts with --accept-flake-config.
  nixConfig = {
    extra-substituters = [ "https://diddy.cachix.org" ];
    extra-trusted-public-keys = [ "diddy.cachix.org-1:73iFGm9IC5DPpy7NDTOnfL81noA5mkkOmQeJ0qzqMCc=" ];
  };

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.rust-overlay = {
    url = "github:oxalica/rust-overlay";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { self, nixpkgs, rust-overlay }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
      pkgsFor = system: import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };
      rustFor = pkgs: pkgs.rust-bin.stable.latest.default;

      # The libwebrtc archive webrtc-sys-build would download (see
      # WEBRTC_TAG and download_url() in webrtc-sys-build).
      webrtcTag = "webrtc-a6e4448";
      webrtcArchives = {
        x86_64-linux = {
          triple = "linux-x64-release";
          hash = "sha256-8TK1dE3Fs9Ckpc9eBrgzGgpx/JVec5AcrLnwygJwMfo=";
        };
        aarch64-linux = {
          triple = "linux-arm64-release";
          hash = "sha256-pk0vFOEl5RzreoVVJ0Ad8NP84hdyxn4q75Wv/wyuvfM=";
        };
      };
      webrtcFor = pkgs: system:
        let a = webrtcArchives.${system}; in
        pkgs.runCommand "libwebrtc-${webrtcTag}" { nativeBuildInputs = [ pkgs.unzip ]; } ''
          unzip -q ${pkgs.fetchurl {
            url = "https://github.com/livekit/rust-sdks/releases/download/${webrtcTag}/webrtc-${a.triple}.zip";
            inherit (a) hash;
          }}
          mv ${a.triple} $out
        '';
      llvmFor = pkgs: pkgs.llvmPackages_21;

      # System libraries Diddy links against or loads at runtime; the same
      # list as the build packages in README.md, mapped to nixpkgs names.
      # mesa provides libEGL/libGLESv2, which the GPU backend dlopens.
      # libwebrtc dlopens libpipewire-0.3 for screen sharing on Wayland.
      libraries = pkgs: with pkgs; [
        wayland
        libxkbcommon
        vulkan-loader
        fontconfig
        freetype
        openssl
        alsa-lib
        libx11
        libxcb
        mesa
        pipewire
      ];
    in
    {
      packages = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          runtimeLibs = libraries pkgs;
        in
        {
          default = ((pkgs.makeRustPlatform {
            cargo = rustFor pkgs;
            rustc = rustFor pkgs;
          }).buildRustPackage.override {
            inherit (llvmFor pkgs) stdenv;
          }) (finalAttrs: {
            pname = "diddy";
            # The channel commits carry the version of their release here.
            version = (pkgs.lib.importTOML ./Cargo.toml).workspace.package.version;

            # Keep CI, documentation and unrelated packaging out of the
            # store path so edits to them can reuse the cached binary.
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./.cargo
                ./Cargo.toml
                ./Cargo.lock
                ./crates
                ./vendor
                ./assets
                ./packaging/linux/app.diddy.Diddy.desktop
                ./packaging/linux/app.diddy.Diddy.metainfo.xml
              ];
            };

            cargoLock = {
              lockFile = ./Cargo.lock;
              # One per git repository in Cargo.lock; see the note above.
              outputHashes = {
                # zed-industries/calloop and khronos-egl ([patch.crates-io])
                "calloop-0.14.3" = "sha256-5lWGGm6Wehf3RNFnhll0hMlUCXeVFHeoyHN4pbMS9zQ=";
                "khronos-egl-6.0.0" = "sha256-VeDtEMFI7C9b5INaIIVI3AO9akPxXiE11TiM3Gw/knU=";
                # matrix-org/matrix-rust-sdk (all matrix-sdk* crates)
                "matrix-sdk-base-0.20.0" = "sha256-s7E5U8Kke/DoHad14OtIz70eRiN4s+ggED6aTX+vXCw=";
                # element-hq/matrix-rust-rtc (all matrix-rtc* crates)
                "matrix-rtc-call-sdk-0.6.1" = "sha256-tAL64tu9G6YmbpS/OA700DPM6FXqgX79j4XD54edadQ=";
              };
            };

            env = {
              LK_CUSTOM_WEBRTC = webrtcFor pkgs system;
              # nixpkgs puts the default gcc in HOST_CC/HOST_CXX, which the
              # cc crate prefers over CC/CXX when host and target are equal.
              # Name the clang 21 wrapper per target, which wins over both.
              CC_x86_64_unknown_linux_gnu = "${(llvmFor pkgs).stdenv.cc}/bin/clang";
              CXX_x86_64_unknown_linux_gnu = "${(llvmFor pkgs).stdenv.cc}/bin/clang++";
              CC_aarch64_unknown_linux_gnu = "${(llvmFor pkgs).stdenv.cc}/bin/clang";
              CXX_aarch64_unknown_linux_gnu = "${(llvmFor pkgs).stdenv.cc}/bin/clang++";
            };

            # clang 21 comes from the stdenv above.
            nativeBuildInputs = with pkgs; [
              pkg-config
              cmake
              makeWrapper
            ];
            # cmake is only there for crates' build scripts.
            dontUseCmakeConfigure = true;
            # Build the C libraries the crates vendor, like the release builds;
            # nixpkgs' cargo hook would demand system ones (aws-lc, SQLite).
            dontCargoUseSystemLibs = true;

            # webrtc-sys only needs the glib headers, nothing links against it.
            buildInputs = runtimeLibs ++ [ pkgs.glib ];

            # GPUI and its dependencies load some of these through dlopen
            # (vulkan loader, EGL, xkbcommon-x11), which the linker never
            # records, so they must be findable at runtime.
            postFixup = ''
              wrapProgram $out/bin/diddy \
                --set-default DIDDY_NO_UPDATE_CHECK 1 \
                --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs}
            '';

            # Desktop entry, AppStream metadata and icon.
            postInstall = ''
              install -Dm644 packaging/linux/app.diddy.Diddy.desktop \
                $out/share/applications/app.diddy.Diddy.desktop
              install -Dm644 packaging/linux/app.diddy.Diddy.metainfo.xml \
                $out/share/metainfo/app.diddy.Diddy.metainfo.xml
              install -Dm644 assets/icons/diddy-pink-rounded.svg \
                $out/share/icons/hicolor/scalable/apps/app.diddy.Diddy.svg
            '';

            meta = with pkgs.lib; {
              description = "Matrix client built with GPUI";
              homepage = "https://github.com/DiddyDevs/diddy";
              license = licenses.agpl3Only;
              mainProgram = "diddy";
              platforms = systems;
            };
          });
        });

      devShells = forAllSystems (system:
        let
          pkgs = pkgsFor system;
        in
        {
          default = pkgs.mkShell.override { inherit (llvmFor pkgs) stdenv; } {
            packages = with pkgs; [
              (rustFor pkgs)
            ];
            LK_CUSTOM_WEBRTC = webrtcFor pkgs system;
            buildInputs = libraries pkgs ++ [ pkgs.glib ];
            nativeBuildInputs = with pkgs; [
              pkg-config
              cmake
            ];
          };
        });
    };
}