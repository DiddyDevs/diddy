//! `cargo xtask retry`: re-runs the failed jobs of a CI or release run when GitHub, not the
//! build, made it fail (`.github/workflows/retry.yml` calls it).
//!
//! GitHub's hosted runners are sometimes short, macOS arm64 ones most of all: a job then waits
//! 15 minutes and is cancelled ("The job was not acquired by Runner of type hosted even after
//! multiple attempts"), and the whole run with it, although every other job passed. Re-running
//! the failed jobs keeps those. A real failure (a compile error, a timeout) is never re-run: it
//! would only fail again.

use std::env;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::plan::{gh, output};

/// `ci.yml`'s summary job, the one required check: it fails whenever another job did, so its
/// failure is never one of its own.
pub const SUMMARY_JOB: &str = "CI passed";

/// The first run and at most two re-runs.
pub const MAX_ATTEMPTS: u32 = 3;

/// What GitHub writes on a job that failed for want of a runner, or because it lost its runner.
const INFRASTRUCTURE_FAILURES: [&str; 4] = [
    "not acquired by runner",
    "lost communication with the server",
    "runner has received a shutdown signal",
    "failed to resolve action download info",
];

/// Whether an annotation of a job says that GitHub's infrastructure failed it.
pub fn is_infrastructure_failure(message: &str) -> bool {
    let message = message.to_lowercase();
    INFRASTRUCTURE_FAILURES
        .iter()
        .any(|pattern| message.contains(pattern))
}

/// A job of one attempt of a workflow run, with the messages of its annotations.
pub struct Job {
    pub name: String,
    pub conclusion: Option<String>,
    pub annotations: Vec<String>,
}

impl Job {
    fn conclusion(&self) -> &str {
        self.conclusion.as_deref().unwrap_or_default()
    }

    /// Names what passes, not what fails: GitHub has more conclusions than it documents.
    fn did_not_pass(&self) -> bool {
        !matches!(self.conclusion(), "success" | "skipped" | "neutral")
    }

