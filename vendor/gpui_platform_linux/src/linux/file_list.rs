//! Diddy patch: files on the clipboard. No GPUI in here, so that `crates/diddy/tests/file_list.rs`
//! can include it.

use std::path::PathBuf;

use url::Url;

/// The files of a `text/uri-list` (RFC 2483), which is how file managers copy them. `None` if it
/// names anything else: a link is copied as such a list too.
pub(crate) fn files_of_uri_list(list: &str) -> Option<Vec<PathBuf>> {
    let files = list
        .lines()
        .map(|line| line.trim_matches([' ', '\0']))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let url = Url::parse(line).ok().filter(|url| url.scheme() == "file");
            url.and_then(|url| url.to_file_path().ok())
        })
        .collect::<Option<Vec<_>>>()?;
    (!files.is_empty()).then_some(files)
}

/// What a text field gets that has no use for files: their paths, one per line.
pub(crate) fn paths_as_text(files: &[PathBuf]) -> String {
    let paths: Vec<_> = files.iter().map(|path| path.to_string_lossy()).collect();
    paths.join("\n")
}
