//! The files that carry the version, kept equal by `cargo xtask set-version`.
//!
//! `Cargo.toml` holds the version of the **next stable release** — the one the nightlies
//! preview — in `[workspace.package]`, and every workspace crate inherits it; `Cargo.lock`
//! repeats it for each of them. `release.yml` moves it on main after each stable ships. The
//! edits are plain text so comments and formatting stay as they are.

use std::{fs, path::Path};

use anyhow::{Context, Result, bail};

/// `version = "…"` of `[workspace.package]` in a `Cargo.toml`.
pub fn workspace_version(manifest: &str) -> Result<String> {
    let (_, line) = find_workspace_version(manifest)?;
    Ok(quoted_value(line)
        .context("Unreadable version in [workspace.package]")?
        .to_owned())
}

/// The manifest with `version` as `[workspace.package]`'s version.
pub fn with_workspace_version(manifest: &str, version: &str) -> Result<String> {
    let (index, line) = find_workspace_version(manifest)?;
    let old = quoted_value(line).context("Unreadable version in [workspace.package]")?;
    let mut lines: Vec<String> = manifest.split('\n').map(str::to_owned).collect();
    lines[index] = line.replacen(&format!("\"{old}\""), &format!("\"{version}\""), 1);
    Ok(lines.join("\n"))
}

/// The lockfile with `version` for the packages `ours`. A missing `source` does not tell them:
/// the vendored crates (vendor/) have none either, and keep the version of their upstream.
pub fn with_lock_version(lock: &str, ours: &[String], version: &str) -> String {
    // Everything before the first `[[package]]` is the header; each block runs to the next one.
    let mut blocks: Vec<Vec<&str>> = vec![Vec::new()];
    for line in lock.split('\n') {
        if line == "[[package]]" {
            blocks.push(Vec::new());
        }
        blocks.last_mut().expect("blocks is never empty").push(line);
    }
    let lines: Vec<String> = blocks
        .into_iter()
        .flat_map(|block| {
            let name = block.iter().find_map(|line| line.strip_prefix("name = "));
            let is_ours =
                name.is_some_and(|name| ours.iter().any(|our| our == name.trim_matches('"')));
            block.into_iter().map(move |line| {
                if is_ours && line.starts_with("version = ") {
                    format!("version = \"{version}\"")
                } else {
                    line.to_owned()
                }
            })
        })
        .collect();
    lines.join("\n")
}

/// A crate's manifest with `version` in place of the one it takes from the workspace.
pub fn with_own_version(manifest: &str, version: &str) -> Result<String> {
    let inherited =
        |line: &str| line.split_whitespace().collect::<String>() == "version.workspace=true";
    let mut lines: Vec<String> = manifest.split('\n').map(str::to_owned).collect();
    let line = lines
        .iter_mut()
        .find(|line| inherited(line))
        .context("The manifest does not say version.workspace = true.")?;
    let end = if line.ends_with('\r') { "\r" } else { "" };
    *line = format!("version = \"{version}\"{end}");
    Ok(lines.join("\n"))
}

/// Whether the manifest names a version of its own in `[package]`.
fn has_own_version(manifest: &str) -> bool {
    let package = manifest
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[package]")
        .skip(1)
        .take_while(|line| !line.starts_with('['));
    package
        .filter_map(|line| line.strip_prefix("version"))
        .any(|rest| rest.trim_start().starts_with("= \""))
}

