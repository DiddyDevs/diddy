//! Whether a push to main can rely on the checks of its pull request (`cargo xtask ci-scope`).
//!
//! After a squash merge of a branch that had all of main, main has the very tree the pull
//! request's run already checked, though maybe not on macOS or Windows
//! ([`crate::ci_scope::needs_macos`], [`crate::ci_scope::needs_windows`]): then main checks that
//! part. The run may also have left out the planted bugs or the built-in plugins. Main accepts that
//! only if by the same rule none of the pull request's files matters to them, so that they are as
//! the last run found them. [`reusable_run`] is the rule; [`push_facts`] asks GitHub for what it
//! needs. Any doubt checks everything.

use std::{env, path::Path};

use anyhow::{Context, Result};
use serde::{Deserialize, de::DeserializeOwned};

use crate::{
    ci_scope::{
        PULL_REQUEST_FILE_LIMIT, Scope, planted_bugs_cause, plugins_cause, pull_request_files,
        pull_request_scope,
    },
    plan::gh,
    plant_bugs::{SHARED, beds},
};

/// The branch whose pushes `ci.yml` checks.
const MAIN: &str = "main";

/// The jobs of `checks.yml`, as a run of `ci.yml` names them, and the steps in them that a run may
/// leave out.
const MACOS_JOB: &str = "Checks / macos-26";
const IOS_STEP: &str = "Clippy for iOS (macOS)";
const WINDOWS_JOB: &str = "Checks / windows-latest";
const LINUX_JOB: &str = "Checks / ubuntu-latest";
const PLANTED_BUGS_STEP: &str = "Planted bugs (Linux)";
const QUICK_JOB: &str = "Checks / Workflows, format and plugins";
const PLUGINS_STEP: &str = "Built-in plugins";

/// A pull request GitHub lists for a commit.
#[derive(Clone, Deserialize)]
pub struct Pull {
    pub number: u64,
    pub merged: bool,
    pub merge_commit_sha: Option<String>,
    /// The branch it was merged into.
    pub base: String,
    /// The commit its runs checked.
    pub head: String,
}

/// A `ci.yml` run for a pull request.
#[derive(Deserialize)]
pub struct PullRun {
    /// Increases with every new run, so the largest is the newest.
    pub id: u64,
    pub status: String,
    pub conclusion: Option<String>,
}

/// A job of a run, or one of its steps.
#[derive(Deserialize)]
pub struct Job {
    pub name: String,
    pub conclusion: Option<String>,
    #[serde(default)]
    pub steps: Vec<Job>,
}

/// What a run did of the checks it may leave out. Asked of the run itself, not of the rule that
/// picked its jobs. By default nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Checked {
    /// Everything that only macOS can: its own job and, in it, the lints of the code for iOS.
    pub macos: bool,
    pub windows: bool,
    pub planted_bugs: bool,
    pub plugins: bool,
}

impl Checked {
    fn by(jobs: &[Job]) -> Self {
        let passed = |job: &Job| job.conclusion.as_deref() == Some("success");
        let job = |name: &str| jobs.iter().find(|job| job.name == name && passed(job));
        let step = |name: &str, step: &str| {
            job(name).is_some_and(|job| job.steps.iter().any(|s| s.name == step && passed(s)))
        };
        Self {
            macos: step(MACOS_JOB, IOS_STEP),
            windows: job(WINDOWS_JOB).is_some(),
            planted_bugs: step(LINUX_JOB, PLANTED_BUGS_STEP),
            plugins: step(QUICK_JOB, PLUGINS_STEP),
        }
    }
}

/// A pull request's run that need not be repeated.
#[derive(Debug, PartialEq, Eq)]
pub struct Reused {
    pub number: u64,
    pub run: u64,
    /// What the run did. Main still has to do what is missing on macOS and Windows.
    pub checked: Checked,
}

