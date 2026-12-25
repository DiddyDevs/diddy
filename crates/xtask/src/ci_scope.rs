//! `cargo xtask ci-scope`: which checks a run of `ci.yml` needs (its `changes` job).
//!
//! Each changed file asks for a [`Scope`], and the pull request runs the widest one. A push to
//! main checks everything, unless its pull request's run already did so for the same tree
//! ([`crate::ci_reuse`]). Dispatched runs always check everything.

use std::env;

use anyhow::{Context, Result};

use crate::{
    ci_reuse,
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
    /// Everything else: every check on Linux, macOS and Windows.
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
    /// `macos-26`, and each miss cost the run half an hour.
    pub fn runners(self) -> &'static str {
        match self {
            Scope::Nothing | Scope::Workflows => "[]",
            Scope::Linux => r#"["ubuntu-latest"]"#,
            Scope::Apple => r#"["ubuntu-latest", "macos-26"]"#,
            Scope::All => r#"["ubuntu-latest", "macos-26", "windows-latest"]"#,
        }
    }
}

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

/// Whether a pull request has to check the code for iPhone and iPad, by the same rule about its
/// list of files. That check runs on macOS.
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

/// Whether the pull request of a push already checked its tree. Says which run, or why not; an
/// error answers no as well, so that it never fails the job.
fn checked_by_pull_request() -> bool {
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
        Ok((number, run)) => {
            println!("Reusing the checks of #{number}: its run {run} passed with this very tree.")
        }
        Err(reason) => println!("Checking everything: {reason}."),
    }
    answer.is_ok()
}

/// Reads `GH_REPO` and `PR_NUMBER` (empty for pushes and dispatches; for those also
/// `GITHUB_EVENT_NAME` and `GITHUB_SHA`) and writes `scope`, `rust` (format, plugins, the OS
/// checks), `dependencies` (release inputs, cargo-deny), `runners` (the matrix of the OS
/// checks), `ios` (the lints of the iOS code) and `workflows` (actionlint) to `$GITHUB_OUTPUT`.
pub fn run() -> Result<()> {
    let number = env::var("PR_NUMBER").unwrap_or_default();
    let mut reused = false;
    let (scope, ios, dependencies) = if number.trim().is_empty() {
        reused = checked_by_pull_request();
        // The release inputs and cargo-deny still run on main: they are quick, and advisories
        // change without the tree.
        if reused {
            (Scope::Workflows, false, true)
        } else {
            (Scope::All, true, true)
        }
    } else {
        let repo = env::var("GH_REPO").context("Missing environment variable GH_REPO")?;
        let files = pull_request_files(&repo, number.trim())?;
        (
            pull_request_scope(&files),
            checks_ios(&files),
            checks_dependencies(&files),
        )
    };
    // `rust=false` skips the matrix of the OS checks; it still gets a list that is one.
    let runners = if reused { Scope::All } else { scope }.runners();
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
        assert_eq!(Scope::Linux.runners(), r#"["ubuntu-latest"]"#);
    }

    #[test]
    fn code_for_phones_alone_needs_no_windows() {
        let phone = [
            "crates/diddy-ios/src/app.rs",
            "vendor/gpui_platform_ios/src/ios.rs",
        ];
        assert_eq!(scope(&phone), Scope::Apple);
        assert!(!Scope::Apple.runners().contains("windows"));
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
    fn an_unknown_or_cut_short_file_list_checks_everything() {
        assert_eq!(scope(&[]), Scope::All);
        let many: Vec<String> = (0..PULL_REQUEST_FILE_LIMIT)
            .map(|i| format!("docs/{i}.md"))
            .collect();
        assert_eq!(pull_request_scope(&many), Scope::All);
    }
}
