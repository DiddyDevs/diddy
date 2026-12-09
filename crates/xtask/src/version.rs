//! Versions, tags and names of the release channels.
//!
//! Three channels share one version scheme (see docs/RELEASING.md):
//!
//! | channel | version                                  | tag                                       |
//! |---------|------------------------------------------|-------------------------------------------|
//! | stable  | `0.2.1`, `0.3.0-rc.1`                    | `v0.2.1`                                  |
//! | nightly | `<last stable + 1 patch>-nightly.<date>.<run>` | `v0.2.1-nightly.20261119.42`         |
//! | preview | `<last stable + 1 patch>-preview.<date>.<run>` | `v0.2.1-preview.20261119.43`         |

use std::fmt;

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
pub fn channel_of_tag(tag: &str) -> Option<Channel> {
    let version = Version::parse(tag.strip_prefix('v')?).ok()?;
    Some(match version.pre.as_str().split('.').next() {
        Some("nightly") => Channel::Nightly,
        Some("preview") => Channel::Preview,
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

/// The version the next prerelease previews: the last stable one with the patch raised.
pub fn next_patch(current: &str) -> Result<String> {
    let version = parse(current)?;
    Ok(format!(
        "{}.{}.{}",
        version.major,
        version.minor,
        version.patch + 1
    ))
}

pub fn prerelease_version(base: &str, channel: Channel, yyyymmdd: &str, run: u64) -> String {
    format!("{base}-{channel}.{yyyymmdd}.{run}")
}

/// The stable version a nightly tag previews: `v0.2.1-nightly.20261119.4` becomes `0.2.1`.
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
pub fn previous_tag(tags: &[String], channel: Channel, current: &str) -> Option<String> {
    let current_version = parse(current).ok()?;
    let plain = is_plain_release(current);
    tags.iter()
        .filter(|tag| tag.as_str() != current && channel_of_tag(tag) == Some(channel))
        .filter(|tag| channel != Channel::Stable || !plain || is_plain_release(tag))
        .filter_map(|tag| Some((parse(tag).ok()?, tag)))
        .filter(|(version, _)| *version < current_version)
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, tag)| tag.clone())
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
        assert!(stable_version("0.2.1-nightly.20261119.4").is_err());
        assert!(stable_version("0.2.1-preview.20261119.4").is_err());
        assert!(stable_version("0.2.1+build").is_err());
        assert!(stable_version("main").is_err());
        assert!(stable_version("1.2").is_err());
    }

    #[test]
    fn prereleases_preview_the_next_patch() {
        assert_eq!(next_patch("0.1.0").unwrap(), "0.1.1");
        assert_eq!(next_patch("1.4.9").unwrap(), "1.4.10");
        assert_eq!(
            prerelease_version("0.1.1", Channel::Nightly, "20261119", 42),
            "0.1.1-nightly.20261119.42"
        );
        assert_eq!(
            prerelease_version("0.1.1", Channel::Preview, "20261119", 7),
            "0.1.1-preview.20261119.7"
        );
    }

    #[test]
    fn a_nightly_names_the_stable_version_it_previews() {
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
    }

    #[test]
    fn notes_start_at_the_previous_tag_of_the_same_channel() {
        let all = tags(&[
            "v0.1.0",
            "v0.2.0-rc.1",
            "v0.2.0",
            "v0.2.1-nightly.20261118.9",
            "v0.2.1-nightly.20261119.10",
            "v0.2.1-preview.20261119.11",
        ]);
        assert_eq!(
            previous_tag(&all, Channel::Nightly, "v0.2.1-nightly.20261120.12").as_deref(),
            Some("v0.2.1-nightly.20261119.10")
        );
        assert_eq!(
            previous_tag(&all, Channel::Nightly, "v0.2.1-nightly.20261119.10").as_deref(),
            Some("v0.2.1-nightly.20261118.9")
        );
        assert_eq!(
            previous_tag(&all, Channel::Nightly, "v0.2.1-nightly.20261118.9"),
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
    fn release_names_warn_about_previews() {
        assert_eq!(
            release_name(Channel::Stable, "0.2.1", "abc"),
            "Diddy v0.2.1"
        );
        assert!(release_name(Channel::Nightly, "0.2.1-nightly.1.2", "abc").contains("Nightly"));
        assert!(
            release_name(Channel::Preview, "0.2.1-preview.1.2", "abc").contains("do not install")
        );
    }
}
