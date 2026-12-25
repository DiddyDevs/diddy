//! Whether a push to main can rely on the checks of its pull request (`cargo xtask ci-scope`).
//!
//! After a squash merge of a branch that had all of main, main has the very tree the pull
//! request's run already checked. [`reusable_run`] is the rule; [`push_facts`] asks GitHub for
//! what it needs. Any doubt checks everything.

use std::{env, path::Path};

use anyhow::{Context, Result};
use serde::{Deserialize, de::DeserializeOwned};

use crate::{
    ci_scope::{
        PULL_REQUEST_FILE_LIMIT, Scope, checks_ios, pull_request_files, pull_request_scope,
    },
    plan::gh,
    plant_bugs::SHARED,
};

/// The branch whose pushes `ci.yml` checks.
const MAIN: &str = "main";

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
fn changes_the_checks(path: &str) -> bool {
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
/// check, or why there is none.
pub fn reusable_run(facts: &Facts) -> Result<(u64, u64), String> {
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
    if pull_request_scope(&facts.files) != Scope::All || !checks_ios(&facts.files) {
        return Err(format!("#{number} did not run every check main runs"));
    }
    match facts.runs.iter().max_by_key(|run| run.id) {
        Some(run) if run.status == "completed" && run.conclusion.as_deref() == Some("success") => {
            Ok((number, run.id))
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

/// Reads `GH_REPO` and `GITHUB_SHA` and asks GitHub for what [`reusable_run`] looks at. Stops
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
    facts.runs = api(
        &format!(
            "repos/{repo}/actions/workflows/ci.yml/runs?head_sha={}&event=pull_request&per_page=100",
            pull.head
        ),
        "[.workflow_runs[] | {id, status, conclusion}]",
    )?;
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
        }
    }

    /// Why the good push is checked again after `change`.
    fn refusal(change: impl FnOnce(&mut Facts)) -> String {
        let mut facts = good();
        change(&mut facts);
        reusable_run(&facts).expect_err("reused")
    }

    #[test]
    fn a_passed_run_of_the_same_tree_is_reused() {
        assert_eq!(reusable_run(&good()), Ok((7, 42)));
        // A merge commit whose first parent is the old main.
        let mut merge = good();
        merge.parents.push("head".to_owned());
        assert_eq!(reusable_run(&merge), Ok((7, 42)));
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
        // Documentation, Linux alone, and the desktop app without the one for iOS.
        for file in [
            "README.md",
            "packaging/linux/build-deb.sh",
            "crates/diddy/src/main.rs",
        ] {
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
