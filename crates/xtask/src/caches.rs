//! `cargo xtask prune-caches`: deletes the Rust caches of a branch that a newer one superseded
//! (`.github/workflows/ci.yml` calls it after the checks on main).
//!
//! rust-cache keys end in a hash of the toolchain and environment and one of the Cargo files
//! (`v0-rust-check-Linux-x64-bc7e1c7f-b380071e`), so every Cargo.lock change saves a new set of
//! caches, 2 to 2.5 GB per OS. The superseded ones stay until GitHub evicts the least recently
//! used entries of the repository's 10 GB, which can be a current one. A cache whose key differs
//! only in those two hashes, or that has the same key but other paths (another `version`), is
//! superseded by the newest of its kind: the next run restores that one.

use std::collections::BTreeMap;
use std::env;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::plan::gh;

/// The prefix rust-cache gives its keys (its `prefix-key` default, which no workflow changes).
const RUST_CACHE_PREFIX: &str = "v0-rust-";

/// A cache entry as the REST API lists it (`GET /repos/{repo}/actions/caches`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Cache {
    /// Increases with every new entry, so the larger id is the newer cache.
    pub id: u64,
    pub key: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub size_in_bytes: u64,
}

/// What a rust-cache key is a cache of: the key without its two trailing hashes, e.g.
/// `v0-rust-check-Linux-x64` (job or shared key, OS, architecture). None for any other key.
fn kind(key: &str) -> Option<&str> {
    if !key.starts_with(RUST_CACHE_PREFIX) {
        return None;
    }
    let (rest, lock_hash) = key.rsplit_once('-')?;
    let (kind, env_hash) = rest.rsplit_once('-')?;
    let is_hash = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_hexdigit());
    (is_hash(lock_hash) && is_hash(env_hash) && kind.len() > RUST_CACHE_PREFIX.len())
        .then_some(kind)
}

/// The rust-cache entries of `git_ref` that a newer entry of the same kind superseded, oldest
/// first. Other branches' caches and caches that rust-cache did not make are left alone.
pub fn superseded<'a>(caches: &'a [Cache], git_ref: &str) -> Vec<&'a Cache> {
    let mut newest: BTreeMap<&str, u64> = BTreeMap::new();
    for cache in caches.iter().filter(|cache| cache.git_ref == git_ref) {
        if let Some(kind) = kind(&cache.key) {
            let id = newest.entry(kind).or_default();
            *id = (*id).max(cache.id);
        }
    }
    let mut stale: Vec<&Cache> = caches
        .iter()
        .filter(|cache| cache.git_ref == git_ref)
        .filter(|cache| kind(&cache.key).is_some_and(|kind| newest[kind] != cache.id))
        .collect();
    stale.sort_by_key(|cache| cache.id);
    stale
}

pub fn gigabytes(bytes: u64) -> String {
    format!("{:.2} GB", bytes as f64 / 1e9)
}

