//! `cargo xtask ci-scope`: which checks a run of `ci.yml` needs (its `changes` job).
//!
//! Each changed file asks for a [`Scope`], and the pull request runs the widest one. GitHub has
//! too few macOS runners to make every pull request wait for one, so it runs there only when a
//! file needs it ([`needs_macos`]); the rest is checked on macOS after the merge. A push to main
//! checks everything, unless its pull request's run already did so for the same tree
//! ([`crate::ci_reuse`]): then nothing is left, or only macOS. main has to be green before a
//! nightly or release. Dispatched runs always check everything.

use std::{env, fs};

use anyhow::{Context, Result};

use crate::{
    ci_reuse::{self, Reused},
    gate::is_documentation,
    ios,
    plan::{gh, output},
};

/// GitHub lists at most this many files of a pull request; a list this long may be cut short.
pub const PULL_REQUEST_FILE_LIMIT: usize = 3000;

/// The checks a change needs, from none to all. The order matters: the widest one wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Documentation: nothing to check.
    Nothing,
    /// Workflows, scripts and the Nix flake: actionlint.
    Workflows,
    /// Code and files only Linux runners use (xtask, the notices, cargo-deny's policy, the
    /// packaging of Linux, macOS and Flatpak, which only the release workflows read): every
    /// check on Linux, none on macOS and Windows.
    Linux,
    /// Code only the app for iPhone and iPad has: every check on Linux and macOS, none on Windows.
    Apple,
    /// Everything else: every check on Linux and Windows, and on macOS as [`needs_macos`] says.
    All,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Nothing => "nothing",
            Scope::Workflows => "workflows",
            Scope::Linux => "linux",
            Scope::Apple => "apple",
            Scope::All => "all",
        }
    }

    /// The runners of `checks.yml`'s matrix, as a JSON list. macOS by its version: in December
    /// 2026 GitHub had no runner for 35 of 96 jobs on `macos-latest` and for 3 of 20 on
    /// `macos-26`, and each miss cost the run half an hour. `macos` only matters for
    /// [`Scope::All`]: code for iPhone and iPad always needs it, tooling for Linux never.
    pub fn runners(self, macos: bool) -> &'static str {
        match self {
            Scope::Nothing | Scope::Workflows => "[]",
            Scope::Linux => r#"["ubuntu-latest"]"#,
            Scope::Apple => r#"["ubuntu-latest", "macos-26"]"#,
            Scope::All if macos => r#"["ubuntu-latest", "macos-26", "windows-latest"]"#,
            Scope::All => r#"["ubuntu-latest", "windows-latest"]"#,
        }
    }
}

/// The matrix of a push to main whose pull request's run left only macOS to check.
const MACOS_ONLY: &str = r#"["macos-26"]"#;

/// The checks one changed file needs.
pub fn file_scope(path: &str) -> Scope {
    if is_documentation(path) {
        return Scope::Nothing;
    }
    // The checks themselves, their cache and the composite actions every job uses.
    if path.starts_with(".github/actions/")
        || path == ".github/scripts/rust_cache.py"
        || path == ".github/workflows/checks.yml"
        || path == ".github/workflows/ci.yml"
    {
        return Scope::All;
    }
    if path.starts_with(".github/")
        || path.starts_with("scripts/")
        || path == "flake.nix"
        || path == "flake.lock"
    {
        return Scope::Workflows;
    }
    // packaging/windows holds the icon that build.rs links into diddy.exe.
    let packaging = path.starts_with("packaging/") && !path.starts_with("packaging/windows/");
    if path.starts_with("crates/xtask/")
        || packaging
        || matches!(path, "about.toml" | "about.hbs" | "deny.toml")
    {
        return Scope::Linux;
    }
    if path.starts_with("crates/diddy-ios/") || path.starts_with("vendor/gpui_platform_ios/") {
        return Scope::Apple;
    }
    Scope::All
}