/// What the rule looks at. Every default rejects, so a fact nobody fetched reuses nothing.
#[derive(Default)]
pub struct Facts {
    /// `GITHUB_EVENT_NAME`.
    pub event: String,
    /// The pushed commit.
    pub sha: String,
    pub pulls: Vec<Pull>,
    pub parents: Vec<String>,
    /// How many commits of the first parent the pull request's head lacks.
    pub behind_by: Option<u64>,
    /// The git tree of the pushed commit.
    pub tree: String,
    /// The git tree of the pull request's head.
    pub head_tree: String,
    /// The pull request never had another base than the one it was merged into.
    pub base_kept: bool,
    /// The files of the pull request, a rename with both names.
    pub files: Vec<String>,
    /// The `pull_request` runs of `ci.yml` for the head.
    pub runs: Vec<PullRun>,
    /// What the newest of them did.
    pub checked: Checked,
    /// None of the files matters to the planted bugs ([`planted_bugs_cause`]).
    pub planted_bugs_unaffected: bool,
}

fn newest(runs: &[PullRun]) -> Option<&PullRun> {
    runs.iter().max_by_key(|run| run.id)
}

/// The pull request that was merged into main as `sha`.
fn merged_pull<'a>(pulls: &'a [Pull], sha: &str) -> Option<&'a Pull> {
    pulls.iter().find(|pull| {
        pull.merged && pull.merge_commit_sha.as_deref() == Some(sha) && pull.base == MAIN
    })
}

/// Whether an event of a pull request says that its base changed. A run from before that tested
/// a merge with the other branch, and may have picked its checks from another list of files.
fn moves_base(event: &str) -> bool {
    event.starts_with("base_ref_") || event.starts_with("automatic_base_change")
}

/// Whether a change to this file can change what a run checks, or the caches that only runs on
/// main save. A pull request runs its own workflows and xtask, so its green run says nothing
/// about a change to them.
pub fn changes_the_checks(path: &str) -> bool {
    [".github/", ".cargo/", "vendor/", "crates/xtask/"]
        .iter()
        .any(|start| path.starts_with(start))
        // Main's caches keep these of our crates, as the vendored ones need them.
        || SHARED
            .iter()
            .any(|name| Path::new(path).starts_with(Path::new("crates").join(name)))
        || matches!(
            path.rsplit('/').next(),
            Some(
                "Cargo.lock"
                    | "Cargo.toml"
                    | "rust-toolchain.toml"
                    | "clippy.toml"
                    | "rustfmt.toml"
            )
        )
}

/// The pull request and its run that already checked the pushed tree with everything main would
/// check, but for the systems it says were left out, or why there is none.
pub fn reusable_run(facts: &Facts) -> Result<Reused, String> {
    if facts.event != "push" {
        return Err(format!("this run is a {}, not a push", facts.event));
    }
    let Some(pull) = merged_pull(&facts.pulls, &facts.sha) else {
        return Err("no pull request was merged into main as this commit".to_owned());
    };
    let number = pull.number;
    // With all of main in its head, the merge a run tested was the head's own tree.
    if !matches!(facts.parents.len(), 1 | 2) || facts.behind_by != Some(0) {
        return Err(format!(
            "#{number} did not contain the main it was merged into"
        ));
    }
    if facts.tree.is_empty() || facts.tree != facts.head_tree {
        return Err(format!("the tree differs from the head of #{number}"));
    }
    if !facts.base_kept {
        return Err(format!("the base of #{number} was changed"));
    }
    if facts.files.is_empty() || facts.files.len() >= PULL_REQUEST_FILE_LIMIT {
        return Err(format!("the list of files of #{number} is not complete"));
    }
    if let Some(file) = facts.files.iter().find(|file| changes_the_checks(file)) {
        return Err(format!(
            "#{number} changes {file}, which the checks or their caches depend on"
        ));
    }
    if pull_request_scope(&facts.files) != Scope::All {
        return Err(format!("#{number} did not run every check main runs"));
    }
    match newest(&facts.runs) {
        Some(run) if run.status == "completed" && run.conclusion.as_deref() == Some("success") => {
            if !facts.checked.planted_bugs && !facts.planted_bugs_unaffected {
                return Err(format!("the run of #{number} left out the planted bugs"));
            }
            if !facts.checked.plugins
                && let Some(file) = plugins_cause(&facts.files)
            {
                return Err(format!(
                    "the run of #{number} left out the plugins, which {file} is part of"
                ));
            }
            Ok(Reused {
                number,
                run: run.id,
                checked: facts.checked,
            })
        }
        Some(run) => Err(format!(
            "the newest run of #{number} ({}) has not passed",
            run.id
        )),
        None => Err(format!("#{number} has no run for its head")),
    }
}

