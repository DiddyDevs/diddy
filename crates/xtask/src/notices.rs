//! `cargo xtask notices`: writes `THIRD_PARTY_NOTICES.md`, the file every package ships and
//! every release attaches (`.github/workflows/release-inputs.yml` runs it in CI and for
//! releases).
//!
//! cargo-about covers the Cargo crates (`about.toml`, `about.hbs`). This adds what it does not
//! see, each part read from where the build takes it:
//!
//! - third-party material copied into this repository (`packaging/licenses/bundled.md`),
//! - the fonts compiled into the app (`assets/fonts/LICENSE-*.txt`),
//! - libwebrtc: `LICENSE.md` from the prebuilt archives of the tag `webrtc-sys-build` downloads,
//! - the C and C++ libraries that crates compile into the binary ([`VENDORED`]),
//! - the Rust standard library: the notices the toolchain ships,
//! - the `NOTICE` files of dependencies (Apache-2.0, section 4(d)).
//!
//! A part that cannot be found fails the command, so a release never ships without it.
//!
//! cargo-about takes minutes to scan the sources for license texts. With `CRATES_NOTICES` set to
//! a file it wrote earlier (relative to the workspace root), that file is taken instead and
//! cargo-about does not run; a missing or empty one fails the command. The caller answers for
//! the file matching the dependencies and the configuration: release-inputs.yml sets it on an
//! exact cache hit, never for a release.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use crate::files;

const REPOSITORY: &str = "https://github.com/DiddyDevs/diddy";

/// The libwebrtc builds the release links, as `webrtc-sys-build` names them.
const WEBRTC_TARGETS: [(&str, &str); 4] = [
    ("linux-x64-release", "Linux x86_64"),
    ("mac-arm64-release", "macOS arm64"),
    ("mac-x64-release", "macOS x86_64"),
    ("win-x64-release", "Windows x86_64"),
];

/// C and C++ code that a crate compiles into Diddy, with the license files it ships for it.
/// cargo-about takes one text per license id of the crate's manifest, which loses the copyright
/// lines these files hold (AWS-LC's OpenSSL and SSLeay notices) or the code altogether (FreeType
/// is listed under the MIT license of its Rust wrapper). A crate or file that is gone fails the
/// command: update this list then.
const VENDORED: [Vendored; 4] = [
    Vendored {
        package: "aws-lc-sys",
        title: "AWS-LC",
        about: "The TLS cryptography library.",
        files: &["aws-lc/LICENSE", "aws-lc/third_party/fiat/LICENSE"],
    },
    Vendored {
        package: "ring",
        title: "ring",
        about: "Cryptography, partly from BoringSSL.",
        files: &[
            "LICENSE",
            "LICENSE-BoringSSL",
            "LICENSE-other-bits",
            "third_party/fiat/LICENSE",
        ],
    },
    Vendored {
        package: "zstd-sys",
        title: "Zstandard",
        about: "Compression of the cache of compiled plugins.",
        files: &["zstd/LICENSE", "LICENSE.BSD-2-Clause"],
    },
    Vendored {
        package: "freetype-sys",
        title: "FreeType",
        about: "Font rendering. The Linux packages contain the copy that this crate ships, \
                because the system they are built on has an older FreeType than it asks for. \
                Diddy uses it under the FreeType License (FTL).",
        files: &[
            "freetype2/LICENSE.TXT",
            "freetype2/docs/FTL.TXT",
            "freetype2/src/bdf/README",
            "freetype2/src/pcf/README",
        ],
    },
];

struct Vendored {
    package: &'static str,
    title: &'static str,
    about: &'static str,
    files: &'static [&'static str],
}

/// The licenses of the standard library's own sources, as `share/doc/rust/licenses` names them.
const RUST_LICENSES: [&str; 5] = [
    "MIT",
    "Apache-2.0",
    "LLVM-exception",
    "BSD-2-Clause",
    "Unicode-3.0",
];

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
    /// `None` for the crates of this workspace.
    source: Option<String>,
    manifest_path: PathBuf,
}

/// One `# component` block of libwebrtc's `LICENSE.md`.
#[derive(Debug, PartialEq, Eq)]
struct Section {
    name: String,
    text: String,
}

