# Releasing

CI and releases run on GitHub Actions. The release train is modelled on
[libe](https://github.com/antonsxh/libe) (itself modelled on
[t3code](https://github.com/pingdotgg/t3code)): nightlies are the release candidates, stable
promotes a nightly that people already ran, previews test the pipeline itself.

## Workflows

| File | Trigger | What |
|---|---|---|
| `.github/workflows/ci.yml` | pull requests, pushes to `main` (not for documentation-only changes) | calls `checks.yml`; `actionlint` on the workflows |
| `.github/workflows/checks.yml` | called by `ci.yml` and `release.yml` | `cargo fmt --check`; clippy, tests and a build of the app on Linux, macOS and Windows |
| `.github/workflows/release.yml` | green CI on `main`, schedule, manual dispatch, `v*` tag | plan → checks (only if CI has no passed run) + the three platform builds → GitHub release → (stable) version bump on `main` |
| `.github/workflows/release-linux.yml` | called by `release.yml`, or run by hand | release binary → `.deb`, `.rpm`, AppImage; the Flatpak packs the same binary |
| `.github/workflows/release-macos.yml` | same | arm64 and x86_64 binaries in parallel → universal `.dmg`, signed and notarised when the secrets are set |
| `.github/workflows/release-windows.yml` | same | Inno Setup installer, signed when the secrets are set |
| `.github/actions/linux-deps` | used by `checks.yml` and `release-linux.yml` | the Ubuntu build packages and clang 21 (apt.llvm.org) in one apt run |
| `crates/xtask` | used by the workflows | `cargo xtask plan` (channel, commit, version, tag) and `cargo xtask set-version`, with unit tests |

The platform workflows only build: run by hand (`gh workflow run release-linux.yml`) they keep
their packages as workflow artifacts of that run and publish nothing. `release.yml` calls them
with the version of the release and attaches everything to one GitHub release together with a
`SHA256SUMS` file.

Nothing is published unless **every** job passed: the checks and the three platform builds.
The publish job also refuses a release that lacks one of the six installers.

**Checks are not repeated for a commit that already passed them** (`plan` outputs `verified`,
logic in `checks_decision`, `crates/xtask/src/gate.rs`):

| Release | Checks |
|---|---|
| nightly (automatic) | reuses a passed `ci.yml` run of the commit (a push to `main`, or the run `release.yml` dispatches for a version bump; pull request runs check a merge commit and do not count). CI still running: no release, CI's completion starts the next check. CI failed: no nightly. No CI run: runs the checks. |
| nightly (dispatch) | reuses a passed CI run; CI failed: the run fails (fix `main`, or re-run CI after a flake); running or none: runs the checks itself. |
| stable (dispatch) | skipped: the promoted nightly only shipped after every check passed for that commit. |
| stable (tag) | reuses a passed CI run of the tagged commit, otherwise runs the checks. |
| preview | always runs the checks. |

## Channels

| Channel | How it starts | Version | GitHub release |
|---|---|---|---|
| nightly | automatic (see below) when `main` moved since the last nightly by more than documentation **and** that one is at least 6 h old; or dispatch `channel=nightly` on `main` | `0.2.1-nightly.20261119.42` | prerelease, never "latest" |
| preview | dispatch `channel=preview` on **any branch** | `0.2.1-preview.20261119.43` | **draft** (no git tag), warning text |
| stable | dispatch `channel=stable` on `main`, or push a tag `vX.Y.Z` | `0.2.1` | release, marked "latest" |

- **Versions.** `[workspace.package] version` in `Cargo.toml` (and the workspace crates in
  `Cargo.lock`, kept equal by `cargo xtask set-version`) holds the **last stable** version.
  Nightlies and previews preview the next patch: `<patch + 1>-<channel>.<UTC date>.<run number>`.
  Each platform build writes its version into those files before it compiles, so it ends up in
  the binary and the installers; nothing is committed for it. macOS bundle versions and Windows
  `VersionInfo` accept only plain numbers: there `packaging/version.sh --numeric` drops the
  suffix, and the suffix stays in the file name.
- **Stable by dispatch** builds the commit of the **latest published nightly**, not `main` HEAD,
  and defaults to the version that nightly previewed (`0.2.1-nightly.*` becomes `0.2.1`). Pass
  `version` (e.g. `0.3.0`) for a minor or major bump. Afterwards the `finalize` job commits the
  version files to `main` (`chore(release): v0.2.1`, as `github-actions[bot]`), so the next
  nightlies become `0.2.2-nightly.*`, and dispatches `ci.yml` on `main` (pushes with
  `GITHUB_TOKEN` start no workflows) to check the bump.
- **Stable by tag** builds exactly the tagged commit (`git tag v0.2.1 <sha> && git push origin v0.2.1`).
  A suffix (`v0.3.0-rc.1`) makes it a GitHub prerelease.
- A stable version must be newer than the newest stable release and must not exist yet.
- Release notes are GitHub's generated notes since the previous tag **of the same channel**
  (stable since the previous stable, nightly since the previous nightly), below a short block
  about the installers.
- Concurrency: nightlies and previews queue in one group, stable in another; running releases
  are never cancelled.

### When the nightly check runs

The gate (`nightly_gate`) runs on two automatic events (`is_automatic_nightly`), both on the
latest commit of `main`:

- **CI passed on `main`** (`workflow_run` of `ci.yml`, push runs only, conclusion `success`).
  The main trigger: a merge after a quiet stretch ships as soon as CI is green.
- **Schedule** `38 * * * *` (hourly): the catch-up for a merge that landed while the last
  nightly was younger than 6 h. GitHub delivers scheduled runs **best effort**: they start
  minutes to hours late, some are dropped, and new schedules may get no runs at all for a while.
  Check with `gh run list -w release.yml -e schedule`.

A nightly is due when the last one is at least 6 h old and `main` has commits since it that
touch more than documentation (`is_documentation`: `*.md`, `docs/`, `LICENSE`, the same list
`ci.yml` skips). Each check is cheap (one short job, xtask comes from a small cache) when
nothing is due. Runs queue in the `prerelease` concurrency group, and the gate is evaluated
when a run starts, so overlapping checks never publish twice.

## Everyday use

```sh
# Test the whole pipeline on a branch without shipping anything (draft release)
gh workflow run release.yml --ref my-branch -f channel=preview

# Nightly now, skipping the 6 h gate (main only)
gh workflow run release.yml -f channel=nightly

# Promote the latest nightly to stable (main only); optionally choose the version
gh workflow run release.yml -f channel=stable
gh workflow run release.yml -f channel=stable -f version=0.3.0

gh run watch                                   # follow the run
```

Pause the automatic nightly checks (CI-triggered and schedule) with the repository variable
`PAUSE_NIGHTLY=true` (Settings → Secrets and variables → Actions → Variables). Manual runs
still work. Delete preview drafts on the releases page when you no longer need them.

To try the version tooling locally: `cargo xtask set-version 0.2.0` (and `git checkout Cargo.toml Cargo.lock`
afterwards). The checks of the workflows themselves: `actionlint` (config in `.github/actionlint.yaml`),
which CI runs on every pull request.

## Build times and caches

A repository gets 10 GB of Actions cache, and GitHub evicts the least recently used entries
beyond that. One Rust cache per CI platform (Linux ≈ 1.3 GB, macOS ≈ 1.5 GB, Windows ≈ 2.5 GB)
already takes half of it, so:

- CI caches are saved from `main` only; pull requests restore them.
- Release builds keep **no** Rust cache. A release build cache is as large as a CI one (the
  macOS one held two targets, 2.2 GB, and a new one was saved for every lockfile change), and
  three of them had pushed the CI caches out. Release builds compile from scratch instead:
  about 15 min for the Linux binary, 27 to 31 min per macOS architecture and 31 min on Windows,
  so a whole release takes about 33 min. A warm cache would save 10 to 15 min per platform,
  which matters less for a nightly than fast pull request checks.
- `[profile.release]` keeps `codegen-units = 1`. 16 units (measured 2026-12-10) made the cold
  builds about 7 min faster but not the final ThinLTO step, and the `.dmg` grew from 87 to
  104 MB.
- Small, stable caches only: the xtask build for `plan` and `finalize` (`shared-key: xtask`) and
  the pinned `cargo-deb`/`cargo-generate-rpm` binaries of the Linux release build.
- macOS builds arm64 and x86_64 in two parallel jobs and joins them in a third
  (`packaging/macos/build-app.sh` with `DIDDY_BINARY_ARM64`/`DIDDY_BINARY_X86_64`).
- The Flatpak packs the Linux release binary instead of compiling it a second time. It runs
  `flatpak-builder` in the `freedesktop-26.08` container without `--install-deps-from`: the
  container has the runtime and SDK, and updating them there fails.

`gh cache list` shows what is stored; `gh api repos/DiddyDevs/diddy/actions/cache/usage` the total.

CI skips pull requests and pushes that only change documentation (`paths-ignore` in `ci.yml`).
No branch rule requires the CI checks; a rule that does would leave such pull requests waiting
for checks that never start.

## Installers

How each one is built locally is in [packaging.md](packaging.md) (Linux) and
[packaging-macos-windows.md](packaging-macos-windows.md). A release carries:

| Platform | Files |
|---|---|
| Linux x86_64 | `diddy_<version>-1_amd64.deb`, `diddy-<version>-1.x86_64.rpm`, `Diddy-<version>-x86_64.AppImage`, `Diddy-<version>-x86_64.flatpak` |
| macOS (arm64 + x86_64) | `Diddy-<version>-macos-universal.dmg` |
| Windows x86_64 | `Diddy-<version>-windows-x64-setup.exe` |
| all | `SHA256SUMS` |

Nightlies and previews: the package version inside the `.deb` and `.rpm` is
`0.2.1~nightly.…` (sorts before `0.2.1`), and GitHub stores the `~` in asset names as `.`, so
the files are called `diddy_0.2.1.nightly.…`. The publish job renames them before writing
`SHA256SUMS`, so the checksum file matches the downloads.

The updater built into the app (docs/auto-update.md) recognises the AppImage, the `.dmg` and the
`-setup.exe` by their suffixes and verifies them against `SHA256SUMS`, so keep those names.
It follows GitHub's "latest" release: stable releases only, never a nightly.

Signing and notarisation are described in packaging-macos-windows.md. The release builds pick
the secrets up through `secrets: inherit`; without them the installers are unsigned (macOS
ad-hoc, see the release notes).

## Not built yet

- Linux arm64 packages, Windows arm64. The AppImage script only knows x86_64.
- Update tracks. The in-app updater follows the latest stable release only. Nightlies could get
  their own feed (a long-lived `update-feed` release holding a `nightly.json`) once the app has a
  setting for the track.
- Nix: the flake exists, but no binary cache and no release channel branch.
- Flathub: the Flatpak in the release packs the prebuilt binary; Flathub needs a build from
  source (see [packaging.md](packaging.md#flathub)).

## Secrets and permissions

The signing secrets (`MACOS_*`, `APPLE_*`, `WINDOWS_CERT_*`) are listed in
packaging-macos-windows.md and are optional. Everything else uses the workflow's `GITHUB_TOKEN`
(`contents: write` for the release and the version bump). If `main` gets branch protection that
blocks direct pushes, the `finalize` job needs an exception for `github-actions[bot]`.

Branch protection rules that name the checks of CI ("fmt", "ubuntu-latest", …) need the new
names: `ci.yml` now calls `checks.yml`, so they read "Checks / fmt", "Checks / ubuntu-latest", ….
