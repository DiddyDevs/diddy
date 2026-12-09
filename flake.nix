# Nix flake for Diddy.
#
#   nix build            # packages.default: the client plus desktop integration
#   nix run              # run the built client
#   nix develop          # shell with the toolchain and the system libraries
#
# Every git dependency in Cargo.lock needs its output hash in
# cargoLock.outputHashes: one entry per repository, keyed by any one crate from
# it. They cannot be computed without running nix, so they are lib.fakeHash
# below: each `nix build` stops at a hash mismatch that prints the real sha256;
# paste it in and build again until all of them are replaced.
#
# Calls need clang 21 or newer (libwebrtc's hermetic libc++) and the glib
# headers, so both outputs use the LLVM 21 stdenv.
#
# Known to fail, not yet solved:
#   * webrtc-sys downloads a prebuilt libwebrtc from GitHub in its build script,
#     and the nix build sandbox has no network. `nix build` therefore stops
#     there. Fixing it means fetching that archive as its own fixed-output
#     derivation and pointing LK_CUSTOM_WEBRTC at the unpacked directory.
#   * Cargo.toml requires Rust 1.100, which may be newer than the rustc in the
#     nixpkgs release pinned below.
# None of this has been tested with nix.
{
  description = "Diddy, a Matrix client in pure Rust with a GPUI front end";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
      pkgsFor = system: import nixpkgs { inherit system; };
      llvmFor = pkgs: pkgs.llvmPackages_21;

      # System libraries Diddy links against or loads at runtime; the same
      # list as the build packages in README.md, mapped to nixpkgs names.
      # mesa provides libEGL/libGLESv2, which the GPU backend dlopens.
      libraries = pkgs: with pkgs; [
        wayland
        libxkbcommon
        vulkan-loader
        fontconfig
        freetype
        openssl
        alsa-lib
        xorg.libX11
        libxcb
        mesa
      ];
    in
    {
      packages = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          runtimeLibs = libraries pkgs;
        in
        {
          default = (pkgs.rustPlatform.buildRustPackage.override {
            inherit (llvmFor pkgs) stdenv;
          }) (finalAttrs: {
            pname = "diddy";
            # Keep in sync with [workspace.package] in Cargo.toml.
            version = "0.1.0";

            src = self;

            cargoLock = {
              lockFile = ./Cargo.lock;
              # One per git repository in Cargo.lock; see the note above.
              outputHashes = {
                # zed-industries/calloop and khronos-egl ([patch.crates-io])
                "calloop-0.14.3" = nixpkgs.lib.fakeHash;
                "khronos-egl-6.0.0" = nixpkgs.lib.fakeHash;
                # matrix-org/matrix-rust-sdk (all matrix-sdk* crates)
                "matrix-sdk-0.19.1" = nixpkgs.lib.fakeHash;
                # ruma/ruma (all ruma* crates)
                "ruma-0.17.2" = nixpkgs.lib.fakeHash;
                # element-hq/matrix-rust-rtc (all matrix-rtc* crates)
                "matrix-rtc-call-sdk-0.6.1" = nixpkgs.lib.fakeHash;
              };
            };

            # clang 21 comes from the stdenv above.
            nativeBuildInputs = with pkgs; [
              pkg-config
              cmake
              makeWrapper
            ];
            # cmake is only there for crates' build scripts.
            dontUseCmakeConfigure = true;

            # webrtc-sys only needs the glib headers, nothing links against it.
            buildInputs = runtimeLibs ++ [ pkgs.glib ];

            # GPUI and its dependencies load some of these through dlopen
            # (vulkan loader, EGL, xkbcommon-x11), which the linker never
            # records, so they must be findable at runtime.
            postFixup = ''
              wrapProgram $out/bin/diddy \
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
              cargo
              rustc
              clippy
              rustfmt
            ];
            buildInputs = libraries pkgs ++ [ pkgs.glib ];
            nativeBuildInputs = with pkgs; [
              pkg-config
              cmake
            ];
          };
        });
    };
}