/// A license text and the libwebrtc builds that carry it.
#[derive(Debug, PartialEq, Eq)]
struct Component {
    section: Section,
    targets: Vec<&'static str>,
}

/// A `NOTICE` file of a dependency.
struct Notice {
    package: String,
    file: String,
    text: String,
}

/// Writes the notices of the workspace at `root` to `output`.
pub fn run(root: &Path, output: &Path) -> Result<()> {
    let root = std::path::absolute(root)?;
    let manifest = fs::read_to_string(root.join("Cargo.toml")).context("Cannot read Cargo.toml")?;
    let version = files::workspace_version(&manifest)?;
    let commit = stdout(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&root),
    )?
    .trim()
    .to_owned();
    let metadata: Metadata = serde_json::from_str(&stdout(
        cargo()
            .args([
                "metadata",
                "--format-version",
                "1",
                "--locked",
                "--all-features",
            ])
            .current_dir(&root),
    )?)
    .context("Unreadable output of cargo metadata")?;
    let work = root.join("target/notices");
    fs::create_dir_all(&work)?;

    let bundled = fs::read_to_string(root.join("packaging/licenses/bundled.md"))
        .context("Cannot read packaging/licenses/bundled.md")?;
    let tag = webrtc_tag_of(&metadata)?;
    let mut builds = Vec::new();
    for (target, label) in WEBRTC_TARGETS {
        let license = webrtc_license(&work.join(&tag), &tag, target)?;
        let sections = license_sections(&license)
            .with_context(|| format!("libwebrtc {tag} {target}: unexpected LICENSE.md"))?;
        builds.push((label, sections));
    }
    let fonts = font_section(&root.join("assets/fonts"))?;
    let vendored = vendored_section(&metadata)?;
    let rust = rust_notices()?;
    let notices = notice_files(&metadata)?;
    let crates = match reused_crates(std::env::var_os("CRATES_NOTICES").as_deref()) {
        Some(file) => read_reused(&root.join(file))?,
        None => cargo_about(&root, &work.join("crates.md"))?,
    };

    let document = [
        header(&version, &commit, &tag),
        bundled,
        fonts,
        webrtc_section(&tag, &merge(builds)),
        vendored,
        rust,
        notice_section(&notices),
        crates,
    ]
    .map(|part| part.trim_end().to_owned())
    .join("\n\n")
        + "\n";
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(output, &document).with_context(|| format!("Cannot write {}", output.display()))?;
    println!("wrote {} ({} bytes)", output.display(), document.len());
    Ok(())
}

fn header(version: &str, commit: &str, webrtc_tag: &str) -> String {
    format!(
        "# Third-party notices for Diddy {version}

Diddy is free software under the GNU Affero General Public License, version 3 only
(AGPL-3.0-only). It comes with no warranty, to the extent the law allows. The license is the
`LICENSE` file installed next to this one (`LICENSE.txt` on macOS and Windows), and
<{REPOSITORY}/blob/{commit}/LICENSE>.

The third-party software in Diddy stays under its own licenses, reproduced below.

## Source code

This build of Diddy was made from commit `{commit}`.
Its complete source code, including the scripts that build and package it, is available at no
charge:

- <{REPOSITORY}/tree/{commit}>
- <{REPOSITORY}/archive/{commit}.tar.gz>

Release builds write their version number into `Cargo.toml` with
`cargo xtask set-version {version}` before compiling. `Cargo.lock` of that commit names the exact
version of every Rust dependency and where its source is published (crates.io or a git
repository). That includes the crates under the Mozilla Public License 2.0, which Diddy uses
unmodified.

Diddy links a prebuilt libwebrtc. Its build scripts and patches, which name the WebRTC sources
they use, are at
<https://github.com/livekit/rust-sdks/tree/{webrtc_tag}/webrtc-sys/libwebrtc>."
    )
}

