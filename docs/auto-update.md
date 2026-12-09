# Auto-update

Diddy checks the latest stable [DiddyDevs/diddy release](https://github.com/DiddyDevs/diddy/releases/latest) about 30 seconds after launch and every six hours after that. Set `DIDDY_NO_UPDATE_CHECK=1` before launching Diddy to disable the check. Network errors and rate limits are logged at debug level. The Workspace banner offers to update when a supported download is available. **Later** hides that version for the rest of the session.

## Release workflow

Stable releases are published by `release.yml` (see [RELEASING.md](RELEASING.md)): a tag `vX.Y.Z` or the stable channel creates the release with the final assets and `SHA256SUMS`, marked as the latest release. Nightlies and previews are never "latest", so the app does not offer them.

| Package | Expected release asset | What the Update button does |
| --- | --- | --- |
| Linux x86_64 AppImage | `Diddy-X.Y.Z-x86_64.AppImage` | Uses the `APPIMAGE` path set by the launcher. Stages the download alongside that file, verifies it, preserves its executable permissions, and atomically replaces it. **Restart now** starts the updated AppImage after Diddy exits. |
| Windows | `Diddy-X.Y.Z-setup.exe` | Downloads to a temporary directory, verifies the file, and starts the Inno Setup installer with `/SILENT`. Diddy quits after the launch succeeds. Windows can still prompt for elevation. |
| macOS | `Diddy-X.Y.Z.dmg` | Opens the verified universal disk image. Quit Diddy and replace the application in Finder. |
| Debian and RPM | `Diddy-X.Y.Z-x86_64.deb`, `Diddy-X.Y.Z-x86_64.rpm` | **Release notes** opens the GitHub release page. Use the package manager to install the update. |
| Flatpak, Nix and other installs | Package-specific | **Release notes** opens the GitHub release page. Use the package manager or download from that page. |

Generate `SHA256SUMS` from the final bytes of each downloadable package, after signing or other changes to the artifacts. Use the `sha256sum` format with one line per file and the exact asset basename. Run this command from the directory containing the final files.

```sh
sha256sum Diddy-1.2.3-x86_64.AppImage Diddy-1.2.3.dmg Diddy-1.2.3-setup.exe > SHA256SUMS
```

Diddy offers a release-page link if the matching package or `SHA256SUMS` is missing. A missing, invalid, or mismatched checksum stops installation. SHA-256 verification checks the package against the manifest served by GitHub over HTTPS. Release signing and notarization are separate distribution requirements.

Windows and macOS leave the verified download in the system temporary directory for the installer or disk-image service. An AppImage update requires a writable containing directory. If the file is in a system-managed location, use **Release notes** to download it manually.