    fn infrastructure_failed(&self) -> bool {
        self.did_not_pass()
            && self
                .annotations
                .iter()
                .any(|message| is_infrastructure_failure(message))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Retry {
    pub retry: bool,
    pub reason: String,
}

/// Whether to re-run the failed jobs of a failed run, given its attempt number (1 for the first
/// run) and the jobs of that attempt: only when at least one job failed for want of a runner and
/// no job failed on its own. Jobs cancelled without such a message are the collateral of the
/// failure (a cancelled matrix sibling) and are re-run with it.
pub fn retry_decision(attempt: u32, jobs: &[Job]) -> Retry {
    let decision = |retry, reason: String| Retry { retry, reason };
    let infrastructure: Vec<&str> = jobs
        .iter()
        .filter(|job| job.infrastructure_failed())
        .map(|job| job.name.as_str())
        .collect();
    if infrastructure.is_empty() {
        return decision(false, "No job failed for want of a runner.".into());
    }
    let own: Vec<&str> = jobs
        .iter()
        .filter(|job| job.did_not_pass() && job.conclusion() != "cancelled")
        .filter(|job| !job.infrastructure_failed() && job.name != SUMMARY_JOB)
        .map(|job| job.name.as_str())
        .collect();
    if !own.is_empty() {
        return decision(
            false,
            format!(
                "Failed on their own, a re-run would not help: {}.",
                own.join(", ")
            ),
        );
    }
    if attempt >= MAX_ATTEMPTS {
        return decision(
            false,
            format!(
                "Attempt {attempt} of {MAX_ATTEMPTS}; still no runner for: {}.",
                infrastructure.join(", ")
            ),
        );
    }
    decision(
        true,
        format!(
            "No runner for: {}. Re-running the failed jobs (attempt {} of {MAX_ATTEMPTS}).",
            infrastructure.join(", "),
            attempt + 1
        ),
    )
}

#[derive(Deserialize)]
struct ApiJob {
    id: u64,
    name: String,
    conclusion: Option<String>,
}

#[derive(Deserialize)]
struct Annotation {
    message: String,
}

/// Reads `GH_REPO`, `RUN_ID` and `RUN_ATTEMPT`, decides, and re-runs the failed jobs if the
/// decision says so. Writes `retry=` to `$GITHUB_OUTPUT`.
pub fn run() -> Result<()> {
    let var = |name: &str| env::var(name).with_context(|| format!("Missing {name}"));
    let repo = var("GH_REPO")?;
    let run_id = var("RUN_ID")?;
    let attempt: u32 = var("RUN_ATTEMPT")?
        .parse()
        .context("RUN_ATTEMPT is no number")?;

    let listing = gh(&[
        "api",
        "--paginate",
        &format!("repos/{repo}/actions/runs/{run_id}/attempts/{attempt}/jobs"),
        "--jq",
        ".jobs[] | {id, name, conclusion}",
    ])?;
    let mut jobs = Vec::new();
    for line in listing.lines().filter(|line| !line.trim().is_empty()) {
        let ApiJob {
            id,
            name,
            conclusion,
        } = serde_json::from_str(line).with_context(|| format!("Unexpected job: {line}"))?;
        let mut job = Job {
            name,
            conclusion,
            annotations: Vec::new(),
        };
        // A job's id is the id of its check run, which holds the annotations.
        if job.did_not_pass() {
            let json = gh(&["api", &format!("repos/{repo}/check-runs/{id}/annotations")])?;
            let annotations: Vec<Annotation> = serde_json::from_str(&json)?;
            job.annotations = annotations.into_iter().map(|a| a.message).collect();
        }
        jobs.push(job);
    }

    let decision = retry_decision(attempt, &jobs);
    println!("{}", decision.reason);
    if decision.retry {
        gh(&["run", "rerun", &run_id, "--failed", "--repo", &repo])?;
    }
    output(&[("retry", decision.retry.to_string())])
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_RUNNER: &str =
        "The job was not acquired by Runner of type hosted even after multiple attempts";

    fn job(name: &str, conclusion: &str, annotations: &[&str]) -> Job {
        Job {
            name: name.into(),
            conclusion: Some(conclusion.into()),
            annotations: annotations.iter().map(|&a| a.to_owned()).collect(),
        }
    }

    #[test]
    fn recognises_githubs_infrastructure_messages() {
        assert!(is_infrastructure_failure(NO_RUNNER));
        assert!(is_infrastructure_failure(
            "The hosted runner: GitHub Actions 1000 lost communication with the server."
        ));
        assert!(is_infrastructure_failure(
            "The runner has received a shutdown signal. This can happen when the runner \
             service is stopped, or a manually started runner is canceled."
        ));
        assert!(!is_infrastructure_failure(
            "Process completed with exit code 101."
        ));
        assert!(!is_infrastructure_failure(
            "The job has exceeded the maximum execution time of 1h30m0s"
        ));
        assert!(!is_infrastructure_failure("The operation was canceled."));
    }

    #[test]
    fn retries_a_job_without_a_runner_and_its_cancelled_sibling() {
        // Run 48630845270: both macOS binaries cancelled, everything else built.
        let jobs = [
            job("Linux / .deb, .rpm and AppImage", "success", &[]),
            job("macOS / aarch64-apple-darwin", "cancelled", &[NO_RUNNER]),
            job(
                "macOS / x86_64-apple-darwin",
                "cancelled",
                &["The operation was canceled."],
            ),
            job("macOS / .dmg (arm64)", "skipped", &[]),
            job("Publish GitHub release", "skipped", &[]),
        ];
        let decision = retry_decision(1, &jobs);
        assert!(decision.retry);
        assert_eq!(
            decision.reason,
            "No runner for: macOS / aarch64-apple-darwin. Re-running the failed jobs \
             (attempt 2 of 3)."
        );
    }

    #[test]
    fn the_summary_job_failing_with_a_job_without_a_runner_is_retried() {
        let jobs = [
            job("Changes", "success", &[]),
            job("Checks / macos-latest", "cancelled", &[NO_RUNNER]),
            job("Checks / ubuntu-latest", "success", &[]),
            job(
                SUMMARY_JOB,
                "failure",
                &["Process completed with exit code 1."],
            ),
        ];
        assert!(retry_decision(1, &jobs).retry);
        // A real failure next to it still stops the retry.
        let real = [
            job("Checks / macos-latest", "cancelled", &[NO_RUNNER]),
            job(
                "Checks / fmt",
                "failure",
                &["Process completed with exit code 1."],
            ),
            job(
                SUMMARY_JOB,
                "failure",
                &["Process completed with exit code 1."],
            ),
        ];
        assert!(!retry_decision(1, &real).retry);
    }

    #[test]
    fn an_abandoned_job_did_not_pass() {
        // Run 50958458614: `needs` called the macOS job without a runner `abandoned`.
        let no_runner = job("Checks / macos-latest", "abandoned", &[NO_RUNNER]);
        let summary = job(SUMMARY_JOB, "failure", &[]);
        assert!(retry_decision(1, &[no_runner, summary]).retry);
        // Without the runner message a conclusion nobody knows may be a failure of its own.
        let unknown = [
            job("Checks / macos-latest", "cancelled", &[NO_RUNNER]),
            job("Checks / windows-latest", "abandoned", &[]),
        ];
        assert!(!retry_decision(1, &unknown).retry);
    }

    #[test]
    fn never_retries_a_build_that_failed_on_its_own() {
        let jobs = [
            job("macOS / aarch64-apple-darwin", "cancelled", &[NO_RUNNER]),
            job(
                "Windows / Installer",
                "failure",
                &["Process completed with exit code 101."],
            ),
        ];
        let decision = retry_decision(1, &jobs);
        assert!(!decision.retry);
        assert_eq!(
            decision.reason,
            "Failed on their own, a re-run would not help: Windows / Installer."
        );
    }

    #[test]
    fn never_retries_without_an_infrastructure_failure() {
        let timeout = job(
            "Linux / .deb, .rpm and AppImage",
            "failure",
            &["The job has exceeded the maximum execution time of 1h30m0s"],
        );
        assert!(!retry_decision(1, &[timeout]).retry);
        let cancelled = job("macOS / .dmg (arm64)", "cancelled", &[]);
        assert!(!retry_decision(1, &[cancelled]).retry);
        assert!(!retry_decision(1, &[]).retry);
    }

    #[test]
    fn a_successful_job_with_a_stale_message_does_not_count() {
        let jobs = [job("Windows / Installer", "success", &[NO_RUNNER])];
        assert!(!retry_decision(1, &jobs).retry);
    }

    #[test]
    fn gives_up_after_the_last_attempt() {
        let jobs = [job("macOS / .dmg (arm64)", "cancelled", &[NO_RUNNER])];
        assert!(retry_decision(MAX_ATTEMPTS - 1, &jobs).retry);
        let decision = retry_decision(MAX_ATTEMPTS, &jobs);
        assert!(!decision.retry);
        assert_eq!(
            decision.reason,
            "Attempt 3 of 3; still no runner for: macOS / .dmg (arm64)."
        );
    }
}
