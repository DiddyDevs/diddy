//! Whether a change reaches the app for iPhone and iPad: a nightly builds the `.ipa` only then,
//! and pull requests check the iOS code only then. macOS runners are scarce, and an app that did
//! not change is no reason to install one.

use anyhow::Result;

use crate::{
    gate::{COMPARE_FILE_LIMIT, Comparison, is_documentation},
    version::Channel,
};

/// The end of the app's file name in a release (packaging/ios/build-ipa.sh).
pub const ASSET: &str = "-ios.ipa";

/// Our crates the app is not built from. A new crate counts as part of it until it is listed
/// here, which costs a build too many at worst.
const OTHER_CRATES: [&str; 11] = [
    "diddy",
    "diddy-browser",
    "diddy-browser-server",
    "diddy-cli",
    "diddy-games",
    "diddy-games-plugin",
    "diddy-spec",
    "diddy-watch-together",
    "diddy-watch-together-plugin",
    "diddy-web",
    "xtask",
];

/// What else the app does not contain: other systems, tooling and the workflows but its own.
const OTHER_PATHS: [&str; 14] = [
    ".github/",
    "docs/",
    "examples/",
    "ios/Tools/",
    "packaging/flatpak/",
    "packaging/ios/simulator/",
    "packaging/linux/",
    "packaging/macos/",
    "packaging/windows/",
    "scripts/",
    "vendor/gpui_renderer_wgpu/",
    "deny.toml",
    "flake.",
    "rustfmt.toml",
];

/// Whether the app is built from this file. What nobody thought of counts as part of it.
pub fn is_part(path: &str) -> bool {
    if path == ".github/workflows/release-ios.yml" {
        return true;
    }
    if is_documentation(path) || OTHER_PATHS.iter().any(|other| path.starts_with(other)) {
        return false;
    }
    let name = path
        .strip_prefix("crates/")
        .and_then(|path| path.split_once('/'))
        .map(|(name, _)| name);
    if name.is_some_and(|name| OTHER_CRATES.contains(&name)) {
        return false;
    }
    // Only read by the tests: the specs and their planted bugs.
    let file = path.rsplit('/').next().unwrap_or(path);
    name.is_none() || !matches!(file, "spec.rs" | "bugs.toml" | "tests.rs")
}

#[derive(Debug, PartialEq, Eq)]
pub struct Decision {
    pub build: bool,
    pub reason: String,
}