/// The tag of the prebuilt libwebrtc, from the source of the `webrtc-sys-build` that
/// `Cargo.lock` selects: the build downloads exactly that one.
fn webrtc_tag_of(metadata: &Metadata) -> Result<String> {
    let mut tags = BTreeSet::new();
    for package in metadata
        .packages
        .iter()
        .filter(|package| package.name == "webrtc-sys-build")
    {
        let source = package.manifest_path.with_file_name("src").join("lib.rs");
        let code = fs::read_to_string(&source)
            .with_context(|| format!("Cannot read {}", source.display()))?;
        tags.insert(webrtc_tag(&code).context("No WEBRTC_TAG in webrtc-sys-build")?);
    }
    match (tags.pop_first(), tags.is_empty()) {
        (Some(tag), true) => Ok(tag),
        (None, _) => {
            bail!("webrtc-sys-build is not a dependency: update crates/xtask/src/notices.rs")
        }
        _ => bail!("Several libwebrtc tags in Cargo.lock: update crates/xtask/src/notices.rs"),
    }
}

fn webrtc_tag(code: &str) -> Option<String> {
    let (_, rest) = code.split_once("const WEBRTC_TAG: &str = \"")?;
    let (tag, _) = rest.split_once('"')?;
    let plain = !tag.is_empty()
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c));
    plain.then(|| tag.to_owned())
}

/// `LICENSE.md` of one prebuilt libwebrtc archive, downloaded from where `webrtc-sys-build`
/// gets it. Only that file is kept in `cache`.
fn webrtc_license(cache: &Path, tag: &str, target: &str) -> Result<String> {
    let cached = cache.join(format!("LICENSE-{target}.md"));
    if let Ok(license) = fs::read_to_string(&cached) {
        return Ok(license);
    }
    fs::create_dir_all(cache)?;
    let url =
        format!("https://github.com/livekit/rust-sdks/releases/download/{tag}/webrtc-{target}.zip");
    println!("downloading {url}");
    let archive = cache.join(format!("webrtc-{target}.zip"));
    let status = Command::new("curl")
        .args([
            "--proto",
            "=https",
            "--tlsv1.2",
            "-fsSL",
            "--retry",
            "3",
            "-o",
        ])
        .arg(&archive)
        .arg(&url)
        .status()
        .context("Cannot run curl")?;
    ensure!(status.success(), "Cannot download {url}");
    let license = stdout(
        Command::new("unzip")
            .arg("-p")
            .arg(&archive)
            .arg(format!("{target}/LICENSE.md")),
    )
    .with_context(|| format!("No LICENSE.md in {url}"))?;
    ensure!(!license.trim().is_empty(), "Empty LICENSE.md in {url}");
    fs::remove_file(&archive)?;
    fs::write(&cached, &license)?;
    Ok(license)
}

/// Splits libwebrtc's `LICENSE.md`: a `# component` heading followed by its text in a code
/// fence, repeated. Anything else is an error, so that no text gets lost silently.
fn license_sections(license: &str) -> Result<Vec<Section>> {
    let license = license.replace("\r\n", "\n");
    let mut lines = license.lines();
    let mut sections = Vec::new();
    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        let name = line
            .strip_prefix("# ")
            .with_context(|| format!("Expected a heading, found {line:?}"))?;
        ensure!(lines.next() == Some("```"), "No code fence after {name:?}");
        let mut text = Vec::new();
        loop {
            match lines.next() {
                Some("```") => break,
                Some(line) => text.push(line),
                None => bail!("Unclosed code fence in {name:?}"),
            }
        }
        sections.push(Section {
            name: name.trim().to_owned(),
            // The script that writes this file escapes the texts as HTML.
            text: decode_entities(&text.join("\n")),
        });
    }
    ensure!(
        sections.iter().any(|section| section.name == "webrtc"),
        "No license for webrtc itself"
    );
    Ok(sections)
}