/// The checks a pull request needs. An empty list (no files read) or one GitHub may have cut
/// short checks everything.
pub fn pull_request_scope(files: &[String]) -> Scope {
    if files.is_empty() || files.len() >= PULL_REQUEST_FILE_LIMIT {
        return Scope::All;
    }
    files
        .iter()
        .map(|file| file_scope(file))
        .max()
        .unwrap_or(Scope::All)
}

/// Whether a path names Apple's systems or what only they have.
fn names_apple(path: &str) -> bool {
    path.contains("core_audio")
        || path
            .split(['/', '.', '-', '_'])
            .any(|word| matches!(word, "macos" | "ios" | "apple" | "darwin"))
}

/// Whether code has parts for Apple's systems: `cfg` values such as `target_os = "macos"`, or
/// the crates that talk to them.
fn mentions_apple(content: &str) -> bool {
    [
        r#""macos""#,
        r#""ios""#,
        r#""apple""#,
        "objc",
        "core_foundation",
        "cocoa",
    ]
    .iter()
    .any(|mention| content.contains(mention))
}

/// Whether a pull request that changes this file has to wait for macOS. `content` is what the
/// file holds, `None` if it cannot be read (deleted, or the old name of a rename): nobody can
/// tell what was in code like that. What this misses fails on main.
pub fn needs_macos(path: &str, content: Option<&str>) -> bool {
    match file_scope(path) {
        Scope::Nothing | Scope::Workflows | Scope::Linux => return false,
        Scope::Apple => return true,
        Scope::All => {}
    }
    if ci_reuse::changes_the_checks(path) {
        return true;
    }
    // Pictures and fonts, whatever their names: assets/icons/cards/apple.svg is a fruit.
    if path.starts_with("assets/") {
        return false;
    }
    if names_apple(path) {
        return true;
    }
    let code = path.rsplit_once('.').is_some_and(|(_, extension)| {
        matches!(extension, "rs" | "toml" | "m" | "swift" | "h" | "plist")
    });
    code && content.is_none_or(mentions_apple)
}

/// Why a pull request has to wait for macOS, if it has to: the first file that needs it. `read`
/// gives a file's content in the merge of the pull request.
pub fn macos_cause(files: &[String], read: impl Fn(&str) -> Option<String>) -> Option<&str> {
    if files.is_empty() || files.len() >= PULL_REQUEST_FILE_LIMIT {
        return Some("an incomplete list of files");
    }
    files
        .iter()
        .find(|file| needs_macos(file, read(file).as_deref()))
        .map(String::as_str)
}

/// Whether a pull request has to check the code for iPhone and iPad, by the same rule about its
/// list of files. That check runs on macOS, so it waits for main where [`macos_cause`] finds
/// none.
pub fn checks_ios(files: &[String]) -> bool {
    pull_request_scope(files) >= Scope::Apple
        && (files.is_empty()
            || files.len() >= PULL_REQUEST_FILE_LIMIT
            || files
                .iter()
                .any(|file| ios::is_part(file) || file == ".github/workflows/checks.yml"))
}

/// Whether the release's notices, its Windows icon or the policy for dependencies can come out
/// differently: they depend on the dependencies, the fonts and icons, and the tools themselves.
fn is_dependency_input(path: &str) -> bool {
    let starts = [
        ".github/actions/",
        "about.",
        "assets/",
        "crates/xtask/",
        "packaging/licenses/",
        "packaging/windows/",
        "vendor/",
    ];
    path == "Cargo.lock"
        || path == "deny.toml"
        || path == "rust-toolchain.toml"
        || path == ".github/workflows/ci.yml"
        || path == ".github/workflows/release-inputs.yml"
        || path.ends_with("Cargo.toml")
        || (!is_documentation(path) && starts.iter().any(|start| path.starts_with(start)))
}

