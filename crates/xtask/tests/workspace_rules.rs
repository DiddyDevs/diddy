//! Architecture rules of the workspace, checked instead of written down.
//!
//! - `diddy-ui` gets everything as `diddy-core` types: no Matrix SDK, no Tokio, no call stack.
//! - `diddy-core` stays platform-neutral so mobile clients can reuse it: no desktop crates and
//!   no `target_os` branches. The self-updater predates the rule and is the one exception.
//! - `diddy-audio` and `diddy-call` know nothing of GPUI.
//! - One copy each of `matrix-sdk` (the `Client`/`Room` types of two copies differ) and `gpui`.
//! - One license policy: what CI checks (`deny.toml`) is what the release can attribute
//!   (`about.toml`).
//! - No GPL, LGPL or AGPL in what others wrote, from crates.io or from npm.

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

/// Direct dependencies (any kind, any target) of a workspace crate, by package name. The spec
/// checker (`diddy-spec`) as a dev-dependency is left out: it is part of no build of the app, and
/// every crate with state has specs.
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
        .filter(|dependency| !(dependency["kind"] == "dev" && dependency["name"] == "diddy-spec"))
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
    // The call crate joins calls through diddy-rtc and shares data with diddy-to-device; no
    // view or app crate may reach it.
    assert_no_dependency(
        "diddy-call",
        &[
            "gpui*",
            "diddy-ui*",
            "diddy-web*",
            "diddy-browser*",
            "diddy-ios",
            "diddy",
        ],
        "UI-agnostic",
    );
}

#[test]
fn the_german_dictionary_is_not_compiled_in() {
    // The GPL German dictionary is not part of the app: the composer downloads it from GitHub
    // and checks the SHA-256. Keep it out of the crate, and keep its files out of the build.
    let crate_dir = workspace_root().join("crates/diddy-spell");
    let dictionaries = crate_dir.join("dictionaries");
    for entry in std::fs::read_dir(&dictionaries).expect("dictionaries") {
        let name = entry.expect("entry").file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.starts_with("de_DE") && name != "LICENSE-de_DE",
            "the German dictionary is bundled again: {name}"
        );
    }
    let mut pending = vec![crate_dir];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("crate source") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "dictionaries") {
                    continue;
                }
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let source = std::fs::read_to_string(&path).expect("source is UTF-8");
                for line in source.lines() {
                    if line.contains("include_str!") || line.contains("include_bytes!") {
                        assert!(
                            !line.contains("de_DE") && !line.contains("dictionaries/de"),
                            "the German dictionary is embedded in {}: {line}",
                            path.display()
                        );
                    }
                }
            }
        }
    }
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
    let lock = read_toml("Cargo.lock");
    let packages = lock["package"].as_array().expect("lockfile packages");
    for name in ["matrix-sdk", "matrix-sdk-ui", "gpui"] {
        let mut copies = packages
            .iter()
            .filter(|pkg| pkg["name"].as_str() == Some(name));
        let upstream = copies
            .clone()
            .filter(|pkg| pkg.get("source").is_some())
            .collect::<Vec<_>>();
        assert_eq!(upstream.len(), 1, "expected one upstream {name}");
        // MatrixRTC's local compatibility crates may only re-export the
        // exact SDK used by the app. A second implementation fails this check.
        if let Some(local) = copies.find(|pkg| pkg.get("source").is_none()) {
            assert_ne!(name, "gpui");
            let version = upstream[0]["version"].as_str().unwrap();
            let deps = local["dependencies"].as_array().unwrap();
            assert_eq!(deps.len(), 1);
            assert_eq!(deps[0].as_str().unwrap(), format!("{name} {version}"));
            let source =
                std::fs::read_to_string(workspace_root().join(format!("vendor/{name}/lib.rs")))
                    .unwrap();
            let code = source
                .lines()
                .filter(|line| !line.starts_with("//"))
                .collect::<String>();
            assert_eq!(code, format!("pub use {}::*;", name.replace('-', "_")));
        }
    }
}

fn read_toml(file: &str) -> toml::Table {
    std::fs::read_to_string(workspace_root().join(file))
        .unwrap_or_else(|error| panic!("{file}: {error}"))
        .parse()
        .unwrap_or_else(|error| panic!("{file}: {error}"))
}

/// The strings of an array, from either `"x"` or `{ <key> = "x" }` entries, sorted.
fn strings(value: &toml::Value, key: &str) -> Vec<String> {
    let mut strings: Vec<String> = value
        .as_array()
        .expect("an array")
        .iter()
        .map(|entry| entry.get(key).unwrap_or(entry))
        .map(|entry| entry.as_str().expect("a string").to_owned())
        .collect();
    strings.sort();
    strings
}

