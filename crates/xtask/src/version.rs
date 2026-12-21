//! Versions, tags and names of the release channels.
//!
//! The version in `Cargo.toml` on the default branch names the **next stable release**; the
//! prereleases take their base from it and number themselves per stable version:
//!
//! | channel | version                              | tag                                  |
//! |---------|--------------------------------------|--------------------------------------|
//! | stable  | `0.2.1`, `0.3.0-rc.1`                | `v0.2.1`                             |
//! | nightly | `<next stable>-nightly<N>`           | `v0.1.0-nightly1`                    |
//! | preview | `<next stable>-preview.<date>.<run>` | `v0.1.0-preview.20261119.43`         |
//!
//! After a stable ships, `finalize` in `release.yml` pushes a branch that moves `Cargo.toml` to
//! the next patch. Once its pull request is merged, the nightlies that follow preview that
//! version and their numbers start at 1.

use std::{cmp::Ordering, fmt};

use anyhow::{Context, Result, bail};
use semver::Version;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Nightly,
    Preview,
}

impl Channel {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "stable" => Ok(Self::Stable),
            "nightly" => Ok(Self::Nightly),
            "preview" => Ok(Self::Preview),
            other => bail!("Unknown channel {other:?} (stable, nightly or preview)."),
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
            Self::Preview => "preview",
        })
    }
}

/// Parses `1.2.3`, `v1.2.3` and prereleases such as `1.2.3-rc.1`.
pub fn parse(raw: &str) -> Result<Version> {
    Version::parse(raw.trim().trim_start_matches('v'))
        .with_context(|| format!("Invalid version {raw:?}"))
}

/// The channel a release tag belongs to; `None` for tags that are no `v<semver>`.
///
/// `-nightlyN` and `-preview…` belong to their channels; the old `-nightly.<date>.<run>`
/// form of a nightly counts as one as well.
pub fn channel_of_tag(tag: &str) -> Option<Channel> {
    let version = Version::parse(tag.strip_prefix('v')?).ok()?;
    Some(match version.pre.as_str().split('.').next() {
        Some(first) if first.starts_with("nightly") => Channel::Nightly,
        Some(first) if first.starts_with("preview") => Channel::Preview,
        _ => Channel::Stable,
    })
}

/// A plain `X.Y.Z` release: the only kind that is marked "latest".
pub fn is_plain_release(version: &str) -> bool {
    parse(version).is_ok_and(|version| version.pre.is_empty())
}

/// `v0.2.1`/`0.2.1`/`0.3.0-rc.1` as a normalised stable version. Nightly and preview versions
/// are refused: they only come out of the pipeline.
pub fn stable_version(raw: &str) -> Result<String> {
    let version = parse(raw)?;
    if !version.build.is_empty() {
        bail!("{raw} has build metadata, which release versions cannot carry.");
    }
    if channel_of_tag(&format!("v{version}")) != Some(Channel::Stable) {
        bail!("{raw} is a nightly or preview version; stable releases need X.Y.Z[-suffix].");
    }
    Ok(version.to_string())
}

/// The version with the patch raised by one: `0.1.0` becomes `0.1.1`. `finalize` in
/// `release.yml` uses it for the branch that moves `Cargo.toml` to the next version after a
/// stable ships.
pub fn next_patch(current: &str) -> Result<String> {
    let version = parse(current)?;
    Ok(format!(
        "{}.{}.{}",
        version.major,
        version.minor,
        version.patch + 1
    ))
}

/// A nightly version: `<base>-nightly<N>`, e.g. `0.1.0-nightly1`.
pub fn nightly_version(base: &str, number: u64) -> String {
    format!("{base}-nightly{number}")
}

/// A preview version: `<base>-preview.<yyyymmdd>.<run>`, e.g. `0.1.0-preview.20261119.43`.
pub fn preview_version(base: &str, yyyymmdd: &str, run: u64) -> String {
    format!("{base}-preview.{yyyymmdd}.{run}")
}

/// The number of the next nightly of `base`: one more than the highest `-nightlyN` published
/// among `tags` for it, or 1 when none is. Nightlies count per stable version they preview:
/// after `0.1.0` ships and the nightlies move on to `0.1.1`, theirs start again at 1. Tags
/// without a `-nightlyN` number — plain releases, previews, and the old
/// `-nightly.<date>.<run>` form, whose digits are a date and a workflow run — do not count.
pub fn next_nightly_number(tags: &[String], base: &str) -> u64 {
    tags.iter()
        .filter_map(|tag| nightly_number(tag))
        .filter(|(_, tag_base)| tag_base == base)
        .map(|(number, _)| number)
        .max()
        .map_or(1, |number| number + 1)
}

/// The number of a `-nightlyN` tag and the version it previews: `v0.1.0-nightly3` is
/// `(3, "0.1.0")`.
fn nightly_number(tag: &str) -> Option<(u64, String)> {
    if channel_of_tag(tag) != Some(Channel::Nightly) {
        return None;
    }
    let version = parse(tag).ok()?;
    let number = version.pre.as_str().strip_prefix("nightly")?.parse().ok()?;
    Some((
        number,
        format!("{}.{}.{}", version.major, version.minor, version.patch),
    ))
}