/// Reads `GH_REPO` and `GIT_REF` (e.g. `refs/heads/main`), lists the repository's caches and
/// deletes the superseded rust-cache entries of that ref.
pub fn run() -> Result<()> {
    let var = |name: &str| env::var(name).with_context(|| format!("Missing {name}"));
    let repo = var("GH_REPO")?;
    let git_ref = var("GIT_REF")?;

    let listing = gh(&[
        "api",
        "--paginate",
        &format!("repos/{repo}/actions/caches?per_page=100"),
        "--jq",
        ".actions_caches[] | {id, key, ref, size_in_bytes}",
    ])?;
    let caches = listing
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).with_context(|| format!("Unexpected cache: {line}")))
        .collect::<Result<Vec<Cache>>>()?;

    let stale = superseded(&caches, &git_ref);
    if stale.is_empty() {
        println!("No superseded Rust caches on {git_ref}.");
        return Ok(());
    }
    for cache in &stale {
        gh(&[
            "api",
            "--method",
            "DELETE",
            &format!("repos/{repo}/actions/caches/{}", cache.id),
        ])?;
        println!(
            "Deleted {} ({}, id {}).",
            cache.key,
            gigabytes(cache.size_in_bytes),
            cache.id
        );
    }
    let freed = stale.iter().map(|cache| cache.size_in_bytes).sum();
    println!(
        "Freed {} in {} caches on {git_ref}.",
        gigabytes(freed),
        stale.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = "refs/heads/main";

    fn cache(id: u64, key: &str, git_ref: &str) -> Cache {
        Cache {
            id,
            key: key.into(),
            git_ref: git_ref.into(),
            size_in_bytes: 1,
        }
    }

    fn ids(caches: &[&Cache]) -> Vec<u64> {
        caches.iter().map(|cache| cache.id).collect()
    }

    #[test]
    fn kind_drops_the_two_hashes() {
        assert_eq!(
            kind("v0-rust-check-Linux-x64-bc7e1c7f-b380071e"),
            Some("v0-rust-check-Linux-x64")
        );
        assert_eq!(
            kind("v0-rust-release-inputs-Windows_NT-x64-25c75cb8-b380071e"),
            Some("v0-rust-release-inputs-Windows_NT-x64")
        );
    }

    #[test]
    fn kind_ignores_keys_rust_cache_did_not_make() {
        assert_eq!(kind("packaging-tools-Linux-X64-deb-3.8.0-rpm-0.21.1"), None);
        assert_eq!(kind("v0-rust-check-Linux-x64-latest"), None);
        assert_eq!(kind("v0-rust-bc7e1c7f-b380071e"), None);
        assert_eq!(kind("v1-rust-check-Linux-x64-bc7e1c7f-b380071e"), None);
    }

    #[test]
    fn keeps_the_newest_cache_of_each_kind() {
        // The repository's caches on 2026-12-13: the Linux check and xtask caches of an older
        // Cargo.lock were still there next to the current ones.
        let caches = [
            cache(
                12030785667,
                "v0-rust-check-Linux-x64-bc7e1c7f-b380071e",
                MAIN,
            ),
            cache(
                12030901407,
                "v0-rust-check-Windows_NT-x64-25c75cb8-b380071e",
                MAIN,
            ),
            cache(
                12030748916,
                "v0-rust-check-Darwin-arm64-452a7e69-b380071e",
                MAIN,
            ),
            cache(
                12030602337,
                "v0-rust-xtask-Linux-x64-ca6c1513-b380071e",
                MAIN,
            ),
            cache(
                12045338951,
                "packaging-tools-Linux-X64-deb-3.8.0-rpm-0.21.1",
                MAIN,
            ),
            cache(
                12021430643,
                "v0-rust-check-Linux-x64-bc7e1c7f-667b0d0a",
                MAIN,
            ),
            cache(
                12021666225,
                "v0-rust-xtask-Linux-x64-ca6c1513-667b0d0a",
                MAIN,
            ),
        ];
        assert_eq!(ids(&superseded(&caches, MAIN)), [12021430643, 12021666225]);
    }

    #[test]
    fn a_new_toolchain_supersedes_the_old_one() {
        let caches = [
            cache(2, "v0-rust-check-Linux-x64-00000002-b380071e", MAIN),
            cache(1, "v0-rust-check-Linux-x64-00000001-b380071e", MAIN),
        ];
        assert_eq!(ids(&superseded(&caches, MAIN)), [1]);
    }

    #[test]
    fn the_same_key_with_other_paths_is_superseded_too() {
        // Moving the Windows build onto a Dev Drive changed the cached paths, not the key.
        let key = "v0-rust-check-Windows_NT-x64-25c75cb8-b380071e";
        let caches = [cache(1, key, MAIN), cache(2, key, MAIN)];
        assert_eq!(ids(&superseded(&caches, MAIN)), [1]);
    }

    #[test]
    fn leaves_other_refs_alone() {
        let caches = [
            cache(
                1,
                "v0-rust-check-Linux-x64-bc7e1c7f-667b0d0a",
                "refs/pull/7/merge",
            ),
            cache(2, "v0-rust-check-Linux-x64-bc7e1c7f-b380071e", MAIN),
            cache(
                3,
                "v0-rust-check-Linux-x64-bc7e1c7f-00000000",
                "refs/tags/v0.1.0",
            ),
        ];
        assert!(superseded(&caches, MAIN).is_empty());
        assert!(superseded(&caches, "refs/pull/7/merge").is_empty());
    }

    #[test]
    fn nothing_to_do_without_caches() {
        assert!(superseded(&[], MAIN).is_empty());
    }
}
