# Diddy

Matrix client in Rust with a GPUI front end. Desktop first: Linux, macOS, Windows.
The previous client (Tauri/Electron + Cinny) is https://github.com/Lndr2501/diddy; use it as a reference for features and behaviour, not for code.

Diddy must look 1:1 like the previous client (Lndr2501/diddy): take exact values from its source and compare with docs/reference/old-client screenshots.

Before committing: `cargo fmt --all`, `cargo clippy --workspace --all-targets --profile ci -- -D warnings`, `cargo build --workspace --all-targets --profile ci` (links the app too; test binaries alone miss missing native libraries), `cargo test --workspace --profile ci`.
The `ci` profile is what CI runs: unoptimised dependencies and no debug info, so a clean build takes minutes instead of half an hour. Use the default dev profile to run the app.

Every feature ships on Linux, macOS and Windows. If one platform is missing, say which and why in the commit.

Keep `diddy-core` platform-neutral (later mobile clients reuse it): no desktop-only code or `cfg(target_os)` there; see "Dependency rules" in docs/architecture.md.

Work is tracked in GitHub issues. Before you start, check the issue: if it has an assignee, a linked PR or a branch, someone is on it, so leave it or ask. Otherwise assign it to whoever you work for, comment that work has started and on which branch, and open a draft PR with `Closes #N` early. No issue for the work yet: create one first.
