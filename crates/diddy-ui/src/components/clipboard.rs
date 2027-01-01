use std::path::PathBuf;
use std::sync::Arc;

use gpui::{ClipboardEntry, ClipboardItem, ImageFormat};

/// GPUI lends events to subscribers. Share the owned image buffers before
/// emitting so every subscriber can keep them, including for a later retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardPaste {
    Text(Option<String>),
    Files(Vec<PathBuf>),
    Images(Vec<(ImageFormat, Arc<Vec<u8>>)>),
}

/// Whether a pasted text can never be a message: it becomes a file rather than
/// going into the field, where it would be shaped and spell-checked as well.
pub fn too_long_to_paste(text: &str) -> bool {
    text.len() > diddy_core::MAX_CONTENT_BYTES
}

fn pasteable_image(image: &gpui::Image) -> bool {
    image.format != ImageFormat::Svg && !image.bytes.is_empty()
}

impl From<ClipboardItem> for ClipboardPaste {
    fn from(item: ClipboardItem) -> Self {
        // File managers also provide text paths, browsers an image's URL.
        let mut paths = Vec::new();
        for entry in &item.entries {
            if let ClipboardEntry::ExternalPaths(files) = entry {
                paths.extend_from_slice(files.paths());
            }
        }
        if !paths.is_empty() {
            return Self::Files(paths);
        }

        if !item
            .entries
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::Image(image) if pasteable_image(image)))
        {
            return Self::Text(item.text());
        }
        Self::Images(
            item.entries
                .into_iter()
                .filter_map(|entry| match entry {
                    ClipboardEntry::Image(image) if pasteable_image(&image) => {
                        Some((image.format, Arc::new(image.bytes)))
                    }
                    _ => None,
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ExternalPaths, Image};

    fn image(format: ImageFormat, bytes: &[u8]) -> ClipboardEntry {
        ClipboardEntry::Image(Image::from_bytes(format, bytes.to_vec()))
    }

    fn text(text: &str) -> ClipboardEntry {
        ClipboardItem::new_string(text.to_owned()).entries.remove(0)
    }

    #[test]
    fn only_a_text_that_no_message_takes_becomes_a_file() {
        let most = "a".repeat(diddy_core::MAX_CONTENT_BYTES);
        assert!(!too_long_to_paste(&most));
        assert!(too_long_to_paste(&format!("{most}a")));
    }

    #[test]
    fn text_pastes_as_text() {
        assert_eq!(
            ClipboardPaste::from(ClipboardItem::new_string("hello".into())),
            ClipboardPaste::Text(Some("hello".into()))
        );
        assert_eq!(
            ClipboardPaste::from(ClipboardItem { entries: vec![] }),
            ClipboardPaste::Text(None)
        );
    }

    #[test]
    fn empty_and_vector_images_leave_the_text_fallback() {
        let entries = vec![
            image(ImageFormat::Png, b""),
            image(ImageFormat::Svg, b"<svg/>"),
            text("fallback"),
        ];
        assert_eq!(
            ClipboardPaste::from(ClipboardItem { entries }),
            ClipboardPaste::Text(Some("fallback".into()))
        );
    }

    #[test]
    fn only_nonempty_rasters_take_attachment_numbers_in_clipboard_order() {
        let entries = vec![
            image(ImageFormat::Png, b""),
            image(ImageFormat::Png, b"first"),
            text("fallback"),
            image(ImageFormat::Svg, b"<svg/>"),
            image(ImageFormat::Jpeg, b""),
            image(ImageFormat::Jpeg, b"second"),
        ];
        assert_eq!(
            ClipboardPaste::from(ClipboardItem { entries }),
            ClipboardPaste::Images(vec![
                (ImageFormat::Png, Arc::new(b"first".to_vec())),
                (ImageFormat::Jpeg, Arc::new(b"second".to_vec())),
            ])
        );
    }

    #[test]
    fn copied_files_win_over_pictures_and_paths_as_text() {
        let path = PathBuf::from("/tmp/a.txt");
        let files =
            ClipboardEntry::ExternalPaths(ExternalPaths([path.clone()].into_iter().collect()));
        let entries = vec![text("/tmp/a.txt"), image(ImageFormat::Png, b"x"), files];
        assert_eq!(
            ClipboardPaste::from(ClipboardItem { entries }),
            ClipboardPaste::Files(vec![path])
        );
    }
}