/// Lists every distinct license text once, with the builds that carry it.
fn merge(builds: Vec<(&'static str, Vec<Section>)>) -> Vec<Component> {
    let mut components: Vec<Component> = Vec::new();
    for (target, sections) in builds {
        for section in sections {
            match components.iter_mut().find(|c| c.section == section) {
                Some(component) => component.targets.push(target),
                None => components.push(Component {
                    section,
                    targets: vec![target],
                }),
            }
        }
    }
    components
}

fn webrtc_section(tag: &str, components: &[Component]) -> String {
    let mut out = format!(
        "## libwebrtc

Diddy statically links the prebuilt [libwebrtc](https://webrtc.googlesource.com/src/) of
[livekit/rust-sdks](https://github.com/livekit/rust-sdks/releases/tag/{tag}) (release
`{tag}`). Below is the `LICENSE.md` of those builds, covering WebRTC and the code bundled in
it, each text with the platforms whose build carries it.
"
    );
    for component in components {
        out.push_str(&format!(
            "\n### {}\n\nIn: {}\n\n{}",
            component.section.name,
            component.targets.join(", "),
            fenced(&component.section.text)
        ));
    }
    out
}

/// The licenses of the fonts compiled into the app: every `LICENSE-<family>.txt` of `directory`
/// with the font files it covers.
fn font_section(directory: &Path) -> Result<String> {
    let mut names = Vec::new();
    for entry in
        fs::read_dir(directory).with_context(|| format!("Cannot read {}", directory.display()))?
    {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    let mut out = String::from("## Fonts\n\nThe fonts compiled into Diddy.\n");
    for (license, fonts) in licensed_fonts(&names)? {
        let path = directory.join(&license);
        let text =
            fs::read_to_string(&path).with_context(|| format!("Cannot read {}", path.display()))?;
        out.push_str(&format!(
            "\n### {}\n\n{}",
            fonts.join(", "),
            fenced(&text.replace("\r\n", "\n"))
        ));
    }
    Ok(out)
}

/// Pairs each `LICENSE-<family>.txt` with the fonts whose names start with `<family>`. A font
/// without a license and a license without a font are errors.
fn licensed_fonts(names: &[String]) -> Result<Vec<(String, Vec<String>)>> {
    let mut licensed: Vec<(String, &str, Vec<String>)> = names
        .iter()
        .filter_map(|name| {
            let family = name.strip_prefix("LICENSE-")?.strip_suffix(".txt")?;
            Some((name.clone(), family, Vec::new()))
        })
        .collect();
    for font in names.iter().filter(|name| !name.starts_with("LICENSE-")) {
        let (_, _, fonts) = licensed
            .iter_mut()
            .find(|(_, family, _)| font.starts_with(family))
            .with_context(|| format!("No LICENSE-<family>.txt for the font {font}"))?;
        fonts.push(font.clone());
    }
    licensed
        .into_iter()
        .map(|(license, _, fonts)| {
            ensure!(!fonts.is_empty(), "{license} covers no font");
            Ok((license, fonts))
        })
        .collect()
}

/// The license files of the libraries in [`VENDORED`], from the crate sources the build uses.
fn vendored_section(metadata: &Metadata) -> Result<String> {
    let mut out = String::from(
        "## C and C++ libraries compiled in

Libraries that come with the source of a Rust crate and are compiled into Diddy.
",
    );
    for library in &VENDORED {
        let mut packages: Vec<&Package> = metadata
            .packages
            .iter()
            .filter(|package| package.name == library.package)
            .collect();
        ensure!(
            !packages.is_empty(),
            "{} is no longer a dependency: update crates/xtask/src/notices.rs",
            library.package
        );
        packages.sort_by(|a, b| a.version.cmp(&b.version));
        for package in packages {
            let directory = package
                .manifest_path
                .parent()
                .context("Manifest without a directory")?;
            let read = |file: &str| {
                let path = directory.join(file);
                fs::read(&path)
                    .map(|bytes| String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
                    .with_context(|| format!("Cannot read {}", path.display()))
            };
            out.push_str(&format!(
                "\n### {} ({} {})\n\n{}\n",
                library.title, package.name, package.version, library.about
            ));
            if library.package == "freetype-sys" {
                let header = read("freetype2/include/freetype/freetype.h")?;
                let year = copyright_year(&header).context("No copyright year in freetype.h")?;
                out.push_str(&format!(
                    "\nPortions of this software are copyright © {year} The FreeType Project \
                     (www.freetype.org). All rights reserved.\n"
                ));
            }
            for file in library.files {
                out.push_str(&format!("\n`{file}`:\n\n{}", fenced(&read(file)?)));
            }
        }
    }
    Ok(out)
}

/// The last year of the first `Copyright (C) <from>-<to>` line.
fn copyright_year(source: &str) -> Option<String> {
    let (_, rest) = source.split_once("Copyright (C) ")?;
    let years = rest.split_whitespace().next()?;
    let year = years.rsplit('-').next()?;
    (year.len() == 4 && year.chars().all(|c| c.is_ascii_digit())).then(|| year.to_owned())
}

/// The notices of the standard library, which is linked into the binary but is no dependency
/// in `Cargo.lock`. The `rustc` component of the toolchain ships them.
fn rust_notices() -> Result<String> {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let sysroot = stdout(Command::new(rustc).args(["--print", "sysroot"]))?;
    let docs = Path::new(sysroot.trim()).join("share/doc/rust");
    let read = |file: PathBuf| {
        fs::read_to_string(&file).with_context(|| format!("Cannot read {}", file.display()))
    };
    let mut out = format!(
        "## Rust standard library

Diddy statically links the Rust standard library. These are the notices its toolchain ships
(`COPYRIGHT-library.html`, as text), followed by the license texts they refer to.

{}",
        fenced(&html_to_text(&read(docs.join("COPYRIGHT-library.html"))?))
    );
    for license in RUST_LICENSES {
        let text = read(docs.join("licenses").join(format!("{license}.txt")))?;
        out.push_str(&format!("\n### {license}\n\n{}", fenced(&text)));
    }
    Ok(out)
}

/// The text of a simple HTML page: tags dropped, entities decoded, indentation outside `<pre>`
/// and runs of blank lines removed.
fn html_to_text(html: &str) -> String {
    let mut rest = html.find("<body").map_or(html, |start| &html[start..]);
    let mut text = String::new();
    let mut preformatted = false;
    while !rest.is_empty() {
        if let Some(tag) = rest.strip_prefix('<') {
            let (tag, after) = tag.split_once('>').unwrap_or((tag, ""));
            match tag.split_whitespace().next() {
                Some("pre") => preformatted = true,
                Some("/pre") => preformatted = false,
                Some("li") => text.push_str("- "),
                _ => {}
            }
            rest = after;
            continue;
        }
        let end = rest.find('<').unwrap_or(rest.len());
        let (chunk, after) = rest.split_at(end);
        if preformatted {
            text.push_str(&decode_entities(chunk));
        } else {
            for (index, line) in chunk.split('\n').enumerate() {
                if index > 0 {
                    text.push('\n');
                    text.push_str(&decode_entities(line.trim_start()));
                } else {
                    text.push_str(&decode_entities(line));
                }
            }
        }
        rest = after;
    }
    let mut lines: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim_end) {
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_owned()
}

fn decode_entities(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let decoded = rest.find(';').and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                number => {
                    let number = number.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_notice_file(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) => (stem, Some(extension)),
        None => (name.as_str(), None),
    };
    let notice = stem == "NOTICE"
        || stem == "NOTICES"
        || stem.starts_with("NOTICE-")
        || stem.starts_with("NOTICE_");
    notice && matches!(extension, None | Some("MD" | "TXT"))
}

/// Every `NOTICE` file in the sources of the dependencies, for git dependencies also those
/// further up in their repository.
fn notice_files(metadata: &Metadata) -> Result<Vec<Notice>> {
    let mut packages: Vec<&Package> = metadata
        .packages
        .iter()
        .filter(|package| package.source.is_some())
        .collect();
    packages.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));

    let mut notices: Vec<Notice> = Vec::new();
    for package in packages {
        let directory = package
            .manifest_path
            .parent()
            .context("Manifest without a directory")?;
        let mut files = Vec::new();
        find_notices(directory, true, &mut files)?;
        let is_git = package
            .source
            .as_deref()
            .is_some_and(|source| source.starts_with("git+"));
        // Cargo marks the root of a checkout with `.cargo-ok`.
        if is_git && !directory.join(".cargo-ok").exists() {
            for parent in directory.ancestors().skip(1) {
                find_notices(parent, false, &mut files)?;
                if parent.join(".cargo-ok").exists() || parent.join(".git").exists() {
                    break;
                }
            }
        }
        files.sort();
        for file in files {
            let text = String::from_utf8_lossy(&fs::read(&file)?).replace("\r\n", "\n");
            let name = file
                .strip_prefix(directory)
                .ok()
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .or_else(|| Some(file.file_name()?.to_string_lossy().into_owned()))
                .context("NOTICE file without a name")?;
            notices.push(Notice {
                package: format!("{} {}", package.name, package.version),
                file: name,
                text,
            });
        }
    }
    Ok(notices)
}

fn find_notices(directory: &Path, recurse: bool, found: &mut Vec<PathBuf>) -> Result<()> {
    let entries =
        fs::read_dir(directory).with_context(|| format!("Cannot read {}", directory.display()))?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if recurse && name != "target" && name != ".git" {
                find_notices(&entry.path(), recurse, found)?;
            }
        } else if kind.is_file() && is_notice_file(&name) {
            found.push(entry.path());
        }
    }
    Ok(())
}

