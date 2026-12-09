# Nix flake for Diddy.
#
#   nix build            # packages.default: the client plus desktop integration
#   nix run              # run the built client
#   nix develop          # shell with the toolchain and the system libraries
#
# The two git dependencies in [patch.crates-io] (calloop, khronos-egl) need
# their output hashes in cargoLock.outputHashes. They cannot be computed
# without running nix, so they are lib.fakeHash below: the first `nix build`
# fails with a hash mismatch that prints the real sha256; paste those in and
# replace the fakeHash entries.
{
  description = "Diddy, a Matrix client in pure Rust with a GPUI front end";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
      pkgsFor = system: import nixpkgs { inherit system; };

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
          default = pkgs.rustPlatform.buildRustPackage (finalAttrs: {
            pname = "diddy";
            # Keep in sync with [workspace.package] in Cargo.toml.
            version = "0.1.0";

            src = self;

            cargoLock = {
              lockFile = ./Cargo.lock;
              # Git dependencies from [patch.crates-io]; see the note above.
              outputHashes = {
                "calloop-0.14.3" = nixpkgs.lib.fakeHash;
                "khronos-egl-6.0.0" = nixpkgs.lib.fakeHash;
              };
            };

            nativeBuildInputs = with pkgs; [
              pkg-config
              cmake
              clang
            ];

            buildInputs = runtimeLibs;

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
          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              clippy
              rustfmt
            ];
            buildInputs = libraries pkgs;
            nativeBuildInputs = with pkgs; [
              pkg-config
              cmake
              clang
            ];
          };
        });
    };
}