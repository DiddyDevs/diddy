//! The decisions of the release plan that need no network: whether an automatic run publishes
//! a nightly, and whether the checks of a commit have to run again.

use anyhow::{Result, bail};
use serde::Deserialize;

use crate::version::Channel;

/// Minimum time between two nightlies.
pub const NIGHTLY_GAP_SECS: i64 = 24 * 60 * 60;

/// Events that start an automatic nightly check: the completion of a `ci.yml` run on main
/// (`workflow_run`) and the schedule. Both go through [`nightly_gate`]; a dispatched nightly
/// does not.
pub fn is_automatic_nightly(event: &str) -> bool {
    matches!(event, "workflow_run" | "schedule")
}

pub struct LastNightly {
    pub tag: String,
    /// Unix seconds.
    pub published_at: i64,
}

/// What changed between the last nightly and the candidate commit (GitHub's compare API).
pub struct Comparison {
    /// `ahead`, `identical`, `behind` or `diverged`.
    pub status: String,
    /// The changed files. GitHub lists at most [`COMPARE_FILE_LIMIT`].
    pub files: Vec<String>,
}

/// GitHub's compare API stops listing files here; a list this long may be cut short.
pub const COMPARE_FILE_LIMIT: usize = 300;

/// Files that change nothing in the app or the installers. ci.yml skips the checks for pushes
/// to main that change only these (`paths-ignore`, keep both lists in step), and a nightly needs
/// more than these.
pub fn is_documentation(path: &str) -> bool {
    path.ends_with(".md") || path.starts_with("docs/") || path == "LICENSE"
}