/// Whether a pull request needs those checks (`release-inputs` and `deny`).
pub fn checks_dependencies(files: &[String]) -> bool {
    files.is_empty()
        || files.len() >= PULL_REQUEST_FILE_LIMIT
        || files.iter().any(|file| is_dependency_input(file))
}

/// The files of a pull request.
pub fn pull_request_files(repo: &str, number: &str) -> Result<Vec<String>> {
    let listing = gh(&[
        "api",
        "--paginate",
        &format!("repos/{repo}/pulls/{number}/files"),
        "--jq",
        // A rename counts for where the file came from as well.
        ".[] | .filename, (.previous_filename // empty)",
    ])?;
    Ok(listing
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// What the pull request of a push already checked of its tree. Says which run, or why not; an
/// error answers nothing as well, so that it never fails the job.
fn checked_by_pull_request() -> Option<Reused> {
    let event = env::var("GITHUB_EVENT_NAME").unwrap_or_default();
    let answer = match ci_reuse::push_facts(event) {
        Ok(facts) => ci_reuse::reusable_run(&facts),
        // On one line, as `gh` writes several.
        Err(error) => Err(format!("{error:#}")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")),
    };
    match &answer {
        Ok(Reused {
            number,
            run,
            macos_checked,
        }) => {
            println!("Reusing the checks of #{number}: its run {run} passed with this very tree.");
            if !macos_checked {
                println!("It did not check everything on macOS, so that is done here.");
            }
        }
        Err(reason) => println!("Checking everything: {reason}."),
    }
    answer.ok()
}

/// Reads `GH_REPO` and `PR_NUMBER` (empty for pushes and dispatches; for those also
/// `GITHUB_EVENT_NAME` and `GITHUB_SHA`) and, for a pull request, its files in the checkout of
/// the current directory. Writes `scope`, `rust` (format, plugins, the OS checks),
/// `dependencies` (release inputs, cargo-deny), `runners` (the matrix of the OS checks: without
/// macOS for a pull request that can leave it to main, macOS alone for a push to main whose pull
/// request did), `ios` (the lints of the iOS code) and `workflows` (actionlint) to
/// `$GITHUB_OUTPUT`.
pub fn run() -> Result<()> {
    let number = env::var("PR_NUMBER").unwrap_or_default();
    let (scope, runners, ios, dependencies) = if number.trim().is_empty() {
        // The release inputs and cargo-deny still run on main: they are quick, and advisories
        // change without the tree.
        match checked_by_pull_request() {
            // `rust=false` skips the matrix of the OS checks; it still gets a list that is one.
            Some(Reused {
                macos_checked: true,
                ..
            }) => (Scope::Workflows, Scope::All.runners(true), false, true),
            Some(_) => (Scope::All, MACOS_ONLY, true, true),
            None => (Scope::All, Scope::All.runners(true), true, true),
        }
    } else {
        let repo = env::var("GH_REPO").context("Missing environment variable GH_REPO")?;
        let files = pull_request_files(&repo, number.trim())?;
        let scope = pull_request_scope(&files);
        let cause = macos_cause(&files, |file| fs::read_to_string(file).ok());
        if scope >= Scope::Apple {
            match cause {
                Some(file) => println!("macOS runs here, because of {file}."),
                None => println!("macOS is checked on main, after the merge."),
            }
        }
        (
            scope,
            scope.runners(cause.is_some()),
            cause.is_some() && checks_ios(&files),
            checks_dependencies(&files),
        )
    };
    println!("Checks needed: {}.", scope.name());
    output(&[
        ("scope", scope.name().to_owned()),
        ("rust", (scope >= Scope::Linux).to_string()),
        ("runners", runners.to_owned()),
        ("ios", ios.to_string()),
        ("dependencies", dependencies.to_string()),
        ("workflows", (scope >= Scope::Workflows).to_string()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(files: &[&str]) -> Scope {
        pull_request_scope(&files.iter().map(|&f| f.to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn documentation_needs_no_checks() {
        assert_eq!(scope(&["AGENTS.md", "docs/translating.md"]), Scope::Nothing);
    }

    #[test]
    fn workflows_and_scripts_need_actionlint() {
        assert_eq!(scope(&[".github/workflows/claims.yml"]), Scope::Workflows);
        assert_eq!(
            scope(&[
                ".github/pull_request_template.md",
                "scripts/test-control.py"
            ]),
            Scope::Workflows
        );
        assert_eq!(scope(&["flake.lock"]), Scope::Workflows);
    }

    #[test]
    fn linux_only_tooling_skips_macos_and_windows() {
        assert_eq!(
            scope(&["crates/xtask/src/claims.rs", ".github/workflows/claims.yml"]),
            Scope::Linux
        );
        assert_eq!(
            scope(&["deny.toml", "packaging/linux/build-appimage.sh"]),
            Scope::Linux
        );
        assert_eq!(Scope::Linux.runners(false), r#"["ubuntu-latest"]"#);
    }

    #[test]
    fn code_for_phones_alone_needs_no_windows() {
        let phone = [
            "crates/diddy-ios/src/app.rs",
            "vendor/gpui_platform_ios/src/ios.rs",
        ];
        assert_eq!(scope(&phone), Scope::Apple);
        assert!(!Scope::Apple.runners(true).contains("windows"));
        assert!(checks_ios(&phone.map(str::to_owned)));
        assert_eq!(scope(&[phone[0], "crates/diddy-ui/src/lib.rs"]), Scope::All);
    }

    #[test]
    fn the_app_and_the_checks_themselves_need_everything() {
        assert_eq!(
            scope(&[
                "crates/xtask/src/gate.rs",
                "crates/diddy-core/src/settings.rs"
            ]),
            Scope::All
        );
        assert_eq!(scope(&["Cargo.lock"]), Scope::All);
        assert_eq!(scope(&["packaging/windows/diddy.ico"]), Scope::All);
        assert_eq!(scope(&[".github/workflows/checks.yml"]), Scope::All);
        assert_eq!(scope(&[".github/scripts/rust_cache.py"]), Scope::All);
        assert_eq!(
            scope(&[".github/actions/linux-deps/action.yml"]),
            Scope::All
        );
        // A crate whose name merely starts like xtask is no tooling.
        assert_eq!(scope(&["crates/xtaskish/src/lib.rs"]), Scope::All);
    }

    #[test]
    fn only_what_the_app_for_phones_is_built_from_checks_it() {
        let ios =
            |files: &[&str]| checks_ios(&files.iter().map(|&f| f.to_owned()).collect::<Vec<_>>());
        assert!(ios(&["crates/diddy-core/src/settings.rs"]));
        assert!(ios(&[".github/workflows/checks.yml"]));
        assert!(ios(&[]));
        assert!(!ios(&["crates/diddy/src/main.rs"]));
        assert!(!ios(&["crates/diddy-web/src/main.rs", "README.md"]));
        // Without a macOS runner there is nowhere to check it.
        assert!(!ios(&["packaging/ios/build-ipa.sh"]));
    }

    #[test]
    fn the_policy_for_dependencies_is_checked_when_they_change() {
        let checks = |files: &[&str]| {
            checks_dependencies(&files.iter().map(|&f| f.to_owned()).collect::<Vec<_>>())
        };
        for input in [
            "Cargo.lock",
            "crates/diddy-ui/Cargo.toml",
            "assets/fonts/Inter.ttf",
            "vendor/ruma-html/src/lib.rs",
            "crates/xtask/src/notices.rs",
            "deny.toml",
            ".github/workflows/release-inputs.yml",
        ] {
            assert!(checks(&["crates/diddy-ui/src/state.rs", input]), "{input}");
        }
        assert!(!checks(&["crates/diddy-ui/src/state.rs", "README.md"]));
        assert!(!checks(&["crates/diddy-i18n/locales/de.json"]));
        assert!(checks(&[]));
    }

    #[test]
    fn macos_is_waited_for_only_where_a_file_needs_it() {
        let plain = Some("pub fn sort() {}");
        let cfg = Some(r#"#[cfg(target_os = "macos")] fn idle() {}"#);
        for (path, content) in [
            ("crates/diddy-idle/src/macos.rs", plain),
            ("crates/diddy-call/src/system_audio/core_audio.rs", plain),
            ("crates/diddy-ios/src/app.rs", plain),
            ("ios/DiddyBroadcast/de.lproj/Localizable.strings", None),
            ("crates/diddy-core/src/state.rs", cfg),
            (
                "crates/diddy-core/src/state.rs",
                Some(r#"cfg!(target_vendor = "apple")"#),
            ),
            ("crates/diddy-ui/src/lib.rs", Some("use objc2::msg_send;")),
            // Deleted: nobody can tell what was in it.
            ("crates/diddy-core/src/gone.rs", None),
            ("Cargo.toml", plain),
            ("Cargo.lock", None),
            ("rust-toolchain.toml", plain),
            (".github/workflows/checks.yml", None),
            (".github/actions/rust-toolchain/action.yml", None),
            ("vendor/ruma-html/src/lib.rs", plain),
        ] {
            assert!(needs_macos(path, content), "{path}");
        }
        for (path, content) in [
            ("crates/diddy-core/src/state.rs", plain),
            ("crates/diddy-i18n/locales/de.json", cfg),
            ("assets/icons/cards/apple.svg", None),
            // Below the scope that has macOS at all.
            ("README.md", cfg),
            (".github/workflows/claims.yml", None),
            ("crates/xtask/src/ios.rs", cfg),
            ("packaging/macos/Info.plist", None),
        ] {
            assert!(!needs_macos(path, content), "{path}");
        }
    }

    #[test]
    fn the_runners_of_a_pull_request() {
        assert_eq!(
            Scope::All.runners(true),
            r#"["ubuntu-latest", "macos-26", "windows-latest"]"#
        );
        assert_eq!(
            Scope::All.runners(false),
            r#"["ubuntu-latest", "windows-latest"]"#
        );
        assert_eq!(
            Scope::Apple.runners(true),
            r#"["ubuntu-latest", "macos-26"]"#
        );
        assert_eq!(Scope::Linux.runners(true), r#"["ubuntu-latest"]"#);
        assert_eq!(Scope::Workflows.runners(true), "[]");
    }

    #[test]
    fn the_first_file_that_needs_macos_is_named() {
        let files = ["a.rs", "b.rs", "c.rs"].map(str::to_owned);
        let read = |file: &str| Some(if file == "a.rs" { "" } else { "cocoa" }.to_owned());
        assert_eq!(macos_cause(&files, read), Some("b.rs"));
        assert_eq!(macos_cause(&files[..1], read), None);
        assert!(macos_cause(&[], read).is_some());
        let many = vec!["a.rs".to_owned(); PULL_REQUEST_FILE_LIMIT];
        assert!(macos_cause(&many, read).is_some());
    }

    #[test]
    fn the_code_of_this_repository() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let needs = |path: &str| {
            let content = fs::read_to_string(format!("{root}/{path}")).expect(path);
            needs_macos(path, Some(&content))
        };
        assert!(needs("crates/diddy-idle/src/lib.rs"));
        assert!(!needs("crates/diddy-core/src/polls.rs"));
    }

    #[test]
    fn an_unknown_or_cut_short_file_list_checks_everything() {
        assert_eq!(scope(&[]), Scope::All);
        let many: Vec<String> = (0..PULL_REQUEST_FILE_LIMIT)
            .map(|i| format!("docs/{i}.md"))
            .collect();
        assert_eq!(pull_request_scope(&many), Scope::All);
    }
}