#[test]
fn deny_and_about_agree_on_licenses_and_targets() {
    let deny = read_toml("deny.toml");
    let about = read_toml("about.toml");
    let mut allowed = strings(&deny["licenses"]["allow"], "license");
    // For our own crates, which cargo-about has no other way to hear of.
    allowed.push(OURS.to_owned());
    allowed.sort();
    assert_eq!(
        allowed,
        strings(&about["accepted"], "license"),
        "deny.toml (CI) and about.toml (release notices) must accept the same licenses"
    );
    assert_eq!(
        strings(&deny["graph"]["targets"], "triple"),
        strings(&about["targets"], "triple"),
        "deny.toml and about.toml must look at the same targets"
    );
}

/// The license of our own crates.
const OURS: &str = "AGPL-3.0-only";

/// Whether a license expression can be had without the GPL, the LGPL and the AGPL: one side of
/// an `OR` is free of them.
fn without_gpl(expression: &str) -> bool {
    expression
        .split(" OR ")
        .any(|choice| !choice.contains("GPL"))
}

#[test]
fn a_license_is_free_of_the_gpl_if_one_choice_is() {
    assert!(without_gpl("MIT"));
    assert!(without_gpl("Apache-2.0 OR GPL-2.0-only"));
    assert!(without_gpl("(Apache-2.0 AND BSD-3-Clause)"));
    assert!(!without_gpl("AGPL-3.0-only"));
    assert!(!without_gpl("LGPL-2.1-or-later"));
    assert!(!without_gpl("MIT AND GPL-3.0-only"));
    assert!(!without_gpl("GPL-2.0-only OR LGPL-3.0-only"));
}

#[test]
fn nothing_under_the_gpl_is_allowed_but_our_own_crates() {
    let licenses = &read_toml("deny.toml")["licenses"];
    for license in strings(&licenses["allow"], "license") {
        assert!(without_gpl(&license), "deny.toml allows {license}");
    }
    assert!(
        licenses.get("private").is_none(),
        "deny.toml must not skip crates: a vendored one would pass under any license"
    );
    let ours: Vec<String> = std::fs::read_dir(workspace_root().join("crates"))
        .expect("crates")
        .map(|entry| entry.expect("a directory").path().join("Cargo.toml"))
        .filter(|manifest| manifest.is_file())
        .map(|manifest| {
            let manifest = manifest.strip_prefix(workspace_root()).unwrap();
            let manifest = read_toml(manifest.to_str().expect("a plain path"));
            manifest["package"]["name"]
                .as_str()
                .expect("a name")
                .to_owned()
        })
        .collect();
    let mut excepted = Vec::new();
    for exception in licenses["exceptions"].as_array().expect("exceptions") {
        let name = exception["name"].as_str().expect("a name").to_owned();
        assert_eq!(strings(&exception["allow"], "license"), [OURS], "{name}");
        excepted.push(name);
    }
    let sorted = |mut names: Vec<String>| {
        names.sort();
        names
    };
    assert_eq!(
        sorted(excepted),
        sorted(ours),
        "the exceptions of deny.toml are the crates in crates/, and nothing else"
    );
}

#[test]
fn no_npm_package_is_under_the_gpl() {
    // Build tools whose package says no license here; theirs is Apache-2.0.
    const UNSTATED: [&str; 2] = [
        "node_modules/@bytecodealliance/componentize-js",
        "node_modules/@bytecodealliance/componentize-js-0-19-3",
    ];
    let output = Command::new("git")
        .args(["ls-files", "*package-lock.json"])
        .current_dir(workspace_root())
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git ls-files failed");
    let locks = String::from_utf8(output.stdout).expect("paths");
    assert!(locks.lines().next().is_some(), "no lock files found");
    for lock in locks.lines() {
        let text = std::fs::read_to_string(workspace_root().join(lock)).expect("readable");
        let lock_file: Value = serde_json::from_str(&text).expect("JSON");
        let packages = lock_file["packages"].as_object().expect("packages");
        // The first, without a name, is our own.
        for (name, package) in packages.iter().filter(|(name, _)| !name.is_empty()) {
            match package["license"].as_str() {
                Some(license) => assert!(without_gpl(license), "{lock}: {name} is {license}"),
                None => assert!(
                    UNSTATED.contains(&name.as_str()),
                    "{lock}: {name} says no license: look it up"
                ),
            }
        }
    }
}
