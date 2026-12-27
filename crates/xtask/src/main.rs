//! Release tooling for `.github/workflows/release.yml` (its header has the runbook).
//!
//! ```text
//! cargo xtask plan                 decide channel, commit, version and tag of this run
//!                                  (reads the workflow environment, writes $GITHUB_OUTPUT)
//! cargo xtask set-version <ver> [--if-newer]
//!                                  write <ver> into Cargo.toml and Cargo.lock, with
//!                                  --if-newer only when it is newer than the current one
//! cargo xtask notices [<file>]     write the third-party notices that the packages ship,
//!                                  by default to THIRD_PARTY_NOTICES.md (needs cargo-about,
//!                                  curl and unzip)
//! cargo xtask retry                re-run the failed jobs of a CI or release run that failed
//!                                  for want of a runner (reads GH_REPO, RUN_ID, RUN_ATTEMPT)
//! cargo xtask ci-scope             decide which checks a run of ci.yml needs (reads GH_REPO,
//!                                  PR_NUMBER, without one GITHUB_EVENT_NAME and GITHUB_SHA,
//!                                  writes $GITHUB_OUTPUT)
//! cargo xtask prune-caches         delete the Rust caches of a branch that newer ones
//!                                  superseded (reads GH_REPO, GIT_REF)
//! cargo xtask prune-target [--dry-run]
//!                                  delete the builds in the target directory that nothing has
//!                                  used since the last call, which must be 12 hours ago or
//!                                  more (Linux only)
//! cargo xtask plugins [--check]    build the plugins that ship with Diddy into
//!                                  assets/plugins, or check that the committed ones are
//!                                  what the sources build (needs the wasm32-wasip2 target)
//! cargo xtask claim                answer a /take or /drop comment on an issue (reads GH_REPO,
//!                                  ISSUE_NUMBER, COMMENT_ID, COMMENT_NODE_ID,
//!                                  COMMENT_AUTHOR, COMMENT_BODY)
//! cargo xtask claim-sweep          unassign lapsed assignments (reads GH_REPO; changes
//!                                  nothing unless APPLY=true)
//! cargo xtask i18n [--check]       collect the interface texts into
//!                                  crates/diddy-i18n/locales/en.json, or check that it is
//!                                  up to date
//! cargo xtask themes [--check]     make the colours of the built-in themes,
//!                                  crates/diddy-ui/src/theme_colors.rs, or check that it is
//!                                  up to date
//! cargo xtask plant-bugs [<name>]  put known bugs into a copy of the sources, one at a time,
//!                                  and check that the specs (crates/diddy-spec) find them
//! cargo xtask test                 run every test of the workspace, several programs at a time
//! ```

mod caches;
mod ci_reuse;
mod ci_scope;
mod claims;
mod files;
mod gate;
mod i18n;
mod ios;
mod notices;
mod plan;
mod plant_bugs;
mod plugins;
mod prune_target;
mod retry;
mod run_tests;
mod target_dir;
mod themes;
mod time;
mod version;

use std::path::Path;

use anyhow::{Result, bail};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match (
        args.next().as_deref(),
        args.next(),
        args.next().as_deref(),
        args.next(),
    ) {
        (Some("plan"), None, None, None) => plan::run(),
        (Some("retry"), None, None, None) => retry::run(),
        (Some("prune-caches"), None, None, None) => caches::run(),
        (Some("ci-scope"), None, None, None) => ci_scope::run(),
        (Some("claim"), None, None, None) => claims::run_command(),
        (Some("claim-sweep"), None, None, None) => claims::run_sweep(),
        (Some("set-version"), Some(raw), flag @ (None | Some("--if-newer")), None) => {
            let version = version::parse(&raw)?.to_string();
            let changed = files::set_version(Path::new("."), &version, flag.is_some())?;
            plan::output(&[("changed", changed.to_string())])
        }
        (Some("prune-target"), flag @ (None | Some(_)), None, None)
            if flag.as_deref().is_none_or(|flag| flag == "--dry-run") =>
        {
            prune_target::run(Path::new(".").canonicalize()?.as_path(), flag.is_some())
        }
        (Some("themes"), flag @ (None | Some(_)), None, None)
            if flag.as_deref().is_none_or(|flag| flag == "--check") =>
        {
            themes::run(Path::new("."), flag.is_some())
        }
        (Some("plugins"), flag @ (None | Some(_)), None, None)
            if flag.as_deref().is_none_or(|flag| flag == "--check") =>
        {
            plugins::run(Path::new(".").canonicalize()?.as_path(), flag.is_some())
        }
        (Some("i18n"), flag @ (None | Some(_)), None, None)
            if flag.as_deref().is_none_or(|flag| flag == "--check") =>
        {
            i18n::run(Path::new(".").canonicalize()?.as_path(), flag.is_some())
        }
        (Some("plant-bugs"), name, None, None) => {
            plant_bugs::run(Path::new(".").canonicalize()?.as_path(), name.as_deref())
        }
        (Some("test"), None, None, None) => {
            run_tests::run(Path::new(".").canonicalize()?.as_path())
        }
        (Some("notices"), output, None, None) => notices::run(
            Path::new("."),
            Path::new(output.as_deref().unwrap_or("THIRD_PARTY_NOTICES.md")),
        ),
        _ => bail!(
            "Usage: cargo xtask plan | cargo xtask set-version <version> [--if-newer] | \
             cargo xtask notices [<file>] | cargo xtask retry | cargo xtask prune-caches | \
             cargo xtask prune-target [--dry-run] | cargo xtask ci-scope | \
             cargo xtask claim | cargo xtask claim-sweep | \
             cargo xtask plugins [--check] | cargo xtask i18n [--check] | \
             cargo xtask themes [--check] | cargo xtask plant-bugs [<name>] | cargo xtask test"
        ),
    }
}
