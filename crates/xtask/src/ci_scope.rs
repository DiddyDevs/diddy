//! `cargo xtask ci-scope`: which checks a run of `ci.yml` needs (its `changes` job).
//!
//! Each changed file asks for a [`Scope`], and the pull request runs the widest one. GitHub has
//! too few macOS runners to make every pull request wait for one, and Windows takes longest, so it
//! runs there only when a file needs it ([`needs_macos`], [`needs_windows`]); the rest is checked
//! on them after the merge. In the same way it plants bugs and builds the plugins only when a file
//! matters to them ([`planted_bugs_cause`], [`plugins_cause`]). A push to main checks everything,
//! unless its pull request's run already did so for the same tree ([`crate::ci_reuse`]): then
//! nothing is left, or only the systems it left out. main has to be green before a nightly or
//! release. Dispatched runs always check everything.

use std::{env, fs, path::Path};

use anyhow::{Context, Result};

use crate::{
    ci_reuse::{self, Reused},
    gate::is_documentation,
    ios,
    plan::{gh, output},
    plant_bugs::{self, Bed},
    plugins,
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
    /// Everything else: every check on Linux, and on macOS and Windows as [`needs_macos`] and
    /// [`needs_windows`] say.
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

    /// The runners of `checks.yml`'s matrix, as a JSON list. `macos` and `windows` only matter for
    /// [`Scope::All`]: code for iPhone and iPad always needs macOS, tooling for Linux neither.
    pub fn runners(self, macos: bool, windows: bool) -> String {
        match self {
            Scope::Nothing | Scope::Workflows => matrix(false, false, false),
            Scope::Linux => matrix(true, false, false),
            Scope::Apple => matrix(true, true, false),
            Scope::All => matrix(true, macos, windows),
        }
    }
}