/// The packages that take their version from the workspace: those in crates/, each named like its
/// directory, but one with a version of its own (the copy of `cargo xtask plant-bugs` has such).
fn our_packages(root: &Path) -> Result<Vec<String>> {
    let crates = fs::read_dir(root.join("crates")).context("Cannot read crates/")?;
    let mut names = Vec::new();
    for entry in crates {
        let entry = entry?;
        let manifest = fs::read_to_string(entry.path().join("Cargo.toml"));
        if !manifest.is_ok_and(|manifest| has_own_version(&manifest)) {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(names)
}

/// Writes `version` into `Cargo.toml` and `Cargo.lock` of the workspace at `root`; with
/// `only_if_newer` only when it is newer than the version there. Returns whether anything
/// changed.
pub fn set_version(root: &Path, version: &str, only_if_newer: bool) -> Result<bool> {
    let manifest_path = root.join("Cargo.toml");
    let lock_path = root.join("Cargo.lock");
    let manifest = TextFile::read(&manifest_path).context("Cannot read Cargo.toml")?;
    let lock = TextFile::read(&lock_path).context("Cannot read Cargo.lock")?;
    if only_if_newer
        && crate::version::parse(version)?
            <= crate::version::parse(&workspace_version(&manifest.text)?)?
    {
        return Ok(false);
    }
    let new_manifest = with_workspace_version(&manifest.text, version)?;
    let new_lock = with_lock_version(&lock.text, &our_packages(root)?, version);
    if new_manifest == manifest.text && new_lock == lock.text {
        return Ok(false);
    }
    manifest.write(&manifest_path, new_manifest)?;
    lock.write(&lock_path, new_lock)?;
    Ok(true)
}

/// A text file with `\n` line endings, remembering whether it had `\r\n` on disk. Git for
/// Windows checks files out with CRLF (`core.autocrlf`) unless `.gitattributes` says otherwise,
/// and a `[[package]]\r` line is no `[[package]]` line: the lockfile would keep the old version
/// and the next `cargo build --locked` would refuse it.
struct TextFile {
    text: String,
    crlf: bool,
}

impl TextFile {
    fn read(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)?;
        let crlf = raw.contains("\r\n");
        Ok(Self {
            text: if crlf { raw.replace("\r\n", "\n") } else { raw },
            crlf,
        })
    }

    /// Writes `text` with the line endings the file had.
    fn write(&self, path: &Path, text: String) -> Result<()> {
        let text = if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text
        };
        Ok(fs::write(path, text)?)
    }
}

fn find_workspace_version(manifest: &str) -> Result<(usize, &str)> {
    let mut in_section = false;
    for (index, line) in manifest.split('\n').enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == "[workspace.package]";
        } else if in_section && trimmed.starts_with("version") && quoted_value(line).is_some() {
            return Ok((index, line));
        }
    }
    bail!("Cargo.toml has no version in [workspace.package].")
}

