# Licenses and third-party notices

Diddy is licensed under AGPL-3.0-only (see [LICENSE](../LICENSE)). Its dependencies
must be licenses that can ship alongside an AGPL-3.0-only work. Two tools
enforce this: cargo-deny checks the policy, cargo-about generates the notices.

## Third-party licenses

### What `deny.toml` enforces

`deny.toml` is checked by the `deny` job in `.github/workflows/ci.yml` on every
pull request and push to `main`. It runs `cargo deny --locked check licenses advisories bans sources`.

- **Licenses**: only the licenses in its `allow` list. Permissive licenses (MIT,
  Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, CC0, and similar) are compatible with
  AGPL distribution. MPL-2.0 is file-level copyleft and may be linked. GPL-2.0-only
  appears only as one alternative of an `OR` expression (`self_cell`), and
  `LicenseRef-Element-Commercial` only as the other alternative of matrix-rust-rtc's
  `AGPL-3.0-only OR LicenseRef-Element-Commercial`. We take the AGPL side of that.
  Adding a license means reviewing it and changing the list in `deny.toml` and `about.toml`.
- **Advisories**: any RustSec advisory affecting a shipped target fails the check.
  One is ignored: `RUSTSEC-2026-0543` (`chrono` is unmaintained). It has no known
  vulnerability and no fixed version. `chrono` comes in transitively through
  `matrix-sdk-ui`, `oauth2` (matrix-sdk), `livekit` and `pbjson-types`, and none of
  them can drop it yet. Revisit when they move to `jiff` or `time`.
- **Bans**: wildcard (`*`) dependencies fail. Duplicate versions only warn.
- **Sources**: only crates.io and the git repositories pinned in `deny.toml`
  (matrix-rust-sdk, matrix-rust-rtc, ruma, and Zed's calloop and khronos-egl forks).

### Running the checks locally

```sh
cargo install cargo-deny --locked   # or a prebuilt binary from the cargo-deny releases
cargo deny --locked check
```

The advisory database is fetched from GitHub on the first run.

### Third-party notices

`THIRD_PARTY_NOTICES.md` is generated from `Cargo.lock` by cargo-about, using
`about.toml` (accepted licenses, the same set as `deny.toml`) and the template
`about.hbs`. It is not committed: it would go stale with every `Cargo.lock`
change. Instead the release workflow generates it for each release and attaches
it to the GitHub release next to the installers, and it is listed in
`SHA256SUMS`. The `Publish GitHub release` job in `.github/workflows/release.yml`
installs cargo-about 0.9.3 from its GitHub release (tarball SHA-256 pinned in the
workflow) and runs the command below on the commit being released.

To generate them locally, write them into the repository root, where the file is
git-ignored:

```sh
cargo install cargo-about --locked --version 0.9.3   # or a prebuilt binary from the cargo-about releases
cargo about generate --workspace --all-features --locked --fail about.hbs -o THIRD_PARTY_NOTICES.md
```

`--fail` makes the command exit with an error when a crate's license is not
accepted or cannot be read. Generation scans every crate's license files, so it
takes several minutes.

Coverage: the notices list every registry and git package that the workspace
compiles on any target with all features enabled. Accepted gap: `Cargo.lock` also
has packages that no feature or target enables (optional dependencies of crates
not activated here), and build-script-only tools (`clap`, `cxxbridge-cmd`, and
others) that cargo-about does not report. At the time of writing, 96 entries are
in this gap. None of them is part of the Diddy binaries, so the notices do not
cover them.

### libwebrtc

libwebrtc is not a Cargo dependency, so neither tool sees it. The `livekit`
feature (on by default) downloads a prebuilt static libwebrtc at build time
(`webrtc-sys-build`, release `webrtc-a6e4448` from livekit/rust-sdks) and links it
in. libwebrtc is BSD-3-Clause. The notices file describes it; the archive's own
`LICENSE.md` also covers the third-party code it bundles.