/// Files of this repository that are in no app and no installer: the website, the prototype for
/// browsers, the checks and this tool. main still checks them, but nobody has to install a
/// nightly for them. What builds the installers is not among them.
pub fn is_beside_the_apps(path: &str) -> bool {
    let installers = path.starts_with(".github/workflows/release")
        || path.starts_with(".github/actions/")
        || path.starts_with("crates/xtask/src/notices");
    let beside = [
        ".github/",
        "crates/diddy-browser-server/",
        "crates/diddy-web/",
        "crates/xtask/",
        "packaging/ios/simulator/",
        "scripts/",
        "deny.toml",
        "rustfmt.toml",
    ];
    is_documentation(path)
        || (!installers && beside.iter().any(|start| path.starts_with(start)))
        || matches!(path.rsplit('/').next(), Some("spec.rs" | "bugs.toml"))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Gate {
    pub release: bool,
    pub reason: String,
}

/// Whether an automatic run publishes a nightly: only when `main` moved since the last one by
/// something in the app or its installers, and that one is at least [`NIGHTLY_GAP_SECS`] old.
/// `compare` compares the last nightly's tag with the candidate commit; it is only asked for
/// when the age allows a release.
pub fn nightly_gate(
    last: Option<&LastNightly>,
    now: i64,
    compare: impl FnOnce() -> Result<Comparison>,
) -> Result<Gate> {
    let Some(last) = last else {
        return Ok(Gate {
            release: true,
            reason: "No published nightly yet.".into(),
        });
    };
    let age = now - last.published_at;
    let gap = NIGHTLY_GAP_SECS / 3600;
    if age < NIGHTLY_GAP_SECS {
        let hours = age as f64 / 3600.0;
        return Ok(Gate {
            release: false,
            reason: format!("{} is only {hours:.1} h old (gap: {gap} h).", last.tag),
        });
    }
    let Comparison { status, files } = compare()?;
    Ok(if status != "ahead" {
        Gate {
            release: false,
            reason: format!("No new commits since {} ({status}).", last.tag),
        }
    } else if !files.is_empty()
        && files.len() < COMPARE_FILE_LIMIT
        && files.iter().all(|file| is_beside_the_apps(file))
    {
        Gate {
            release: false,
            reason: format!("Nothing of the apps changed since {}.", last.tag),
        }
    } else {
        Gate {
            release: true,
            reason: format!(
                "New commits since {}, and it is at least {gap} h old.",
                last.tag
            ),
        }
    })
}

/// A `ci.yml` workflow run as the GitHub API reports it.
#[derive(Deserialize)]
pub struct CiRun {
    pub status: String,
    pub conclusion: Option<String>,
    /// The event that started the run (`push`, `workflow_dispatch`, `pull_request`, …).
    pub event: String,
}

impl CiRun {
    /// Whether the run checked exactly its head commit. Pull request runs check the merge of
    /// the head into the base branch instead, so they verify nothing about the commit itself.
    fn checks_its_commit(&self) -> bool {
        matches!(
            self.event.as_str(),
            "push" | "workflow_dispatch" | "merge_group"
        )
    }

    fn conclusion(&self) -> &str {
        self.conclusion.as_deref().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CiState {
    Passed,
    Running,
    Failed,
    None,
}

/// State of the CI runs of one commit: pushes to main and dispatches (a run started by hand).
/// Any successful run counts (a re-run after a flake fixes a red commit); cancelled and skipped
/// runs count as no run.
pub fn ci_state(runs: &[CiRun]) -> CiState {
    let runs = runs.iter().filter(|run| run.checks_its_commit());
    if runs
        .clone()
        .any(|run| run.status == "completed" && run.conclusion() == "success")
    {
        return CiState::Passed;
    }
    if runs.clone().any(|run| run.status != "completed") {
        return CiState::Running;
    }
    let failed = ["failure", "timed_out", "startup_failure", "action_required"];
    if runs
        .into_iter()
        .any(|run| failed.contains(&run.conclusion()))
    {
        return CiState::Failed;
    }
    CiState::None
}

#[derive(Debug, PartialEq, Eq)]
pub struct ChecksDecision {
    pub release: bool,
    /// The commit already passed every check, so the release does not run them again.
    pub verified: bool,
    pub reason: String,
}

/// Whether this release runs the checks itself (`verified: false`) or relies on a CI run that
/// already passed for the same commit, and whether it releases at all:
///
/// - preview: always runs the checks (any branch, nothing to rely on)
/// - stable by dispatch: verified, it promotes a nightly that shipped after every check
/// - nightly and tags: verified when CI passed on the commit, otherwise they run the checks.
///   An automatic nightly instead waits while CI runs (its completion starts the next check)
///   and skips a red commit; a dispatched one refuses it.
pub fn checks_decision(
    channel: Channel,
    event: &str,
    ci: impl FnOnce() -> Result<CiState>,
) -> Result<ChecksDecision> {
    let decision = |release, verified, reason: &str| {
        Ok(ChecksDecision {
            release,
            verified,
            reason: reason.to_owned(),
        })
    };
    if channel == Channel::Preview {
        return decision(true, false, "Previews always run the checks.");
    }
    if channel == Channel::Stable && event == "workflow_dispatch" {
        return decision(true, true, "Promotes a nightly, which passed every check.");
    }
    let state = ci()?;
    let automatic = is_automatic_nightly(event);
    match (channel, state) {
        (_, CiState::Passed) => decision(true, true, "CI passed on this commit; checks skipped."),
        (Channel::Nightly, CiState::Failed) if automatic => {
            decision(false, false, "CI failed on this commit; no nightly.")
        }
        (Channel::Nightly, CiState::Failed) => {
            bail!("CI failed on this commit. Fix main (or re-run CI if it was a flake) first.")
        }
        (Channel::Nightly, CiState::Running) if automatic => decision(
            false,
            false,
            "CI is still running on this commit; its completion starts the next check.",
        ),
        _ => Ok(ChecksDecision {
            release: true,
            verified: false,
            reason: format!("No passed CI run for this commit ({state:?}); running the checks."),
        }),
    }
}

/// Why `release.yml` cannot publish a stable release of the commit `sha`, if it cannot. GitHub
/// refuses the workflow token a new tag or branch at a commit whose workflows differ from
/// main's (403 "Resource not accessible by integration"). Publishing is the last step, so
/// without this the refusal comes after every build. `released` and `main` are the git tree ids
/// of `.github/workflows` in the two commits. A person may push the tag, and a tag that exists
/// needs no permission to create one.
pub fn stable_tag_refusal(released: &str, main: &str, version: &str, sha: &str) -> Option<String> {
    (released != main).then(|| {
        format!(
            "The workflows on main changed since {sha}, and GitHub does not let a workflow tag \
             such a commit. Push the tag yourself, which starts the release: \
             git fetch origin && git tag v{version} {sha} && git push origin v{version}"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3600;

    fn last(age_secs: i64) -> LastNightly {
        LastNightly {
            tag: "v0.1.0-nightly4".into(),
            published_at: 1_000_000 - age_secs,
        }
    }

    fn comparison(status: &str, files: &[&str]) -> Comparison {
        Comparison {
            status: status.to_owned(),
            files: files.iter().map(|file| (*file).to_owned()).collect(),
        }
    }

    fn gate(last: Option<&LastNightly>, status: &str) -> Gate {
        gate_with_files(last, status, &["crates/diddy/src/main.rs"])
    }

    fn gate_with_files(last: Option<&LastNightly>, status: &str, files: &[&str]) -> Gate {
        nightly_gate(last, 1_000_000, || Ok(comparison(status, files))).unwrap()
    }

    #[test]
    fn the_first_nightly_is_always_due() {
        assert!(gate(None, "ahead").release);
    }

    #[test]
    fn a_young_nightly_blocks_without_asking_github() {
        let young = last(NIGHTLY_GAP_SECS - 1);
        let result = nightly_gate(Some(&young), 1_000_000, || panic!("no compare needed"));
        assert!(!result.unwrap().release);
    }

    #[test]
    fn an_old_nightly_needs_new_commits() {
        assert!(gate(Some(&last(NIGHTLY_GAP_SECS)), "ahead").release);
        let old = last(NIGHTLY_GAP_SECS + HOUR);
        assert!(gate(Some(&old), "ahead").release);
        assert!(!gate(Some(&old), "identical").release);
        assert!(!gate(Some(&old), "behind").release);
    }

    #[test]
    fn documentation_alone_makes_no_nightly() {
        let old = last(NIGHTLY_GAP_SECS + HOUR);
        let docs = [
            "README.md",
            "docs/RELEASING.md",
            "crates/diddy-ui/NOTES.md",
            "LICENSE",
        ];
        assert!(!gate_with_files(Some(&old), "ahead", &docs).release);
        let mixed = ["docs/RELEASING.md", "Cargo.lock"];
        assert!(gate_with_files(Some(&old), "ahead", &mixed).release);
        // No file list, or one GitHub may have cut short: assume code changed.
        assert!(gate_with_files(Some(&old), "ahead", &[]).release);
        let many = vec!["docs/page.md"; COMPARE_FILE_LIMIT];
        assert!(gate_with_files(Some(&old), "ahead", &many).release);
    }

    #[test]
    fn what_no_app_contains_makes_no_nightly() {
        let old = last(NIGHTLY_GAP_SECS + HOUR);
        let beside = [
            "crates/diddy-web/src/main.rs",
            "crates/diddy-ui/src/phone_model/nav/spec.rs",
            "crates/xtask/src/claims.rs",
            ".github/workflows/ci.yml",
        ];
        assert!(!gate_with_files(Some(&old), "ahead", &beside).release);
        for part in [
            "Cargo.lock",
            "crates/diddy/src/main.rs",
            "packaging/linux/build-deb.sh",
            ".github/workflows/release-windows.yml",
            ".github/actions/linux-deps/action.yml",
            "crates/xtask/src/notices.rs",
            "flake.nix",
        ] {
            assert!(
                gate_with_files(Some(&old), "ahead", &[beside[0], part]).release,
                "{part}"
            );
        }
    }

    #[test]
    fn documentation_means_markdown_docs_and_the_license() {
        assert!(is_documentation("docs/architecture.md"));
        assert!(is_documentation("docs/images/diagram.svg"));
        assert!(is_documentation("AGENTS.md"));
        assert!(!is_documentation(
            "packaging/linux/app.diddy.Diddy.metainfo.xml"
        ));
        assert!(!is_documentation(".github/workflows/ci.yml"));
        assert!(!is_documentation("crates/docs/src/lib.rs"));
    }

    fn run(status: &str, conclusion: Option<&str>) -> CiRun {
        run_from("push", status, conclusion)
    }

    fn run_from(event: &str, status: &str, conclusion: Option<&str>) -> CiRun {
        CiRun {
            status: status.into(),
            conclusion: conclusion.map(str::to_owned),
            event: event.into(),
        }
    }

    #[test]
    fn ci_state_summarises_the_runs_of_a_commit() {
        assert_eq!(ci_state(&[]), CiState::None);
        assert_eq!(
            ci_state(&[run("completed", Some("success"))]),
            CiState::Passed
        );
        // A re-run that passed beats the red one before it.
        let rerun = [
            run("completed", Some("failure")),
            run("completed", Some("success")),
        ];
        assert_eq!(ci_state(&rerun), CiState::Passed);
        assert_eq!(ci_state(&[run("in_progress", None)]), CiState::Running);
        assert_eq!(
            ci_state(&[run("completed", Some("failure"))]),
            CiState::Failed
        );
        assert_eq!(
            ci_state(&[run("completed", Some("cancelled"))]),
            CiState::None
        );
    }

    #[test]
    fn only_runs_that_checked_the_commit_itself_count() {
        // A dispatched run verifies the commit.
        let dispatched = run_from("workflow_dispatch", "completed", Some("success"));
        assert_eq!(ci_state(&[dispatched]), CiState::Passed);
        // A pull request run checked a merge commit, not this one.
        let pull_request = run_from("pull_request", "completed", Some("success"));
        assert_eq!(ci_state(&[pull_request]), CiState::None);
        let pending_pr = run_from("pull_request", "in_progress", None);
        assert_eq!(
            ci_state(&[pending_pr, run("completed", Some("failure"))]),
            CiState::Failed
        );
    }

    fn decide(channel: Channel, event: &str, state: CiState) -> Result<ChecksDecision> {
        checks_decision(channel, event, || Ok(state))
    }

    #[test]
    fn previews_and_promotions_never_ask_ci() {
        let preview = checks_decision(Channel::Preview, "workflow_dispatch", || panic!("unused"));
        assert_eq!(
            (preview.as_ref().unwrap().release, preview.unwrap().verified),
            (true, false)
        );
        let stable = checks_decision(Channel::Stable, "workflow_dispatch", || panic!("unused"));
        assert_eq!(
            (stable.as_ref().unwrap().release, stable.unwrap().verified),
            (true, true)
        );
    }

    #[test]
    fn a_passed_ci_run_verifies_the_commit() {
        for (channel, event) in [
            (Channel::Nightly, "workflow_run"),
            (Channel::Nightly, "workflow_dispatch"),
            (Channel::Stable, "push"),
        ] {
            let decision = decide(channel, event, CiState::Passed).unwrap();
            assert!(decision.release && decision.verified);
        }
    }

    #[test]
    fn an_automatic_nightly_waits_for_ci_and_skips_red_commits() {
        for event in ["workflow_run", "schedule"] {
            assert!(
                !decide(Channel::Nightly, event, CiState::Running)
                    .unwrap()
                    .release
            );
            assert!(
                !decide(Channel::Nightly, event, CiState::Failed)
                    .unwrap()
                    .release
            );
            let unchecked = decide(Channel::Nightly, event, CiState::None).unwrap();
            assert!(unchecked.release && !unchecked.verified);
        }
    }

    #[test]
    fn a_dispatched_nightly_refuses_a_red_commit_but_runs_the_checks_otherwise() {
        assert!(decide(Channel::Nightly, "workflow_dispatch", CiState::Failed).is_err());
        let running = decide(Channel::Nightly, "workflow_dispatch", CiState::Running).unwrap();
        assert!(running.release && !running.verified);
    }

    #[test]
    fn a_tag_without_a_passed_run_runs_the_checks() {
        let decision = decide(Channel::Stable, "push", CiState::Failed).unwrap();
        assert!(decision.release && !decision.verified);
    }

    #[test]
    fn a_stable_release_needs_the_workflows_of_main() {
        assert_eq!(stable_tag_refusal("a1", "a1", "0.1.0", "c0ffee"), None);
        let refusal = stable_tag_refusal("a1", "b2", "0.1.0", "c0ffee").unwrap();
        assert!(refusal.contains("git tag v0.1.0 c0ffee && git push origin v0.1.0"));
    }
}