/// The text between the first pair of double quotes of a line.
fn quoted_value(line: &str) -> Option<&str> {
    let rest = &line[line.find('"')? + 1..];
    Some(&rest[..rest.find('"')?])
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"[workspace]
members = ["crates/*"]

[workspace.package]
version = "0.1.0" # next stable release
edition = "2024"

[workspace.dependencies]
serde = { version = "1" }
"#;

    const LOCK: &str = r#"version = 4

[[package]]
name = "diddy"
version = "0.1.0"
dependencies = [
 "serde",
]

[[package]]
name = "matrix-sdk"
version = "0.19.1"

[[package]]
name = "serde"
version = "1.0.200"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "abc"

[[package]]
name = "xtask"
version = "0.1.0"
"#;

    fn ours() -> Vec<String> {
        ["diddy", "xtask"].map(str::to_owned).into()
    }

    /// A workspace with [`MANIFEST`] and [`LOCK`], with these line endings.
    fn workspace(name: &str, line_end: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        for package in ours() {
            fs::create_dir_all(dir.join("crates").join(package)).unwrap();
        }
        fs::write(dir.join("Cargo.toml"), MANIFEST.replace('\n', line_end)).unwrap();
        fs::write(dir.join("Cargo.lock"), LOCK.replace('\n', line_end)).unwrap();
        dir
    }

    #[test]
    fn reads_and_writes_the_workspace_version() {
        assert_eq!(workspace_version(MANIFEST).unwrap(), "0.1.0");
        let updated = with_workspace_version(MANIFEST, "0.2.0").unwrap();
        assert_eq!(workspace_version(&updated).unwrap(), "0.2.0");
        // Comments and the dependency versions stay untouched.
        assert!(updated.contains(r#"version = "0.2.0" # next stable release"#));
        assert!(updated.contains(r#"serde = { version = "1" }"#));
    }

    #[test]
    fn a_manifest_without_a_workspace_version_is_refused() {
        assert!(workspace_version("[package]\nversion = \"1.0.0\"\n").is_err());
        assert!(with_workspace_version("[workspace]\n", "1.0.0").is_err());
    }

    #[test]
    fn the_lockfile_changes_only_workspace_packages() {
        let updated = with_lock_version(LOCK, &ours(), "0.2.0-rc.1");
        assert!(
            updated.starts_with("version = 4\n"),
            "the lockfile format stays"
        );
        assert!(updated.contains("name = \"diddy\"\nversion = \"0.2.0-rc.1\""));
        assert!(updated.contains("name = \"xtask\"\nversion = \"0.2.0-rc.1\""));
        assert!(updated.contains("name = \"serde\"\nversion = \"1.0.200\""));
        assert!(
            updated.contains("name = \"matrix-sdk\"\nversion = \"0.19.1\""),
            "a vendored crate has no source either"
        );
        // Idempotent, and it round-trips.
        assert_eq!(with_lock_version(&updated, &ours(), "0.2.0-rc.1"), updated);
        assert_eq!(with_lock_version(&updated, &ours(), "0.1.0"), LOCK);
    }

    #[test]
    fn a_crate_with_a_version_of_its_own_keeps_it() {
        let inherited = "[package]\r\nname = \"xtask\"\r\nversion.workspace = true\r\n";
        let own = with_own_version(inherited, "0.1.0").unwrap();
        assert_eq!(
            own,
            "[package]\r\nname = \"xtask\"\r\nversion = \"0.1.0\"\r\n"
        );
        assert!(with_own_version(&own, "0.1.0").is_err());
        let dir = workspace("diddy-xtask-own", "\n");
        fs::write(dir.join("crates/xtask/Cargo.toml"), own).unwrap();
        assert!(set_version(&dir, "0.2.0", false).unwrap());
        let lock = fs::read_to_string(dir.join("Cargo.lock")).unwrap();
        assert!(lock.contains("name = \"diddy\"\nversion = \"0.2.0\""));
        assert!(lock.contains("name = \"xtask\"\nversion = \"0.1.0\""));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn set_version_reports_whether_it_changed_anything() {
        let dir = workspace("diddy-xtask", "\n");
        assert!(set_version(&dir, "0.2.0", false).unwrap());
        assert!(!set_version(&dir, "0.2.0", false).unwrap());
        let lock = || fs::read_to_string(dir.join("Cargo.lock")).unwrap();
        assert!(lock().contains("version = \"0.2.0\""));
        // `--if-newer` never goes backwards and never rewrites the same version.
        assert!(!set_version(&dir, "0.1.9", true).unwrap());
        assert!(!set_version(&dir, "0.2.0", true).unwrap());
        assert!(!set_version(&dir, "0.2.0-rc.1", true).unwrap());
        assert!(set_version(&dir, "0.3.0", true).unwrap());
        assert!(lock().contains("version = \"0.3.0\""));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn set_version_handles_windows_line_endings() {
        let dir = workspace("diddy-xtask-crlf", "\r\n");
        assert!(set_version(&dir, "0.2.0-nightly7", false).unwrap());
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        let expected_lock = with_lock_version(LOCK, &ours(), "0.2.0-nightly7");
        // Every workspace package is bumped, and the file keeps its CRLF line endings.
        assert_eq!(read("Cargo.lock"), expected_lock.replace('\n', "\r\n"));
        assert_eq!(
            read("Cargo.toml"),
            with_workspace_version(MANIFEST, "0.2.0-nightly7")
                .unwrap()
                .replace('\n', "\r\n")
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
