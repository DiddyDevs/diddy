//! Architecture rules of the workspace, checked instead of written down.
//!
//! - `diddy-ui` gets everything as `diddy-core` types: no Matrix SDK, no Tokio, no call stack.
//! - `diddy-core` stays platform-neutral so mobile clients can reuse it: no desktop crates and
//!   no `target_os` branches. The self-updater predates the rule and is the one exception.
//! - `diddy-audio` and `diddy-call` know nothing of GPUI.
//! - One copy each of `matrix-sdk` (or the `Client`/`Room` types of matrix-rust-rtc and ours
//!   differ) and `gpui`.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/xtask lies two levels below the workspace root")
        .to_path_buf()
}

/// Direct dependencies (any kind, any target) of a workspace crate, by package name.
fn direct_dependencies(krate: &str) -> Vec<String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
        ])
        .arg("--manifest-path")
        .arg(workspace_root().join("Cargo.toml"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).expect("metadata is JSON");
    let package = metadata["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .find(|package| package["name"] == krate)
        .unwrap_or_else(|| panic!("{krate} is a workspace member"));
    package["dependencies"]
        .as_array()
        .expect("dependencies")
        .iter()
        .map(|dependency| dependency["name"].as_str().expect("name").to_owned())
        .collect()
}

fn assert_no_dependency(krate: &str, forbidden: &[&str], why: &str) {
    let found: Vec<String> = direct_dependencies(krate)
        .into_iter()
        .filter(|name| {
            forbidden.iter().any(|rule| match rule.strip_suffix('*') {
                Some(prefix) => name.starts_with(prefix),
                None => name == rule,
            })
        })
        .collect();
    assert!(
        found.is_empty(),
        "{krate} must not depend on {found:?}: {why}"
    );
}

const DESKTOP_CRATES: &[&str] = &[
    "gpui*",
    "tray-icon",
    "ksni",
    "rfd",
    "open",
    "opener",
    "webbrowser",
    "notify-rust",
    "global-hotkey",
    "winit",
    "arboard",
    "winresource",
];

#[test]
fn ui_reaches_matrix_and_calls_only_through_core() {
    assert_no_dependency(
        "diddy-ui",
        &["matrix-*", "tokio", "diddy-call", "livekit"],
        "views read plain diddy-core data and call Core commands",
    );
}

#[test]
fn core_has_no_desktop_dependencies() {
    assert_no_dependency(
        "diddy-core",
        DESKTOP_CRATES,
        "desktop integration belongs in diddy-ui or the diddy binary",
    );
}

#[test]
fn audio_and_call_know_nothing_of_the_ui() {
    assert_no_dependency(
        "diddy-audio",
        &["gpui*", "matrix-*", "diddy-*"],
        "UI-agnostic",
    );
    assert_no_dependency("diddy-call", &["gpui*", "diddy-*"], "UI-agnostic");
}

#[test]
fn core_has_no_target_os_branches() {
    // The self-updater is desktop-only and predates the rule.
    let allowed = ["update.rs", "update"];
    let src = workspace_root().join("crates/diddy-core/src");
    let mut offenders = Vec::new();
    let mut pending = vec![src.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("readable source dir") {
            let path = entry.expect("dir entry").path();
            let relative = path.strip_prefix(&src).expect("below src");
            if dir == src && allowed.iter().any(|name| relative == Path::new(name)) {
                continue;
            }
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).expect("readable source");
                if text.contains("target_os") {
                    offenders.push(relative.display().to_string());
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "diddy-core must stay platform-neutral; move per-OS code to diddy-ui or the binary \
         (or behind a trait the binary implements): {offenders:?}"
    );
}

#[test]
fn one_matrix_sdk_and_one_gpui() {
    let lock = std::fs::read_to_string(workspace_root().join("Cargo.lock")).expect("Cargo.lock");
    for name in ["matrix-sdk", "gpui"] {
        let copies = lock
            .lines()
            .filter(|line| *line == format!("name = \"{name}\""))
            .count();
        assert_eq!(
            copies, 1,
            "Cargo.lock has {copies} copies of {name}; matrix-sdk must stay on the rev \
             matrix-rust-rtc pins, and GPUI is upstream Zed GPUI only"
        );
    }
}