/// Whether a release builds the app. `last` is the tag of the newest release that has it, and
/// `compare` compares that with the commit to release.
///
/// A stable release always has it: it is what people download, with every installer in one
/// place. A preview tries the whole pipeline.
pub fn decide(
    channel: Channel,
    last: Option<&str>,
    compare: impl FnOnce() -> Result<Comparison>,
) -> Result<Decision> {
    let decision = |build, reason: String| Ok(Decision { build, reason });
    if channel != Channel::Nightly {
        return decision(true, format!("iOS: every {channel} release has the app."));
    }
    let Some(last) = last else {
        return decision(true, "iOS: no release has the app yet.".into());
    };
    let Comparison { status, files } = compare()?;
    // No list, one GitHub may have cut short, or a history that went another way: build it.
    let known = !files.is_empty() && files.len() < COMPARE_FILE_LIMIT;
    if status == "identical" || (status == "ahead" && known && !files.iter().any(|f| is_part(f))) {
        return decision(false, format!("iOS: the app did not change since {last}."));
    }
    decision(true, format!("iOS: the app changed since {last}."))
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, fs, path::Path};

    use super::*;

    fn nightly(status: &str, files: &[&str]) -> bool {
        let files = files.iter().map(|file| (*file).to_owned()).collect();
        let status = status.to_owned();
        let compare = || Ok(Comparison { status, files });
        decide(Channel::Nightly, Some("v0.1.0-nightly30"), compare)
            .unwrap()
            .build
    }

    #[test]
    fn a_nightly_builds_the_app_only_when_it_changed() {
        assert!(nightly(
            "ahead",
            &["README.md", "crates/diddy-core/src/state.rs"]
        ));
        assert!(!nightly(
            "ahead",
            &["crates/diddy-web/src/main.rs", "packaging/linux/diddy.spec"]
        ));
        assert!(!nightly("identical", &[]));
        // Nothing known about the change.
        assert!(nightly("ahead", &[]));
        assert!(nightly("diverged", &["README.md"]));
        assert!(nightly("ahead", &["README.md"; COMPARE_FILE_LIMIT]));
    }

    #[test]
    fn the_first_nightly_and_every_stable_release_and_preview_have_the_app() {
        let unasked = || -> Result<Comparison> { panic!("no compare needed") };
        assert!(decide(Channel::Nightly, None, unasked).unwrap().build);
        for channel in [Channel::Stable, Channel::Preview] {
            assert!(decide(channel, Some("v0.1.0"), unasked).unwrap().build);
        }
    }

    #[test]
    fn what_the_app_is_built_from() {
        for part in [
            "Cargo.lock",
            "Cargo.toml",
            "rust-toolchain.toml",
            "assets/plugins/games.wasm",
            "crates/diddy-i18n/locales/de.json",
            "crates/diddy-ios/src/app.rs",
            "crates/diddy-new/src/lib.rs",
            "crates/diddy-ui/src/state.rs",
            "ios/DiddyBroadcast/SampleHandler.swift",
            "packaging/ios/Info.plist",
            "packaging/version.sh",
            "vendor/gpui_platform_ios/src/ios/window.rs",
            "vendor/ruma-html/src/tests.rs",
            ".github/workflows/release-ios.yml",
        ] {
            assert!(is_part(part), "{part}");
        }
        for other in [
            "AGENTS.md",
            "deny.toml",
            "flake.lock",
            "crates/diddy/src/main.rs",
            "crates/diddy-ui/src/phone_model/nav/spec.rs",
            "crates/diddy-ui/src/phone_model/nav/bugs.toml",
            "crates/xtask/src/ios.rs",
            "packaging/ios/simulator/helper.py",
            "packaging/windows/diddy.ico",
            ".github/workflows/release-linux.yml",
        ] {
            assert!(!is_part(other), "{other}");
        }
    }

    /// The path dependencies of a crate for the systems it may be built for, without those of
    /// its tests. The tables of single other systems are left out.
    fn dependencies(root: &Path, name: &str) -> Vec<String> {
        let manifest = root.join("crates").join(name).join("Cargo.toml");
        let manifest = fs::read_to_string(manifest).unwrap();
        let mut reads = false;
        let mut found = Vec::new();
        for line in manifest.lines() {
            if let Some(table) = line.strip_prefix('[') {
                let elsewhere = table.starts_with("target.")
                    && !table.contains("\"ios\"")
                    && !table.contains("not(");
                reads = table.contains("dependencies]")
                    && !table.contains("dev-dependencies")
                    && !elsewhere;
            } else if reads && line.starts_with("diddy-") {
                let end = line.find(['.', ' ', '=']).unwrap_or(line.len());
                found.push(line[..end].to_owned());
            }
        }
        found
    }

    #[test]
    fn the_list_of_other_crates_holds_none_the_app_needs() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut needed = BTreeSet::new();
        let mut open = vec!["diddy-ios".to_owned()];
        while let Some(name) = open.pop() {
            if needed.insert(name.clone()) {
                open.extend(dependencies(&root, &name));
            }
        }
        assert!(needed.contains("diddy-core") && needed.contains("diddy-call"));
        for name in &needed {
            assert!(!OTHER_CRATES.contains(&name.as_str()), "{name}");
        }
        for name in OTHER_CRATES {
            assert!(root.join("crates").join(name).is_dir(), "{name} is gone");
        }
    }
}
