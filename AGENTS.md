# Diddy

Matrix client in Rust with a GPUI front end. Desktop first: Linux, macOS, Windows.
The previous client (Tauri/Electron + Cinny) is https://github.com/Lndr2501/diddy; use it as a reference for features and behaviour, not for code.

Before committing: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.

Every feature ships on Linux, macOS and Windows. If one platform is missing, say which and why in the commit.