fn notice_section(notices: &[Notice]) -> String {
    let mut out = String::from(
        "## NOTICE files

The `NOTICE` files that dependencies ship (Apache License 2.0, section 4(d)).
",
    );
    for notice in notices {
        out.push_str(&format!(
            "\n### {} ({})\n\n{}",
            notice.package,
            notice.file,
            fenced(&notice.text)
        ));
    }
    out
}

/// The license texts of the Cargo dependencies, as cargo-about renders `about.hbs`.
fn cargo_about(root: &Path, scratch: &Path) -> Result<String> {
    let status = cargo()
        .args([
            "about",
            "generate",
            "--workspace",
            "--all-features",
            "--locked",
        ])
        .args(["--fail", "about.hbs", "-o"])
        .arg(scratch)
        .current_dir(root)
        .status()
        .context("Cannot run cargo")?;
    ensure!(
        status.success(),
        "cargo about failed (is cargo-about installed? the version is in \
         .github/workflows/release-inputs.yml)"
    );
    fs::read_to_string(scratch).context("cargo about wrote no output")
}

/// The earlier output of cargo-about to take, named by `CRATES_NOTICES`. Unset or empty: none.
fn reused_crates(variable: Option<&OsStr>) -> Option<&Path> {
    variable.filter(|value| !value.is_empty()).map(Path::new)
}

