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

Work is tracked in GitHub issues, not in documents. No issue for the work yet: create one first.
Before you start, check the issue: if it has an assignee or an open PR, someone is on it, so leave it or ask. Otherwise assign it to whoever you work for: the assignment is the claim. An assignment with no PR, no pushed branch and no comment for three days is free again; say on the issue that you take it over.
Open the PR when the work is ready, not as an early draft: `Closes #N` and the sections of .github/pull_request_template.md. If you stop before that, push the branch and say on the issue what is done and what is left, or unassign yourself. There are no reviews: merge your own PR once the required checks pass.
Every bug fix answers three questions in its PR: why it happened, why the tests did not catch it, and where else the same mistake occurs. Fix those places in the same PR or file an issue for each, and add a test that fails without the fix where the code allows one.
