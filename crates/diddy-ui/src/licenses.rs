//! "Open-source licenses" in the settings: finds the third-party notices that the package
//! installed (docs/licenses.md) and opens them.

use std::path::{Path, PathBuf};

use gpui::App;

use crate::APP_ID;

const NOTICES_FILE: &str = "THIRD_PARTY_NOTICES.md";
/// The same file on Windows, where `.md` usually has no application to open it.
const WINDOWS_NOTICES_FILE: &str = "THIRD_PARTY_NOTICES.txt";
const RELEASES_URL: &str = "https://github.com/DiddyDevs/diddy/releases/download";
const DOCS_URL: &str = "https://github.com/DiddyDevs/diddy/blob/main/docs/licenses.md";

#[derive(Clone, Copy)]
enum Platform {
    Linux,
    Macos,
    Windows,
}

impl Platform {
    const CURRENT: Self = if cfg!(target_os = "macos") {
        Self::Macos
    } else if cfg!(windows) {
        Self::Windows
    } else {
        Self::Linux
    };
}

#[derive(Debug, PartialEq, Eq)]
enum Notices {
    File(PathBuf),
    Web(String),
}

/// Opens the notices with the system's default application, or the web page that has them.
pub fn open(cx: &mut App) {
    let exe = std::env::current_exe().ok();
    let notices = locate(
        Platform::CURRENT,
        exe.as_deref(),
        env!("CARGO_PKG_VERSION"),
        cfg!(debug_assertions),
        Path::is_file,
    );
    match notices {
        Notices::File(path) => cx.open_with_system(&path),
        Notices::Web(url) => cx.open_url(&url),
    }
}

fn locate(
    platform: Platform,
    exe: Option<&Path>,
    version: &str,
    development_build: bool,
    exists: impl Fn(&Path) -> bool,
) -> Notices {
    let installed = exe
        .map(|exe| installed_paths(platform, exe))
        .unwrap_or_default()
        .into_iter()
        .find(|path| exists(path));
    match installed {
        Some(path) => Notices::File(path),
        None => Notices::Web(web_url(version, development_build)),
    }
}

/// Where a package puts the notices, seen from the executable it installs. Going by the
/// executable rather than fixed paths never shows the notices of another installation.
fn installed_paths(platform: Platform, exe: &Path) -> Vec<PathBuf> {
    let Some(directory) = exe.parent() else {
        return Vec::new();
    };
    match platform {
        Platform::Linux => {
            let Some(prefix) = directory.parent() else {
                return Vec::new();
            };
            vec![
                // .deb and .rpm (`/usr/bin/diddy`), AppImage (`$APPDIR/usr/bin/diddy`).
                prefix.join("share/doc/diddy").join(NOTICES_FILE),
                // Flatpak (`/app/bin/diddy`).
                prefix
                    .join("share/licenses")
                    .join(APP_ID)
                    .join(NOTICES_FILE),
            ]
        }
        // `Diddy.app/Contents/MacOS/diddy`.
        Platform::Macos => directory
            .parent()
            .filter(|_| directory.ends_with("Contents/MacOS"))
            .map(|contents| contents.join("Resources").join(NOTICES_FILE))
            .into_iter()
            .collect(),
        Platform::Windows => vec![directory.join(WINDOWS_NOTICES_FILE)],
    }
}

/// For a build that came without the file: the notices attached to its release. Development
/// builds have no release and those of previews are drafts nobody else can see, so both get
/// the page about the notices.
fn web_url(version: &str, development_build: bool) -> String {
    if development_build || version.contains("-preview.") {
        DOCS_URL.to_owned()
    } else {
        format!("{RELEASES_URL}/v{version}/{NOTICES_FILE}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file found when only `installed` exists.
    fn find(platform: Platform, exe: &str, installed: &str) -> Notices {
        locate(platform, Some(Path::new(exe)), "1.2.3", false, |path| {
            path == Path::new(installed)
        })
    }

    fn file(path: &str) -> Notices {
        Notices::File(path.into())
    }

    #[test]
    fn finds_the_notices_of_every_package() {
        for (platform, exe, installed) in [
            // .deb and .rpm
            (
                Platform::Linux,
                "/usr/bin/diddy",
                "/usr/share/doc/diddy/THIRD_PARTY_NOTICES.md",
            ),
            // AppImage
            (
                Platform::Linux,
                "/tmp/.mount_DiddyX/usr/bin/diddy",
                "/tmp/.mount_DiddyX/usr/share/doc/diddy/THIRD_PARTY_NOTICES.md",
            ),
            // Flatpak
            (
                Platform::Linux,
                "/app/bin/diddy",
                "/app/share/licenses/app.diddy.Diddy/THIRD_PARTY_NOTICES.md",
            ),
            (
                Platform::Macos,
                "/Applications/Diddy.app/Contents/MacOS/diddy",
                "/Applications/Diddy.app/Contents/Resources/THIRD_PARTY_NOTICES.md",
            ),
            (
                Platform::Windows,
                "/Programs/Diddy/diddy.exe",
                "/Programs/Diddy/THIRD_PARTY_NOTICES.txt",
            ),
        ] {
            assert_eq!(find(platform, exe, installed), file(installed), "{exe}");
        }
    }

    #[test]
    fn ignores_the_notices_of_another_installation() {
        let system = "/usr/share/doc/diddy/THIRD_PARTY_NOTICES.md";
        let found = find(Platform::Linux, "/home/a/diddy/target/debug/diddy", system);
        assert!(matches!(found, Notices::Web(_)), "{found:?}");
    }

    #[test]
    fn a_macos_binary_outside_a_bundle_has_no_notices() {
        let exe = Path::new("/src/target/release/diddy");
        assert!(installed_paths(Platform::Macos, exe).is_empty());
    }

    #[test]
    fn falls_back_to_the_release_of_this_version() {
        let missing = |version, development_build| {
            locate(Platform::Linux, None, version, development_build, |_| true)
        };
        let release = |version: &str| {
            Notices::Web(format!(
                "https://github.com/DiddyDevs/diddy/releases/download/v{version}/THIRD_PARTY_NOTICES.md"
            ))
        };
        assert_eq!(missing("1.2.3", false), release("1.2.3"));
        let nightly = "1.2.4-nightly.20261119.42";
        assert_eq!(missing(nightly, false), release(nightly));
        let docs = Notices::Web(DOCS_URL.to_owned());
        assert_eq!(missing("1.2.4-preview.20261119.43", false), docs);
        assert_eq!(missing("1.2.3", true), docs);
    }
}
