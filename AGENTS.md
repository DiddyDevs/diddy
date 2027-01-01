# Diddy

Matrix client in Rust with a GPUI front end, for Linux, macOS, Windows, iPhone and iPad, and the browser.
All of them run the same `diddy-ui` and `diddy-core`. The entry points only start it: `crates/diddy` (desktop), `crates/diddy-ios` (packaged by packaging/ios) and `crates/diddy-browser` (WebAssembly, served by `crates/diddy-browser-server`). `crates/diddy-web` is not the browser client but the website, https://diddy.zip.
`crates/diddy-cli` has the commands for the terminal, agents (MCP) and HTTP (docs/command-line.md): `diddy` runs them too, and the program of this crate is built without GPUI and the media stack, for servers (released as `diddy` too). A new feature that makes sense there gets a command in `src/command.rs`; all three front ends follow from it. What takes the app itself is done in `crates/diddy-ui/src/automation.rs`.
The previous client, https://github.com/Lndr2501/diddy (Tauri/Electron + Cinny), is the reference for features and behaviour, not for code.

No code signing or notarisation for macOS and Windows for the foreseeable future; do not add it back. The `.ipa` is unsigned as well: whoever installs it signs it with their own Apple ID.

Run the commands of .github/workflows/checks.yml before pushing, always with `--profile ci` (unoptimised dependencies: minutes instead of half an hour); the dev profile is for running the app.
The workspace commands compile neither the iOS nor the browser code. After a change to what they share, also run the clippy commands of .github/workflows/browser.yml (the second one is for `diddy-cli` without calls); the one for iOS in checks.yml needs a Mac, so leave it to CI if you have none.
`cargo xtask plant-bugs` before pushing is only needed after a change to a `spec.rs`, a `bugs.toml` or a file one of them names. CI runs it for such pull requests and on main.
CI checks a pull request on macOS and Windows only when a file has code for them (`cargo xtask ci-scope` says which), the rest on them after the merge: if main turns red there, fix it first, as no nightly ships until then.
Select crates with `--workspace`, also to try one thing (`cargo test --workspace --locked --profile ci -- <filter>`). `-p diddy-ui` or `-p diddy-core` gives the dependencies other features, and Cargo builds and keeps about 150 of them once more for each such selection: minutes, and about 2 GB. Crates without the Matrix SDK and GPUI, such as `-p xtask` or `-p diddy-games`, are cheap on their own.
Where several checkouts share a machine, share one target directory (`CARGO_TARGET_DIR`) and build one at a time (`flock /tmp/diddy-build.lock cargo …`), with no more jobs than the machine has GB of memory (`CARGO_BUILD_JOBS`).
Every feature ships on Linux, macOS, Windows, and iPhone and iPad. If one platform is missing, say which and why in the commit.
The browser client runs in one thread and only with what a browser offers (crates/diddy-browser/README.md lists its limits). A feature may be missing there, but it must keep compiling; say in the commit what does not work.
Put rules (wording, ordering, filtering, clamping) in pure functions with unit tests next to them and keep the GPUI and SDK glue thin: there is no test homeserver.
State that messages, timers, other devices or clicks can change in any order gets a spec as well (`spec.rs` next to it): its rules as formulas, checked in every order (crates/diddy-spec says how), and planted bugs in `bugs.toml` that `cargo xtask plant-bugs` must find. A rule the code breaks today is marked `known_gap` with its issue; the fix deletes the mark.
English for code, comments, commit messages and UI strings.

Work is tracked in GitHub issues and pull requests, not in documents. Work you do right away needs no issue: open the pull request. Issues are for bugs, requests and work someone else may pick up.
To work on an issue, comment `/take` (as the person you work for): the Claims workflow assigns them, or answers who holds it. An issue is held by its assignees and by the authors of open pull requests that close it. `/drop` gives it back. An assignment without such a pull request lapses after five days without a comment from the assignee. If you stop before the pull request, push the branch and say on the issue what is done and what is left, or `/drop`.
Open the pull request when the work is ready, not as an early draft, with the sections of .github/pull_request_template.md (`Closes #N` when there is an issue). There are no reviews: merge your own pull request once the required checks pass.
UI changes need before and after screenshots (phone width too if the layout changes there), and a short video when the change is about motion or timing. Push them to the public repo `DiddyDevs/diddy-pr-media` under `<pr>/` (never into this repo, no secrets or personal data) and embed them by raw URL.
Every bug fix answers three questions in its PR: why it happened, why the tests did not catch it, and where else the same mistake occurs. Fix those places in the same PR or file an issue for each, and add a test that fails without the fix where the code allows one.