fn api<T: DeserializeOwned>(path: &str, jq: &str) -> Result<T> {
    let json = gh(&["api", path, "--jq", jq])?;
    serde_json::from_str(&json).with_context(|| format!("Unexpected answer of {path}"))
}

#[derive(Deserialize)]
struct Commit {
    tree: String,
    parents: Vec<String>,
}

fn commit(repo: &str, sha: &str) -> Result<Commit> {
    api(
        &format!("repos/{repo}/git/commits/{sha}"),
        "{tree: .tree.sha, parents: [.parents[].sha]}",
    )
}

/// Reads `GH_REPO`, `GITHUB_SHA` and the checkout in the current directory and asks GitHub for what [`reusable_run`] looks at. Stops
/// early where the answer is clear already.
pub fn push_facts(event: String) -> Result<Facts> {
    let mut facts = Facts {
        event,
        ..Facts::default()
    };
    if facts.event != "push" {
        return Ok(facts);
    }
    let var = |name: &str| env::var(name).with_context(|| format!("Missing {name}"));
    let repo = var("GH_REPO")?;
    facts.sha = var("GITHUB_SHA")?;
    facts.pulls = api(
        &format!("repos/{repo}/commits/{}/pulls", facts.sha),
        "[.[] | {number, merged: (.merged_at != null), merge_commit_sha, base: .base.ref, \
         head: .head.sha}]",
    )?;
    let Some(pull) = merged_pull(&facts.pulls, &facts.sha).cloned() else {
        return Ok(facts);
    };
    let pushed = commit(&repo, &facts.sha)?;
    (facts.tree, facts.parents) = (pushed.tree, pushed.parents);
    let Some(parent) = facts.parents.first() else {
        return Ok(facts);
    };
    facts.behind_by = Some(api(
        &format!("repos/{repo}/compare/{parent}...{}", pull.head),
        ".behind_by",
    )?);
    facts.head_tree = commit(&repo, &pull.head)?.tree;
    let events = gh(&[
        "api",
        "--paginate",
        &format!("repos/{repo}/issues/{}/events?per_page=100", pull.number),
        "--jq",
        ".[].event",
    ])?;
    facts.base_kept = !events.lines().any(moves_base);
    facts.files = pull_request_files(&repo, &pull.number.to_string())?;
    facts.planted_bugs_unaffected =
        planted_bugs_cause(&facts.files, &beds(Path::new("."))?).is_none();
    facts.runs = api(
        &format!(
            "repos/{repo}/actions/workflows/ci.yml/runs?head_sha={}&event=pull_request&per_page=100",
            pull.head
        ),
        "[.workflow_runs[] | {id, status, conclusion}]",
    )?;
    if let Some(run) = newest(&facts.runs) {
        let jobs: Vec<Job> = api(
            &format!("repos/{repo}/actions/runs/{}/jobs?per_page=100", run.id),
            "[.jobs[] | {name, conclusion, steps: [.steps[]? | {name, conclusion}]}]",
        )?;
        facts.checked = Checked::by(&jobs);
    }
    Ok(facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: u64, status: &str, conclusion: Option<&str>) -> PullRun {
        PullRun {
            id,
            status: status.to_owned(),
            conclusion: conclusion.map(str::to_owned),
        }
    }

    /// A squash merge of a pull request that had all of main and passed every check.
    fn good() -> Facts {
        Facts {
            event: "push".to_owned(),
            sha: "merged".to_owned(),
            pulls: vec![Pull {
                number: 7,
                merged: true,
                merge_commit_sha: Some("merged".to_owned()),
                base: "main".to_owned(),
                head: "head".to_owned(),
            }],
            parents: vec!["old".to_owned()],
            behind_by: Some(0),
            tree: "tree".to_owned(),
            head_tree: "tree".to_owned(),
            base_kept: true,
            files: vec!["crates/diddy-ui/src/lib.rs".to_owned()],
            runs: vec![run(42, "completed", Some("success"))],
            checked: ALL,
            planted_bugs_unaffected: false,
        }
    }

    const ALL: Checked = Checked {
        macos: true,
        windows: true,
        planted_bugs: true,
        plugins: true,
    };

    fn reused(checked: Checked) -> Result<Reused, String> {
        Ok(Reused {
            number: 7,
            run: 42,
            checked,
        })
    }

    /// Why the good push is checked again after `change`.
    fn refusal(change: impl FnOnce(&mut Facts)) -> String {
        let mut facts = good();
        change(&mut facts);
        reusable_run(&facts).expect_err("reused")
    }

    #[test]
    fn a_passed_run_of_the_same_tree_is_reused() {
        assert_eq!(reusable_run(&good()), reused(ALL));
        // A merge commit whose first parent is the old main.
        let mut merge = good();
        merge.parents.push("head".to_owned());
        assert_eq!(reusable_run(&merge), reused(ALL));
    }

    #[test]
    fn what_the_run_left_out_on_macos_and_windows_is_left_to_main() {
        for (macos, windows) in [(false, true), (true, false), (false, false)] {
            let checked = Checked {
                macos,
                windows,
                ..ALL
            };
            let mut facts = good();
            facts.checked = checked;
            assert_eq!(reusable_run(&facts), reused(checked));
        }
    }

    #[test]
    fn left_out_planted_bugs_count_only_where_no_file_matters_to_them() {
        let without = |facts: &mut Facts| facts.checked.planted_bugs = false;
        assert!(refusal(without).contains("planted bugs"));
        let mut facts = good();
        without(&mut facts);
        facts.planted_bugs_unaffected = true;
        assert!(reusable_run(&facts).is_ok());
        // Nobody asked: neither done nor unaffected.
        assert_eq!(Facts::default().checked, Checked::default());
        assert!(!Facts::default().planted_bugs_unaffected);
    }

    #[test]
    fn left_out_plugins_count_only_where_no_file_is_part_of_them() {
        let mut facts = good();
        facts.checked.plugins = false;
        assert!(reusable_run(&facts).is_ok());
        for file in [
            "crates/diddy-games/src/engine.rs",
            "assets/plugins/games.wasm",
        ] {
            facts.files = vec!["crates/diddy-ui/src/lib.rs".to_owned(), file.to_owned()];
            assert!(reusable_run(&facts).unwrap_err().contains(file));
        }
        facts.checked.plugins = true;
        assert!(reusable_run(&facts).is_ok());
    }

    #[test]
    fn what_a_run_did_is_read_from_its_jobs_and_their_steps() {
        let job = |name: &str, conclusion: &str, steps| Job {
            name: name.to_owned(),
            conclusion: Some(conclusion.to_owned()),
            steps,
        };
        let with = |name: &str, conclusion: &str, step: &str, result: &str| {
            Checked::by(&[job(name, conclusion, vec![job(step, result, Vec::new())])])
        };
        let nothing = Checked::default();
        for (name, step, done) in [
            (
                MACOS_JOB,
                IOS_STEP,
                Checked {
                    macos: true,
                    ..nothing
                },
            ),
            (
                LINUX_JOB,
                PLANTED_BUGS_STEP,
                Checked {
                    planted_bugs: true,
                    ..nothing
                },
            ),
            (
                QUICK_JOB,
                PLUGINS_STEP,
                Checked {
                    plugins: true,
                    ..nothing
                },
            ),
        ] {
            assert_eq!(with(name, "success", step, "success"), done);
            assert_eq!(with(name, "success", step, "skipped"), nothing);
            assert_eq!(with(name, "failure", step, "success"), nothing);
            assert_eq!(with(name, "success", "Tests", "success"), nothing);
            // The step of another job.
            assert_eq!(with("Checks / other", "success", step, "success"), nothing);
        }
        let windows = |conclusion| Checked::by(&[job(WINDOWS_JOB, conclusion, Vec::new())]);
        assert!(windows("success").windows);
        for conclusion in ["failure", "skipped", "cancelled", "abandoned"] {
            assert_eq!(windows(conclusion), nothing, "{conclusion}");
        }
        assert_eq!(Checked::by(&[]), nothing);
    }

    #[test]
    fn the_names_of_the_jobs_and_steps_are_those_of_the_workflow() {
        let checks = include_str!("../../../.github/workflows/checks.yml");
        for step in [IOS_STEP, PLANTED_BUGS_STEP, PLUGINS_STEP] {
            assert!(checks.contains(&format!("- name: {step}\n")), "{step}");
        }
        let name = |job: &'static str| job.strip_prefix("Checks / ").unwrap();
        assert!(checks.contains(&format!("    name: {}\n", name(QUICK_JOB))));
        assert!(checks.contains("    name: ${{ matrix.os }}\n"));
        for job in [MACOS_JOB, WINDOWS_JOB, LINUX_JOB] {
            let runner = format!("\"{}\"", name(job));
            assert!(Scope::All.runners(true, true).contains(&runner), "{job}");
        }
        let ci = include_str!("../../../.github/workflows/ci.yml");
        assert!(ci.contains("name: Checks\n"));
    }

    #[test]
    fn only_a_push_reuses_a_run() {
        for event in ["workflow_dispatch", "pull_request", ""] {
            assert!(refusal(|f| f.event = event.to_owned()).contains("not a push"));
        }
    }

    #[test]
    fn the_commit_has_to_be_the_merge_of_a_pull_request_into_main() {
        for reason in [
            refusal(|f| f.pulls.clear()),
            refusal(|f| f.pulls[0].merged = false),
            refusal(|f| f.pulls[0].merge_commit_sha = Some("other".to_owned())),
            refusal(|f| f.pulls[0].merge_commit_sha = None),
            refusal(|f| f.pulls[0].base = "feature".to_owned()),
        ] {
            assert!(reason.contains("no pull request"), "{reason}");
        }
    }

    #[test]
    fn the_head_has_to_contain_the_old_main() {
        for reason in [
            refusal(|f| f.behind_by = Some(1)),
            refusal(|f| f.behind_by = None),
            refusal(|f| f.parents.clear()),
            refusal(|f| f.parents = vec!["old".to_owned(); 3]),
        ] {
            assert!(reason.contains("did not contain"), "{reason}");
        }
    }

    #[test]
    fn the_trees_have_to_be_equal() {
        assert!(refusal(|f| f.head_tree = "other".to_owned()).contains("tree differs"));
        assert!(refusal(|f| (f.tree, f.head_tree) = Default::default()).contains("tree differs"));
    }

    #[test]
    fn a_pull_request_that_changed_its_base_is_checked_again() {
        assert!(refusal(|f| f.base_kept = false).contains("base"));
        assert!(moves_base("base_ref_changed"));
        assert!(moves_base("automatic_base_change_succeeded"));
        assert!(!moves_base("head_ref_force_pushed"));
        assert!(!moves_base("merged"));
    }

    #[test]
    fn the_pull_request_has_to_have_run_every_check() {
        assert!(refusal(|f| f.files.clear()).contains("not complete"));
        let many = vec!["crates/diddy-ui/src/lib.rs".to_owned(); PULL_REQUEST_FILE_LIMIT];
        assert!(refusal(|f| f.files = many).contains("not complete"));
        // Documentation and Linux alone.
        for file in ["README.md", "packaging/linux/build-deb.sh"] {
            let reason = refusal(|f| f.files = vec![file.to_owned()]);
            assert!(reason.contains("every check"), "{file}: {reason}");
        }
    }

    #[test]
    fn a_change_to_the_checks_or_their_caches_is_checked_again() {
        for file in [
            ".github/workflows/ci.yml",
            ".github/scripts/rust_cache.py",
            ".cargo/config.toml",
            "vendor/ruma-html/src/lib.rs",
            "crates/diddy-to-device/src/lib.rs",
            "crates/xtask/src/ci_scope.rs",
            "Cargo.lock",
            "Cargo.toml",
            "crates/diddy-ui/Cargo.toml",
            "rust-toolchain.toml",
            "clippy.toml",
            "rustfmt.toml",
        ] {
            let reason = refusal(|f| f.files.push(file.to_owned()));
            assert!(reason.contains(file), "{file}: {reason}");
        }
        assert!(!changes_the_checks("crates/diddy-ui/src/lib.rs"));
        assert!(!changes_the_checks("crates/xtaskish/src/lib.rs"));
    }

    #[test]
    fn the_newest_run_has_to_have_passed() {
        assert!(refusal(|f| f.runs.clear()).contains("no run"));
        for (status, conclusion) in [
            ("in_progress", None),
            ("completed", Some("failure")),
            ("completed", Some("cancelled")),
            ("completed", Some("skipped")),
        ] {
            // The older run passed, the newest one counts.
            let reason = refusal(|f| f.runs.push(run(43, status, conclusion)));
            assert!(reason.contains("(43) has not passed"), "{reason}");
        }
    }
}
