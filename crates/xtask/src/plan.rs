//! `cargo xtask plan`: decides what a run of `release.yml` releases.
//!
//! The decision itself lives in [`crate::gate`] and [`crate::version`]; this module reads the
//! workflow's environment and asks GitHub (through the `gh` CLI) for releases and CI runs.

use std::{
    env, fs,
    io::Write as _,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::{
    files,
    gate::{
        CiRun, Comparison, LastNightly, checks_decision, ci_state, is_automatic_nightly,
        nightly_gate, stable_tag_refusal,
    },
    ios, time,
    version::{
        Channel, channel_of_tag, is_plain_release, next_nightly_number, next_patch,
        nightly_target_version, nightly_version, parse, preview_version, previous_tag,
        release_name, stable_version,
    },
};

pub(crate) fn var(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .with_context(|| format!("Missing environment variable {name}"))
}

fn optional_var(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Prints `key=value` lines and appends them to `$GITHUB_OUTPUT`.
pub fn output(values: &[(&str, String)]) -> Result<()> {
    let lines: String = values
        .iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect();
    print!("{lines}");
    if let Some(path) = optional_var("GITHUB_OUTPUT") {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        file.write_all(lines.as_bytes())?;
    }
    Ok(())
}

fn notice(message: &str) {
    if env::var_os("GITHUB_ACTIONS").is_some() {
        println!("::notice::{message}");
    } else {
        println!("{message}");
    }
}

pub(crate) fn gh(args: &[&str]) -> Result<String> {
    let result = Command::new("gh")
        .args(args)
        .output()
        .context("Cannot run the gh CLI")?;
    if !result.status.success() {
        bail!(
            "gh {} failed: {}{}",
            args.join(" "),
            String::from_utf8_lossy(&result.stderr),
            String::from_utf8_lossy(&result.stdout)
        );
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    tag_name: String,
    published_at: String,
}

/// Published (non-draft) releases. Drafts have no git tag yet.
fn published_releases() -> Result<Vec<Release>> {
    let json = gh(&[
        "release",
        "list",
        "--exclude-drafts",
        "--limit",
        "500",
        "--json",
        "tagName,publishedAt",
    ])?;
    Ok(serde_json::from_str(&json)?)
}

/// The newest published release that has the app for iPhone and iPad. Looks at the last ones
/// only: without it, the app is built, which is never wrong.
fn last_ios_release(repo: &str) -> Result<Option<String>> {
    let tags = gh(&[
        "api",
        &format!("repos/{repo}/releases?per_page=100"),
        "--jq",
        &format!(
            "[.[] | select(.draft | not) | select(any(.assets[]; .name | endswith(\"{}\")))] \
             | sort_by(.published_at) | last | .tag_name // empty",
            ios::ASSET
        ),
    ])?;
    Ok((!tags.is_empty()).then_some(tags))
}

fn latest_nightly(releases: &[Release]) -> Result<Option<LastNightly>> {
    let mut newest: Option<LastNightly> = None;
    for release in releases
        .iter()
        .filter(|r| channel_of_tag(&r.tag_name) == Some(Channel::Nightly))
    {
        let published_at = time::parse_utc_timestamp(&release.published_at)?;
        if newest
            .as_ref()
            .is_none_or(|n| published_at > n.published_at)
        {
            newest = Some(LastNightly {
                tag: release.tag_name.clone(),
                published_at,
            });
        }
    }
    Ok(newest)
}

#[derive(Deserialize)]
struct CompareResponse {
    status: String,
    files: Vec<String>,
}

/// GitHub's comparison of `base...head`: the status and the changed files.
fn compare(repo: &str, base: &str, head: &str) -> Result<Comparison> {
    let json = gh(&[
        "api",
        &format!("repos/{repo}/compare/{base}...{head}"),
        "--jq",
        "{status, files: [.files // [] | .[].filename]}",
    ])?;
    let CompareResponse { status, files } = serde_json::from_str(&json)?;
    Ok(Comparison { status, files })
}

/// The `ci.yml` runs of one commit, of every event (`ci_state` picks the ones that count).
fn ci_runs(repo: &str, sha: &str) -> Result<Vec<CiRun>> {
    let path = format!("repos/{repo}/actions/workflows/ci.yml/runs?head_sha={sha}&per_page=50");
    let json = gh(&[
        "api",
        &path,
        "--jq",
        "[.workflow_runs[] | {status, conclusion, event}]",
    ])?;
    Ok(serde_json::from_str(&json)?)
}

fn assert_on_default_branch(repo: &str, sha: &str, branch: &str) -> Result<()> {
    let status = compare(repo, sha, branch)?.status;
    if status != "ahead" && status != "identical" {
        bail!("Commit {sha} is not contained in {branch} ({status}).");
    }
    Ok(())
}

/// The git tree id of `.github/workflows` in a commit: equal ids, equal workflows.
fn workflows_tree(repo: &str, sha: &str) -> Result<String> {
    let tree = gh(&[
        "api",
        &format!("repos/{repo}/contents/.github?ref={sha}"),
        "--jq",
        r#".[] | select(.name == "workflows") | .sha"#,
    ])?;
    if tree.is_empty() {
        bail!("Commit {sha} has no .github/workflows.");
    }
    Ok(tree)
}

pub fn run() -> Result<()> {
    let event = var("GITHUB_EVENT_NAME")?;
    let repo = var("GITHUB_REPOSITORY")?;
    let sha = var("GITHUB_SHA")?;
    let default_branch = var("DEFAULT_BRANCH")?;
    let run_number: u64 = var("GITHUB_RUN_NUMBER")?
        .parse()
        .context("Invalid GITHUB_RUN_NUMBER")?;

    let channel = if is_automatic_nightly(&event) {
        Channel::Nightly
    } else if event == "workflow_dispatch" {
        Channel::parse(&optional_var("INPUT_CHANNEL").unwrap_or_else(|| "preview".into()))?
    } else {
        Channel::Stable
    };

    if event == "workflow_dispatch" && channel != Channel::Preview {
        let git_ref = var("GITHUB_REF")?;
        if git_ref != format!("refs/heads/{default_branch}") {
            bail!(
                "{channel} releases must be dispatched from {default_branch} (selected {git_ref}). \
                 Use the preview channel for branch builds."
            );
        }
    }
    if channel == Channel::Nightly {
        assert_on_default_branch(&repo, &sha, &default_branch)?;
    }

    let releases = published_releases()?;
    let tags: Vec<String> = releases.iter().map(|r| r.tag_name.clone()).collect();
    let mut git_ref = sha.clone();

    if is_automatic_nightly(&event) {
        let last = latest_nightly(&releases)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        let gate = nightly_gate(last.as_ref(), now, || {
            compare(
                &repo,
                &last.as_ref().map(|l| l.tag.clone()).unwrap_or_default(),
                &sha,
            )
        })?;
        notice(&gate.reason);
        if !gate.release {
            return output(&[("release", "false".into())]);
        }
    }

    let version = if channel == Channel::Stable {
        let version = if event == "workflow_dispatch" {
            // Stable ships what nightly users already ran: the commit of the latest nightly.
            let nightly = latest_nightly(&releases)?
                .context("No published nightly: a stable release promotes one.")?;
            git_ref = gh(&[
                "api",
                &format!("repos/{repo}/commits/{}", nightly.tag),
                "--jq",
                ".sha",
            ])?;
            assert_on_default_branch(&repo, &git_ref, &default_branch)?;
            let version = match optional_var("INPUT_VERSION") {
                Some(input) => stable_version(&input)?,
                None => stable_version(&nightly_target_version(&nightly.tag)?)?,
            };
            notice(&format!(
                "Stable v{version} builds {git_ref}, the commit shipped by {}.",
                nightly.tag
            ));
            version
        } else {
            stable_version(&var("GITHUB_REF_NAME")?)?
        };
        if releases.iter().any(|r| r.tag_name == format!("v{version}")) {
            bail!("Release v{version} already exists.");
        }
        let newest = releases
            .iter()
            .filter(|r| channel_of_tag(&r.tag_name) == Some(Channel::Stable))
            .filter(|r| is_plain_release(&r.tag_name))
            .filter_map(|r| parse(&r.tag_name).ok().map(|v| (v, &r.tag_name)))
            .max_by(|(a, _), (b, _)| a.cmp(b));
        if let Some((newest, tag)) = newest
            && parse(&version)? <= newest
        {
            bail!("v{version} is not newer than the latest stable release {tag}.");
        }
        // The dispatch runs on main, so `sha` is main's head. A pushed tag exists already.
        if event == "workflow_dispatch"
            && let Some(refusal) = stable_tag_refusal(
                &workflows_tree(&repo, &git_ref)?,
                &workflows_tree(&repo, &sha)?,
                &version,
                &git_ref,
            )
        {
            bail!("{refusal}");
        }
        version
    } else {
        // Nightlies and previews preview the version Cargo.toml names: the next stable
        // release. The nightly number counts the nightlies of that version and starts at 1.
        let manifest = fs::read_to_string("Cargo.toml").context("Cannot read Cargo.toml")?;
        let base = files::workspace_version(&manifest)?;
        if channel == Channel::Nightly {
            nightly_version(&base, next_nightly_number(&tags, &base))
        } else {
            let date =
                time::yyyymmdd(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64);
            preview_version(&base, &date, run_number)
        }
    };

    let checks = checks_decision(channel, &event, || Ok(ci_state(&ci_runs(&repo, &git_ref)?)))?;
    notice(&checks.reason);
    if !checks.release {
        return output(&[("release", "false".into())]);
    }

    let last_ios = if channel == Channel::Nightly {
        last_ios_release(&repo)?
    } else {
        None
    };
    let ios = ios::decide(channel, last_ios.as_deref(), || {
        compare(&repo, last_ios.as_deref().unwrap_or_default(), &git_ref)
    })?;
    notice(&ios.reason);

    let tag = format!("v{version}");
    let short_sha: String = git_ref.chars().take(12).collect();
    let plain = channel == Channel::Stable && is_plain_release(&version);
    output(&[
        ("release", "true".into()),
        ("verified", checks.verified.to_string()),
        ("channel", channel.to_string()),
        ("ref", git_ref),
        ("ios", ios.build.to_string()),
        // Where the app is when this release has none.
        ("ios_tag", last_ios.unwrap_or_default()),
        ("version", version.clone()),
        // The version main moves to after this stable ships; `finalize` uses it. Nightly and
        // preview runs compute it as well and simply do not use it.
        ("next_version", next_patch(&version)?),
        ("name", release_name(channel, &version, &short_sha)),
        (
            "previous_tag",
            previous_tag(&tags, channel, &tag).unwrap_or_default(),
        ),
        ("tag", tag),
        ("prerelease", (!plain).to_string()),
        ("latest", plain.to_string()),
    ])
}