/// These runners as a JSON list. macOS by its version: in December 2026 GitHub had no runner for 35
/// of 96 jobs on `macos-latest` and for 3 of 20 on `macos-26`, and each miss cost the run half an
/// hour.
fn matrix(linux: bool, macos: bool, windows: bool) -> String {
    let runners = [
        (linux, r#""ubuntu-latest""#),
        (macos, r#""macos-26""#),
        (windows, r#""windows-latest""#),
    ];
    let chosen: Vec<_> = runners
        .into_iter()
        .filter_map(|(needed, runner)| needed.then_some(runner))
        .collect();
    format!("[{}]", chosen.join(", "))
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
    if is_incomplete(files) {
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

/// Whether a path names Windows or what only it has.
fn names_windows(path: &str) -> bool {
    path.split(['/', '.', '-', '_'])
        .any(|word| matches!(word, "windows" | "win32" | "msvc" | "d3d11"))
}

/// Whether code can do something else on Windows than on Linux: `cfg` values that tell the two
/// apart, or the crates that talk to Windows. Outside the tests at its end also code that writes
/// files, starts programs or uses the keychain: Windows has other rules for an open file, for
/// paths and for permissions.
fn mentions_windows(content: &str) -> bool {
    let differs = [
        r#""windows""#,
        r#""linux""#,
        r#""unix""#,
        "cfg(windows",
        "cfg(unix",
        "(windows)",
        "(unix)",
        "(windows,",
        "(unix,",
        "not(target_os",
        "os::windows",
        "os::unix",
        "windows::",
        "windows_sys",
        "winresource",
        "wry::",
        "tray_icon",
    ];
    let touches_the_system = [
        "fs::create",
        "fs::remove",
        "fs::rename",
        "fs::write",
        "File::",
        "OpenOptions",
        "NamedTempFile",
        "canonicalize",
        "std::process",
        "keyring",
    ];
    let code = content.split("#[cfg(test)]\nmod tests").next();
    let code = code.unwrap_or(content);
    differs.iter().any(|mention| content.contains(mention))
        || touches_the_system
            .iter()
            .any(|mention| code.contains(mention))
}

/// Whether a pull request that changes this file has to wait for Windows, which takes longer than
/// all of Linux. `content` as for [`needs_macos`]. What this misses fails on main.
pub fn needs_windows(path: &str, content: Option<&str>) -> bool {
    if file_scope(path) != Scope::All {
        return false;
    }
    // The line ends of a checkout, which only Windows has others of.
    if ci_reuse::changes_the_checks(path) || path == ".gitattributes" {
        return true;
    }
    if path.starts_with("assets/") {
        return false;
    }
    if names_windows(path) {
        return true;
    }
    let code = path.rsplit_once('.').is_some_and(|(_, extension)| {
        matches!(extension, "rs" | "toml" | "hlsl" | "rc" | "manifest")
    });
    code && content.is_none_or(mentions_windows)
}

/// GitHub's list of the files of a pull request, where nobody knows whether it names them all.
fn is_incomplete(files: &[String]) -> bool {
    files.is_empty() || files.len() >= PULL_REQUEST_FILE_LIMIT
}

/// The first file that is one of those, or that the list is incomplete, which counts as one.
fn cause(files: &[String], is_one: impl Fn(&str) -> bool) -> Option<&str> {
    if is_incomplete(files) {
        return Some("an incomplete list of files");
    }
    files.iter().map(String::as_str).find(|file| is_one(file))
}

/// Why a pull request has to wait for macOS, if it has to: the first file that needs it. `read`
/// gives a file's content in the merge of the pull request.
pub fn macos_cause(files: &[String], read: impl Fn(&str) -> Option<String>) -> Option<&str> {
    cause(files, |file| needs_macos(file, read(file).as_deref()))
}

/// The same for Windows.
pub fn windows_cause(files: &[String], read: impl Fn(&str) -> Option<String>) -> Option<&str> {
    cause(files, |file| needs_windows(file, read(file).as_deref()))
}

/// Why the bugs have to be planted for a pull request, if they have to: the first file that
/// matters to them.
pub fn planted_bugs_cause<'a>(files: &'a [String], beds: &[Bed]) -> Option<&'a str> {
    cause(files, |file| {
        ci_reuse::changes_the_checks(file) || plant_bugs::concerns(beds, file)
    })
}

/// Why the plugins that ship with Diddy have to be built for a pull request, if they have to: the
/// first file they are built from.
pub fn plugins_cause(files: &[String]) -> Option<&str> {
    cause(files, |file| {
        ci_reuse::changes_the_checks(file) || plugins::is_source(file)
    })
}

/// Whether a pull request has to check the code for iPhone and iPad, by the same rule about its
/// list of files. That check runs on macOS, so it waits for main where [`macos_cause`] finds
/// none.
pub fn checks_ios(files: &[String]) -> bool {
    pull_request_scope(files) >= Scope::Apple
        && (is_incomplete(files)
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
    is_incomplete(files) || files.iter().any(|file| is_dependency_input(file))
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
            checked,
        }) => {
            println!("Reusing the checks of #{number}: its run {run} passed with this very tree.");
            for (system, done) in [("macOS", checked.macos), ("Windows", checked.windows)] {
                if !done {
                    println!("It did not check everything on {system}, so that is done here.");
                }
            }
        }
        Err(reason) => println!("Checking everything: {reason}."),
    }
    answer.ok()
}

/// What a run of `ci.yml` checks.
#[derive(Debug, PartialEq, Eq)]
struct Decision {
    scope: Scope,
    /// The matrix of the OS checks. `rust=false` skips it, and it still gets a list that is one.
    runners: String,
    ios: bool,
    dependencies: bool,
    planted_bugs: bool,
    plugins: bool,
}

/// For a push to main or a dispatched run: everything but what the pull request's run did. The
/// release inputs and cargo-deny run in any case: they are quick, and advisories change without
/// the tree.
fn decide_for_main(reused: Option<&Reused>) -> Decision {
    let Some(Reused { checked, .. }) = reused else {
        return Decision {
            scope: Scope::All,
            runners: Scope::All.runners(true, true),
            ios: true,
            dependencies: true,
            planted_bugs: true,
            plugins: true,
        };
    };
    let left = !checked.macos || !checked.windows;
    Decision {
        scope: if left { Scope::All } else { Scope::Workflows },
        runners: matrix(false, !checked.macos, !checked.windows),
        ios: !checked.macos,
        dependencies: true,
        // The run did them, or no file matters to them, or it would not be reused.
        planted_bugs: false,
        plugins: false,
    }
}

/// For a pull request, and says why. `read` gives a file's content in its merge, `beds` the
/// planted bugs there.
fn decide_for_pull_request(
    files: &[String],
    beds: &[Bed],
    read: impl Fn(&str) -> Option<String>,
) -> Decision {
    let scope = pull_request_scope(files);
    let macos = macos_cause(files, &read);
    let windows = windows_cause(files, &read);
    let planted_bugs = planted_bugs_cause(files, beds);
    let plugins = plugins_cause(files);
    let say = |here: &str, cause: Option<&str>, otherwise: &str| match cause {
        Some(file) => println!("{here} here, because of {file}."),
        None => println!("{otherwise}."),
    };
    if scope >= Scope::Apple {
        let later = "macOS is checked on main, after the merge";
        say("macOS is checked", macos, later);
    }
    if scope == Scope::All {
        let later = "Windows is checked on main, after the merge";
        say("Windows is checked", windows, later);
    }
    if scope >= Scope::Linux {
        let none = "No bugs are planted: no file matters to a spec";
        say("Bugs are planted", planted_bugs, none);
        let none = "The built-in plugins are not built: no file is part of them";
        say("The built-in plugins are built", plugins, none);
    }
    Decision {
        scope,
        runners: scope.runners(macos.is_some(), windows.is_some()),
        ios: macos.is_some() && checks_ios(files),
        dependencies: checks_dependencies(files),
        planted_bugs: planted_bugs.is_some(),
        plugins: plugins.is_some(),
    }
}

/// Reads `GH_REPO` and `PR_NUMBER` (empty for pushes and dispatches; for those also
/// `GITHUB_EVENT_NAME` and `GITHUB_SHA`) and the checkout in the current directory. Writes `scope`,
/// `rust` (format and the OS checks), `dependencies` (release inputs, cargo-deny), `runners` (the
/// matrix of the OS checks: without macOS and Windows for a pull request that can leave them to
/// main, and only those for a push to main whose pull request did), `ios` (the lints of the iOS
/// code), `planted_bugs`, `plugins` and `workflows` (actionlint) to `$GITHUB_OUTPUT`.
pub fn run() -> Result<()> {
    let number = env::var("PR_NUMBER").unwrap_or_default();
    let decision = if number.trim().is_empty() {
        decide_for_main(checked_by_pull_request().as_ref())
    } else {
        let repo = env::var("GH_REPO").context("Missing environment variable GH_REPO")?;
        let files = pull_request_files(&repo, number.trim())?;
        let beds = plant_bugs::beds(Path::new("."))?;
        decide_for_pull_request(&files, &beds, |file| fs::read_to_string(file).ok())
    };
    let scope = decision.scope;
    println!("Checks needed: {}.", scope.name());
    output(&[
        ("scope", scope.name().to_owned()),
        ("rust", (scope >= Scope::Linux).to_string()),
        ("runners", decision.runners),
        ("ios", decision.ios.to_string()),
        ("dependencies", decision.dependencies.to_string()),
        ("planted_bugs", decision.planted_bugs.to_string()),
        ("plugins", decision.plugins.to_string()),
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
        assert_eq!(Scope::Linux.runners(false, false), r#"["ubuntu-latest"]"#);
    }

    #[test]
    fn code_for_phones_alone_needs_no_windows() {
        let phone = [
            "crates/diddy-ios/src/app.rs",
            "vendor/gpui_platform_ios/src/ios.rs",
        ];
        assert_eq!(scope(&phone), Scope::Apple);
        assert!(!Scope::Apple.runners(true, true).contains("windows"));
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
    fn windows_is_waited_for_only_where_a_file_needs_it() {
        let plain = Some("pub fn sort() {}");
        for (path, content) in [
            ("crates/diddy-idle/src/windows.rs", plain),
            ("packaging/windows/diddy.ico", None),
            ("crates/diddy-core/src/a.rs", Some("#[cfg(windows)]")),
            ("crates/diddy-core/src/a.rs", Some("#[cfg(not(unix))]")),
            (
                "crates/diddy-core/src/a.rs",
                Some("#[cfg(any(unix, test))]"),
            ),
            (
                "crates/diddy-ui/src/a.rs",
                Some(r#"#[cfg(any(target_os = "linux", target_os = "freebsd"))]"#),
            ),
            (
                "crates/diddy-ui/src/a.rs",
                Some(r#"#[cfg(not(target_os = "macos"))]"#),
            ),
            ("crates/diddy-core/src/a.rs", Some("fs::rename(from, to)?;")),
            ("crates/diddy-core/src/a.rs", Some("use keyring::Entry;")),
            // Also in the tests at the end.
            (
                "crates/diddy-core/src/a.rs",
                Some("#[cfg(test)]\nmod tests {\n#[cfg(windows)]"),
            ),
            // Deleted: nobody can tell what was in it.
            ("crates/diddy-core/src/gone.rs", None),
            ("Cargo.lock", None),
            ("crates/diddy-ui/Cargo.toml", plain),
            ("rust-toolchain.toml", plain),
            (".cargo/config.toml", plain),
            (".gitattributes", plain),
            (".github/workflows/checks.yml", None),
            ("vendor/ruma-html/src/lib.rs", plain),
        ] {
            assert!(needs_windows(path, content), "{path}: {content:?}");
        }
        for (path, content) in [
            ("crates/diddy-core/src/a.rs", plain),
            // The browser, and the windows of the app.
            (
                "crates/diddy-ui/src/a.rs",
                Some(r#"#[cfg(target_family = "wasm")] fn a() { cx.windows(); }"#),
            ),
            (
                "crates/diddy-ui/src/a.rs",
                Some(r#"#[cfg(target_os = "macos")] fn a() {}"#),
            ),
            (
                "crates/diddy-core/src/a.rs",
                Some("fn a() {}\n#[cfg(test)]\nmod tests {\nfs::write(a, b)"),
            ),
            ("crates/diddy-i18n/locales/de.json", plain),
            ("assets/icons/windows.svg", None),
            // Below the scope that has Windows at all.
            ("README.md", Some("cfg(windows)")),
            ("crates/diddy-ios/src/app.rs", Some("cfg(unix)")),
            ("crates/xtask/src/files.rs", Some("cfg(windows)")),
        ] {
            assert!(!needs_windows(path, content), "{path}: {content:?}");
        }
    }

    #[test]
    fn the_runners_of_a_pull_request() {
        let all = r#"["ubuntu-latest", "macos-26", "windows-latest"]"#;
        assert_eq!(Scope::All.runners(true, true), all);
        assert_eq!(
            Scope::All.runners(false, true),
            r#"["ubuntu-latest", "windows-latest"]"#
        );
        assert_eq!(Scope::All.runners(false, false), r#"["ubuntu-latest"]"#);
        assert_eq!(
            Scope::Apple.runners(true, true),
            r#"["ubuntu-latest", "macos-26"]"#
        );
        assert_eq!(Scope::Linux.runners(true, true), r#"["ubuntu-latest"]"#);
        assert_eq!(Scope::Workflows.runners(true, true), "[]");
    }

    fn decide(files: &[&str], content: &str) -> Decision {
        let files: Vec<_> = files.iter().map(|&file| file.to_owned()).collect();
        decide_for_pull_request(&files, &[], |_| Some(content.to_owned()))
    }

    #[test]
    fn a_pull_request_runs_what_its_files_need() {
        let linux = Decision {
            scope: Scope::All,
            runners: r#"["ubuntu-latest"]"#.to_owned(),
            ios: false,
            dependencies: false,
            planted_bugs: false,
            plugins: false,
        };
        let code = "crates/diddy-ui/src/state.rs";
        assert_eq!(decide(&[code], "fn a() {}"), linux);
        assert_eq!(
            decide(&[code, "crates/diddy-ui/src/a/spec.rs"], "fn a() {}"),
            Decision {
                planted_bugs: true,
                ..linux
            }
        );
        let games = decide(&["crates/diddy-games/src/engine.rs"], "fn a() {}");
        assert!(games.plugins && !games.planted_bugs);
        // The checks themselves, and a list nobody can trust.
        for files in [&["crates/diddy-ui/src/a.rs", "Cargo.lock"][..], &[]] {
            assert_eq!(
                decide(files, "fn a() {}"),
                Decision {
                    dependencies: true,
                    ..decide_for_main(None)
                },
                "{files:?}"
            );
        }
        // Tooling for Linux alone still tries what it may have broken.
        let tooling = decide(&["crates/xtask/src/plugins.rs"], "cfg(windows)");
        assert_eq!(tooling.runners, r#"["ubuntu-latest"]"#);
        assert!(tooling.planted_bugs && tooling.plugins);
    }

    #[test]
    fn main_runs_what_the_pull_request_left_out() {
        let after = |macos, windows| {
            let checked = ci_reuse::Checked {
                macos,
                windows,
                ..Default::default()
            };
            decide_for_main(Some(&Reused {
                number: 7,
                run: 42,
                checked,
            }))
        };
        for (macos, windows, runners) in [
            (false, false, r#"["macos-26", "windows-latest"]"#),
            (false, true, r#"["macos-26"]"#),
            (true, false, r#"["windows-latest"]"#),
        ] {
            let left = after(macos, windows);
            assert_eq!(left.scope, Scope::All);
            assert_eq!(left.runners, runners);
            assert_eq!(left.ios, !macos);
        }
        // `rust=false`: none of the OS checks runs.
        assert_eq!(after(true, true).scope, Scope::Workflows);
        let everything = decide_for_main(None);
        assert_eq!(everything.runners, Scope::All.runners(true, true));
        assert!(everything.ios && everything.planted_bugs && everything.plugins);
    }

    /// `ci.yml` and `checks.yml` say what these are called, and nothing else would notice another
    /// name: the job would do without.
    #[test]
    fn the_workflows_pass_every_decision_on() {
        let ci = include_str!("../../../.github/workflows/ci.yml");
        let checks = include_str!("../../../.github/workflows/checks.yml");
        for name in ["rust", "runners", "ios", "planted_bugs", "plugins"] {
            let taken = format!("      {name}: ${{{{ steps.scope.outputs.{name} }}}}\n");
            assert!(ci.contains(&taken), "{name}");
            assert!(
                ci.contains(&format!("needs.changes.outputs.{name}")),
                "{name}"
            );
            assert!(checks.contains(&format!("\n      {name}:\n")), "{name}");
            assert!(checks.contains(&format!("inputs.{name}")), "{name}");
        }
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
        let windows = |path: &str| {
            let content = fs::read_to_string(format!("{root}/{path}")).expect(path);
            needs_windows(path, Some(&content))
        };
        assert!(windows("crates/diddy-idle/src/lib.rs"));
        // The one file whose mistake only Windows found so far.
        assert!(windows("crates/diddy-core/src/key_export.rs"));
        assert!(!windows("crates/diddy-core/src/polls.rs"));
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