/// The stable version a nightly tag previews: `v0.1.0-nightly1` becomes `0.1.0`.
pub fn nightly_target_version(tag: &str) -> Result<String> {
    if channel_of_tag(tag) != Some(Channel::Nightly) {
        bail!("{tag} is not a nightly tag.");
    }
    let version = parse(tag)?;
    Ok(format!(
        "{}.{}.{}",
        version.major, version.minor, version.patch
    ))
}

/// The tag the generated release notes start from: the newest tag of the same channel below
/// `current`. A plain release compares with the previous plain release, so `v1.3.0` lists
/// everything since `v1.2.0` and not since `v1.3.0-rc.2`.
///
/// `-nightlyN` numbers compare as numbers ([`compare_releases`]), so the notes of
/// `v0.1.0-nightly10` start at `v0.1.0-nightly9`.
pub fn previous_tag(tags: &[String], channel: Channel, current: &str) -> Option<String> {
    let current_version = parse(current).ok()?;
    let plain = is_plain_release(current);
    tags.iter()
        .filter(|tag| tag.as_str() != current && channel_of_tag(tag) == Some(channel))
        .filter(|tag| channel != Channel::Stable || !plain || is_plain_release(tag))
        .filter_map(|tag| Some((parse(tag).ok()?, tag.as_str())))
        .filter(|(version, tag)| {
            compare_releases((version, *tag), (&current_version, current)) == Ordering::Less
        })
        .max_by(|(a, at), (b, bt)| compare_releases((a, *at), (b, *bt)))
        .map(|(_, tag)| (*tag).to_owned())
}

/// Two release tags of one channel in the order their releases came: `-nightlyN` numbers
/// compare as numbers — text order of the whole version would sort `v0.1.0-nightly10` before
/// `v0.1.0-nightly2` ("1" sorts before "2"), and the tag before `nightly10` is `nightly9`,
/// not `nightly1`. Old `-nightly.<date>.<run>` tags and everything else compare as semver
/// precedence says; semver already places old-form nightlies before `-nightlyN` ones of the
/// same version, which is when they came.
fn compare_releases(a: (&Version, &str), b: (&Version, &str)) -> Ordering {
    match (nightly_number(a.1), nightly_number(b.1)) {
        (Some((an, base_a)), Some((bn, base_b))) if base_a == base_b => an.cmp(&bn),
        _ => a.0.cmp(b.0),
    }
}

