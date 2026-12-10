# Diddy

Matrix client in Rust with a GPUI front end, for Linux, macOS and Windows.
The previous client, https://github.com/Lndr2501/diddy (Tauri/Electron + Cinny), is the reference for features and behaviour, not for code.

0.1.0, the first stable release, should look very similar to the previous client (screenshots in docs/reference/old-client), not 1:1: the design gets reworked after it.
0.1.0 includes calls, background sync for all accounts (#67), profiles (#11) and the soundboard (#7). Plugins (#8), watch together (#83, #89) and the phone companion (#90) come later.
No code signing or notarisation for macOS and Windows for the foreseeable future; do not add it back.

Run the commands of .github/workflows/checks.yml before pushing, always with `--profile ci` (unoptimised dependencies: minutes instead of half an hour); the dev profile is for running the app.
Every feature ships on Linux, macOS and Windows. If one platform is missing, say which and why in the commit.
Put rules (wording, ordering, filtering, clamping) in pure functions with unit tests next to them and keep the GPUI and SDK glue thin: there is no test homeserver.
English for code, comments, commit messages and UI strings.

Work is tracked in GitHub issues, not in documents. Before you start, check the issue: if it has an assignee, a linked PR or a branch, someone is on it, so leave it or ask. Otherwise assign it to whoever you work for, comment that work has started and on which branch, and open a draft PR with `Closes #N` early. No issue for the work yet: create one first.
