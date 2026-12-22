# Diddy

Matrix client in Rust with a GPUI front end, for Linux, macOS and Windows.
The previous client, https://github.com/Lndr2501/diddy (Tauri/Electron + Cinny), is the reference for features and behaviour, not for code.

0.1.0, the first stable release, should look very similar to the previous client (screenshots in docs/reference/old-client), not 1:1: the design gets reworked after it.
0.1.0 includes calls, background sync for all accounts (#67), profiles (#11) and the soundboard (#7). Plugins (#8), watch together (#83, #89) and the phone companion (#90) come later.
No code signing or notarisation for macOS and Windows for the foreseeable future; do not add it back.

Run the commands of .github/workflows/checks.yml before pushing, always with `--profile ci` (unoptimised dependencies: minutes instead of half an hour); the dev profile is for running the app.
Every feature ships on Linux, macOS and Windows. If one platform is missing, say which and why in the commit.
Put rules (wording, ordering, filtering, clamping) in pure functions with unit tests next to them and keep the GPUI and SDK glue thin: there is no test homeserver.
State that messages, timers, other devices or clicks can change in any order gets a spec as well (`spec.rs` next to it): its rules as formulas, checked in every order (crates/diddy-spec says how), and planted bugs in `bugs.toml` that `cargo xtask plant-bugs` must find. A rule the code breaks today is marked `known_gap` with its issue; the fix deletes the mark.
English for code, comments, commit messages and UI strings.

Work is tracked in GitHub issues and pull requests, not in documents. Work you do right away needs no issue: open the pull request. Issues are for bugs, requests and work someone else may pick up.
To work on an issue, comment `/take` (as the person you work for): the Claims workflow assigns them, or answers who holds it. An issue is held by its assignees and by the authors of open pull requests that close it. `/drop` gives it back. An assignment without such a pull request lapses after five days without a comment from the assignee. If you stop before the pull request, push the branch and say on the issue what is done and what is left, or `/drop`.
Open the pull request when the work is ready, not as an early draft, with the sections of .github/pull_request_template.md (`Closes #N` when there is an issue). There are no reviews: merge your own pull request once the required checks pass.
Every bug fix answers three questions in its PR: why it happened, why the tests did not catch it, and where else the same mistake occurs. Fix those places in the same PR or file an issue for each, and add a test that fails without the fix where the code allows one.
