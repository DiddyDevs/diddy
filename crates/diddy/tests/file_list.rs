//! Which files a copied list names: the rule that `vendor/gpui_platform_linux` adds to GPUI's
//! clipboard. That crate is not part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

use std::path::PathBuf;

#[path = "../../../vendor/gpui_platform_linux/src/linux/file_list.rs"]
mod rules;

use rules::{files_of_uri_list, paths_as_text};

fn files(paths: &[&str]) -> Option<Vec<PathBuf>> {
    Some(paths.iter().map(PathBuf::from).collect())
}

#[test]
fn file_managers_copy_files() {
    let one = files(&["/home/ava/My garden.png"]);
    for list in [
        "file:///home/ava/My%20garden.png",
        // Lines end in CR LF, also the last one. Some programs add a zero byte.
        "file:///home/ava/My%20garden.png\r\n",
        "file:///home/ava/My%20garden.png\r\n\0",
        "# copied by a file manager\r\nfile:///home/ava/My%20garden.png\r\n",
        "file://localhost/home/ava/My%20garden.png",
    ] {
        assert_eq!(files_of_uri_list(list), one, "{list:?}");
    }
    assert_eq!(
        files_of_uri_list("file:///tmp/a.txt\r\nfile:///tmp/%C3%A4.txt\r\n"),
        files(&["/tmp/a.txt", "/tmp/ä.txt"])
    );
}

#[test]
fn a_list_of_anything_else_stays_text() {
    for list in [
        "",
        "# nothing\r\n",
        "https://example.org/a.png",
        "sftp://example.org/home/ava/a.png",
        "file://nas/share/a.png",
        "/home/ava/a.png",
        // Half of what was copied would be missing.
        "file:///tmp/a.txt\r\nhttps://example.org/b.txt",
    ] {
        assert_eq!(files_of_uri_list(list), None, "{list:?}");
    }
}

#[test]
fn a_field_without_files_gets_their_paths() {
    let files = files_of_uri_list("file:///tmp/a.txt\r\nfile:///tmp/b%20c.txt\r\n");
    assert_eq!(
        paths_as_text(&files.expect("two files")),
        "/tmp/a.txt\n/tmp/b c.txt"
    );
}