pub fn release_name(channel: Channel, version: &str, short_sha: &str) -> String {
    match channel {
        Channel::Stable => format!("Diddy v{version}"),
        Channel::Nightly => format!("Diddy Nightly {version} ({short_sha})"),
        Channel::Preview => {
            format!("Diddy Preview {version} ({short_sha}) — test build, do not install")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(list: &[&str]) -> Vec<String> {
        list.iter().map(|tag| (*tag).to_owned()).collect()
    }

    #[test]
    fn tags_belong_to_a_channel() {
        assert_eq!(channel_of_tag("v0.2.1"), Some(Channel::Stable));
        assert_eq!(channel_of_tag("v0.3.0-rc.1"), Some(Channel::Stable));
        assert_eq!(channel_of_tag("v0.1.0-nightly1"), Some(Channel::Nightly));
        assert_eq!(
            channel_of_tag("v0.2.1-nightly.20261119.42"),
            Some(Channel::Nightly)
        );
        assert_eq!(
            channel_of_tag("v0.2.1-preview.20261119.43"),
            Some(Channel::Preview)
        );
        assert_eq!(channel_of_tag("nix-v0.2.1"), None);
        assert_eq!(channel_of_tag("0.2.1"), None);
        assert_eq!(channel_of_tag("update-feed"), None);
    }

    #[test]
    fn stable_versions_are_normalised_and_checked() {
        assert_eq!(stable_version("v0.2.1").unwrap(), "0.2.1");
        assert_eq!(stable_version(" 0.3.0-rc.1 ").unwrap(), "0.3.0-rc.1");
        assert!(stable_version("0.1.0-nightly1").is_err());
        assert!(stable_version("0.2.1-nightly.20261119.4").is_err());
        assert!(stable_version("0.2.1-preview.20261119.4").is_err());
        assert!(stable_version("0.2.1+build").is_err());
        assert!(stable_version("main").is_err());
        assert!(stable_version("1.2").is_err());
    }

    #[test]
    fn prereleases_name_the_stable_version_they_preview() {
        assert_eq!(next_patch("0.1.0").unwrap(), "0.1.1");
        assert_eq!(next_patch("1.4.9").unwrap(), "1.4.10");
        assert_eq!(nightly_version("0.1.0", 1), "0.1.0-nightly1");
        assert_eq!(nightly_version("0.1.0", 42), "0.1.0-nightly42");
        assert_eq!(
            preview_version("0.1.0", "20261119", 7),
            "0.1.0-preview.20261119.7"
        );
    }

    #[test]
    fn nightly_numbers_count_per_stable_version() {
        let published = tags(&[
            "v0.1.0-nightly1",
            "v0.1.0-nightly3",
            "v0.1.1-nightly9",
            "v0.1.0",
            // Old form: a date and a workflow run, no count.
            "v0.1.0-nightly.20261210.14",
        ]);
        assert_eq!(next_nightly_number(&published, "0.1.0"), 4);
        assert_eq!(next_nightly_number(&published, "0.1.1"), 10);
        assert_eq!(next_nightly_number(&published, "0.2.0"), 1);
        assert_eq!(next_nightly_number(&[], "0.1.0"), 1);
        let old_only = tags(&["v0.1.1-nightly.20261210.14", "v0.1.1-nightly.20261212.231"]);
        assert_eq!(next_nightly_number(&old_only, "0.1.1"), 1);
    }

    #[test]
    fn a_nightly_names_the_stable_version_it_previews() {
        assert_eq!(nightly_target_version("v0.1.0-nightly1").unwrap(), "0.1.0");
        assert_eq!(
            nightly_target_version("v0.2.1-nightly.20261119.4").unwrap(),
            "0.2.1"
        );
        assert!(nightly_target_version("v0.2.1").is_err());
        assert!(nightly_target_version("v0.2.1-preview.20261119.4").is_err());
    }

    #[test]
    fn precedence_follows_semver() {
        // Numeric run numbers compare as numbers, not as text.
        assert!(
            parse("0.1.1-nightly.20261119.9").unwrap()
                < parse("0.1.1-nightly.20261119.10").unwrap()
        );
        assert!(parse("0.1.1-nightly.20261119.1").unwrap() < parse("0.1.1").unwrap());
        assert!(parse("0.1.1").unwrap() < parse("0.2.0-rc.1").unwrap());
        // `-nightlyN` is one alphanumeric identifier and sorts as text; `previous_tag`
        // compares the numbers themselves instead.
        assert!(
            parse("0.1.0-nightly10").unwrap() < parse("0.1.0-nightly2").unwrap(),
            "semver text order"
        );
    }

    #[test]
    fn notes_start_at_the_previous_tag_of_the_same_channel() {
        let all = tags(&[
            "v0.1.0",
            "v0.2.0-rc.1",
            "v0.2.0",
            // Old form of a nightly, before `-nightlyN` existed.
            "v0.2.1-nightly.20261210.14",
            "v0.2.1-nightly1",
            "v0.2.1-nightly2",
            "v0.2.1-preview.20261212.7",
        ]);
        assert_eq!(
            previous_tag(&all, Channel::Nightly, "v0.2.1-nightly2").as_deref(),
            Some("v0.2.1-nightly1")
        );
        // Old-form nightlies came before the `-nightlyN` ones of the same version.
        assert_eq!(
            previous_tag(&all, Channel::Nightly, "v0.2.1-nightly1").as_deref(),
            Some("v0.2.1-nightly.20261210.14")
        );
        assert_eq!(
            previous_tag(&all, Channel::Nightly, "v0.2.1-nightly.20261210.14"),
            None
        );
        // `v0.3.0` skips the release candidate and starts at the previous plain release.
        let with_rc = tags(&["v0.2.0", "v0.3.0-rc.2"]);
        assert_eq!(
            previous_tag(&with_rc, Channel::Stable, "v0.3.0").as_deref(),
            Some("v0.2.0")
        );
        assert_eq!(
            previous_tag(&with_rc, Channel::Stable, "v0.3.0-rc.3").as_deref(),
            Some("v0.3.0-rc.2")
        );
    }

    #[test]
    fn nightly_numbers_compare_as_numbers_in_the_notes_too() {
        let nightlies: Vec<String> = (1..=11).map(|n| format!("v0.1.0-nightly{n}")).collect();
        // Text order sorts `nightly10` before `nightly2`; the tag before `nightly10` is
        // `nightly9`, not `nightly1`.
        assert_eq!(
            previous_tag(&nightlies, Channel::Nightly, "v0.1.0-nightly10").as_deref(),
            Some("v0.1.0-nightly9")
        );
        assert_eq!(
            previous_tag(&nightlies, Channel::Nightly, "v0.1.0-nightly11").as_deref(),
            Some("v0.1.0-nightly10")
        );
        assert_eq!(
            previous_tag(&nightlies, Channel::Nightly, "v0.1.0-nightly2").as_deref(),
            Some("v0.1.0-nightly1")
        );
        assert_eq!(
            previous_tag(&nightlies, Channel::Nightly, "v0.1.0-nightly1"),
            None
        );
    }

    #[test]
    fn release_names_warn_about_previews() {
        assert_eq!(
            release_name(Channel::Stable, "0.2.1", "abc"),
            "Diddy v0.2.1"
        );
        assert!(release_name(Channel::Nightly, "0.1.0-nightly1", "abc").contains("Nightly"));
        assert!(
            release_name(Channel::Preview, "0.1.0-preview.1.2", "abc").contains("do not install")
        );
    }
}
