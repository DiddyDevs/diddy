# Packaging for macOS and Windows

How release builds of Diddy are produced, which secrets signing needs, and what
happens when they are missing. Linux packaging is in [packaging.md](packaging.md).

| Output | Built by | Called by |
|---|---|---|
| `Diddy-<version>-macos-universal.dmg` (arm64 + x86_64) | `packaging/macos/build-app.sh`, `.github/workflows/release-macos.yml` | `release.yml`, manual run |
| `Diddy-<version>-windows-x64-setup.exe` | Inno Setup (`packaging/windows/diddy.iss`), `.github/workflows/release-windows.yml` | `release.yml`, manual run |

`release.yml` ([RELEASING.md](RELEASING.md)) decides the version, writes it into
`Cargo.toml` before the build, and attaches the outputs to the GitHub release with a
`SHA256SUMS` file. A manual run builds the commit as it is and keeps the outputs as workflow
artifacts. The scripts here also write a `.sha256` file next to each output; the release
does not ship those.

The version is `[workspace.package]` in the root `Cargo.toml` (see
`packaging/version.sh`). Apple bundle versions and Windows `VersionInfo` need plain
`major.minor.patch` numbers, so for nightlies and previews (`0.2.1-nightly.20261119.42`)
the bundle gets `packaging/version.sh --numeric` (`0.2.1`) and only the file name keeps
the suffix.

## Build locally

### macOS

Needs Xcode command line tools, rustup and librsvg:

```sh
brew install librsvg
packaging/macos/build-app.sh          # writes dist/Diddy-<version>-macos-universal.dmg
```

The script builds both architectures with `--locked`, joins them with `lipo`,
generates `AppIcon.icns` from `assets/icons/diddy-pink-rounded.svg`, signs, builds
the dmg and notarises when credentials are set. Set `DIDDY_DIST_DIR` to change the
output directory. With `DIDDY_BINARY_ARM64` and `DIDDY_BINARY_X86_64` it skips the build
and joins those two binaries instead; the release workflow builds them in two parallel
jobs and passes the release version in `DIDDY_VERSION`.

### Windows

Needs the Rust toolchain with MSVC and Inno Setup 6 (`choco install innosetup`; the GitHub
runner images have it already).
The icon is generated on Linux, the rest on Windows:

1. On Linux (or in WSL), with librsvg installed:
   `packaging/windows/make-icon.sh` writes `packaging/windows/diddy.ico`. Copy it
   to the same path on Windows. It is git-ignored. Without the file, `diddy.exe`
   still builds, with version info but no icon.
2. On Windows: `cargo build --release -p diddy`
3. Compile the installer:
   ```powershell
   & "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" "/DAppVersion=0.1.0" packaging\windows\diddy.iss
   ```
   The installer is written to `dist\`.

Linux and macOS builds never compile `build.rs`'s Windows branch, so they are
unaffected by the icon and `winresource`.

## Secrets

Secrets are referenced by name in the workflows. Nothing is committed. Set them
under *Settings → Secrets and variables → Actions*.

### macOS

| Secret | Purpose |
|---|---|
| `MACOS_CERT_P12_BASE64` | Developer ID Application certificate and private key, exported as `.p12`, base64-encoded |
| `MACOS_CERT_PASSWORD` | Password of that `.p12` |
| `MACOS_SIGNING_IDENTITY` | Identity name, e.g. `Developer ID Application: Name (TEAMID)` |

Notarisation uses one of the two sets below. The App Store Connect key is
preferred because it does not depend on a person's Apple ID.

| Secret | Purpose |
|---|---|
| `APPLE_API_KEY_P8_BASE64`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | App Store Connect API key (`.p8`, base64-encoded), its key ID and issuer ID |
| `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` | Apple ID, team ID and an app-specific password for it |

Hardened runtime signing is applied with `packaging/macos/entitlements.plist`,
which grants network client, microphone and camera only.

### Windows

| Secret | Purpose |
|---|---|
| `WINDOWS_CERT_PFX_BASE64` | Code-signing certificate as `.pfx`, base64-encoded |
| `WINDOWS_CERT_PASSWORD` | Password of that `.pfx` |

`packaging/windows/sign.ps1` signs `diddy.exe` before it is packed and then the
installer, with SHA-256 and an RFC 3161 timestamp (`http://timestamp.digicert.com`
by default; override with the `WINDOWS_TIMESTAMP_URL` environment variable).

## Without secrets

The builds still run and produce usable artifacts. They are not trusted by the OS.

- **macOS:** the app is ad-hoc signed and the dmg is not notarised. The first
  launch is blocked by Gatekeeper. Users must open it via *right-click → Open*, or
  run `xattr -dr com.apple.quarantine /Applications/Diddy.app`.
- **Windows:** the installer and `diddy.exe` are unsigned. SmartScreen shows a
  warning. The installer still works.
- The workflows log "not set" notices and continue instead of failing. A partially
  configured setup fails instead: notarisation credentials without
  `MACOS_SIGNING_IDENTITY` are an error in `build-app.sh`, because notarisation
  needs a Developer ID signature.

## Installer behaviour (Windows)

- Installs per user by default, under `%LocalAppData%\Programs\Diddy`, without
  admin rights. The dialog's *Install for all users* option installs under
  `Program Files` and asks for elevation.
- Start menu shortcut, optional desktop shortcut, uninstaller in *Apps & features*.
- Shortcuts carry the AppUserModelID `app.diddy.Diddy`, which Windows uses to group
  notifications. The app itself must also set it at runtime
  (`SetCurrentProcessExplicitAppUserModelID`) once notifications exist.
- The AppId GUID in `diddy.iss` is permanent. Changing it makes an upgrade install a
  second copy.
- Uninstalling leaves the user data (session and store under the profile) in
  place, so a reinstall keeps the login.

## Why Inno Setup and not WiX

Both are mature. Inno Setup was chosen because the installer is a single script
that is easy to read and review, it runs from a plain Windows runner after one
`choco install`, it supports per-user installs without elevation out of the box,
and it compiles in seconds. WiX produces MSI files, which suit enterprise
deployment through Group Policy or Intune. Diddy has no such requirement yet. If
that changes, `cargo-wix` can be added alongside, reusing `diddy.exe` and the
signing step.

## Known gaps

- Not tested on real machines yet. Signing, notarisation and the installer need
  one run each with real certificates and a clean Mac and Windows machine.
- The macOS icon is the full-bleed rounded tile from the SVG. Apple's icon grid
  expects padding, so a later revision may want a scaled-down version.
- The `.dmg` has no custom background or icon layout.
- The Windows uninstaller binary is not signed (Inno signs it only when
  `SignedUninstaller` and a sign tool are configured).
- Only x86_64 is packaged for Windows. Windows on ARM runs it under emulation.
- Auto-update is a separate roadmap item.