fn read_reused(file: &Path) -> Result<String> {
    let text = fs::read_to_string(file)
        .with_context(|| format!("Cannot read CRATES_NOTICES {}", file.display()))?;
    ensure!(
        !text.trim().is_empty(),
        "CRATES_NOTICES {} is empty",
        file.display()
    );
    println!("reused the crate notices of {}", file.display());
    Ok(text)
}

/// A Markdown code block that `text` cannot break out of.
fn fenced(text: &str) -> String {
    let longest = text
        .lines()
        .map(|line| line.trim_start().chars().take_while(|c| *c == '`').count())
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(3) + 1);
    format!("{fence}text\n{}\n{fence}\n", text.trim_end())
}

/// The cargo that runs this xtask.
fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn stdout(command: &mut Command) -> Result<String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command
        .output()
        .with_context(|| format!("Cannot run {program}"))?;
    ensure!(
        output.status.success(),
        "{program} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    String::from_utf8(output.stdout).with_context(|| format!("{program} printed no UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(name: &str, text: &str) -> Section {
        Section {
            name: name.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn reads_the_tag_of_the_prebuilt_libwebrtc() {
        let code = "pub const SCRATH_PATH: &str = \"x\";\npub const WEBRTC_TAG: &str = \"webrtc-a6e4448\";\n";
        assert_eq!(webrtc_tag(code).as_deref(), Some("webrtc-a6e4448"));
        assert_eq!(webrtc_tag("const OTHER: &str = \"x\";"), None);
        assert_eq!(webrtc_tag("const WEBRTC_TAG: &str = \"../x\";"), None);
    }

    #[test]
    fn splits_the_license_file_with_either_line_ending() {
        let unix = "# webrtc\n```\nCopyright\n\n# not a heading\n```\n\n# zlib\n```\nZ\n```\n\n";
        let expected = vec![
            section("webrtc", "Copyright\n\n# not a heading"),
            section("zlib", "Z"),
        ];
        assert_eq!(license_sections(unix).unwrap(), expected);
        assert_eq!(
            license_sections(&unix.replace('\n', "\r\n")).unwrap(),
            expected
        );
    }

    #[test]
    fn rejects_a_license_file_it_would_only_partly_read() {
        for license in [
            "",
            "# zlib\n```\nZ\n```\n",
            "# webrtc\n```\nunclosed",
            "# webrtc\nno fence",
            "# webrtc\n```\nW\n```\nstray text\n",
        ] {
            assert!(license_sections(license).is_err(), "{license:?}");
        }
    }

    #[test]
    fn decodes_the_escaped_license_texts() {
        let sections = license_sections("# webrtc\n```\nthe &quot;Program&#x27;s&quot;\n```\n");
        assert_eq!(sections.unwrap()[0].text, "the \"Program's\"");
    }

    #[test]
    fn every_font_needs_a_license_and_every_license_a_font() {
        let names = |list: &[&str]| -> Vec<String> { list.iter().map(|n| (*n).into()).collect() };
        let paired = licensed_fonts(&names(&[
            "IBMPlexMono-Bold.ttf",
            "Inter-Bold.ttf",
            "LICENSE-IBMPlex.txt",
            "LICENSE-Inter.txt",
        ]))
        .unwrap();
        assert_eq!(
            paired,
            [
                (
                    "LICENSE-IBMPlex.txt".to_owned(),
                    names(&["IBMPlexMono-Bold.ttf"])
                ),
                ("LICENSE-Inter.txt".to_owned(), names(&["Inter-Bold.ttf"])),
            ]
        );
        assert!(licensed_fonts(&names(&["Other.ttf", "LICENSE-Inter.txt"])).is_err());
        assert!(licensed_fonts(&names(&["LICENSE-Inter.txt"])).is_err());
    }

    #[test]
    fn reads_the_year_of_the_freetype_credit() {
        let header = " *\n * Copyright (C) 1996-2023 by\n * David Turner\n";
        assert_eq!(copyright_year(header).as_deref(), Some("2023"));
        assert_eq!(copyright_year("no notice"), None);
    }

    #[test]
    fn merges_equal_texts_of_several_builds() {
        let merged = merge(vec![
            ("Linux", vec![section("webrtc", "W"), section("a", "1")]),
            ("macOS", vec![section("webrtc", "W"), section("a", "2")]),
        ]);
        let summary: Vec<_> = merged
            .iter()
            .map(|c| (c.section.text.as_str(), c.targets.clone()))
            .collect();
        assert_eq!(
            summary,
            [
                ("W", vec!["Linux", "macOS"]),
                ("1", vec!["Linux"]),
                ("2", vec!["macOS"]),
            ]
        );
    }

    #[test]
    fn turns_the_standard_library_notices_into_text() {
        let html = "<html><head><title>no</title></head>\n<body>\n  <h2 id=\"x\">Crates</h2>\n\n\n\n    <p><b>Authors:</b> A &#60;a@b&#62; &amp; B</p>\n<pre>\n  indented &#34;text&#34; &#x27;here&#x27; & there\n</pre>\n</body></html>";
        assert_eq!(
            html_to_text(html),
            "Crates\n\nAuthors: A <a@b> & B\n\n  indented \"text\" 'here' & there"
        );
    }

    #[test]
    fn recognises_notice_files() {
        for name in [
            "NOTICE",
            "NOTICE.md",
            "notice.txt",
            "NOTICES.md",
            "NOTICE-APACHE",
        ] {
            assert!(is_notice_file(name), "{name}");
        }
        for name in ["notice.rs", "NOTICEBOARD", "LICENSE", "notices.json"] {
            assert!(!is_notice_file(name), "{name}");
        }
    }

    #[test]
    fn takes_earlier_crate_notices_only_when_a_file_is_named() {
        assert_eq!(reused_crates(None), None);
        assert_eq!(reused_crates(Some(OsStr::new(""))), None);
        assert_eq!(
            reused_crates(Some(OsStr::new("target/notices/crates.md"))),
            Some(Path::new("target/notices/crates.md"))
        );
    }

    #[test]
    fn a_code_block_cannot_be_closed_by_its_content() {
        assert_eq!(fenced("a\n"), "````text\na\n````\n");
        assert_eq!(fenced("````\nb"), "`````text\n````\nb\n`````\n");
    }

    #[test]
    fn the_header_names_the_source_of_the_build() {
        let header = header("1.2.3", "abc123", "webrtc-1");
        assert!(header.contains(&format!("{REPOSITORY}/tree/abc123")));
        assert!(header.contains("set-version 1.2.3"));
        assert!(header.contains("rust-sdks/tree/webrtc-1/"));
    }
}
