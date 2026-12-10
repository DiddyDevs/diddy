//! Files waiting to be sent: picked with the attach button, dropped onto the
//! room or pasted from the clipboard. They sit in a bar above the composer
//! until the user sends them (Enter), so a stray paste does not upload at once.
//! The text in the composer becomes the caption of the first file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use diddy_core::{AttachmentRequest, AttachmentSource, check_upload_size, format_size};
use gpui::prelude::*;
use gpui::{
    ClipboardEntry, ClipboardItem, Context, ElementId, Entity, EventEmitter, Image, ImageFormat,
    ImageSource, ObjectFit, PathPromptOptions, SharedString, Window, div, img, px,
};

use crate::components::{Button, h_flex, v_flex};
use crate::media_model::is_previewable_image;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// Most files that can wait at once; pasting a whole folder should not stall the UI.
const MAX_STAGED: usize = 10;
const THUMB: f32 = 48.;

enum Preview {
    Path(PathBuf),
    Image(Arc<Image>),
}

struct Staged {
    id: u64,
    name: String,
    size: u64,
    source: AttachmentSource,
    preview: Option<Preview>,
}

/// The kind of thing on the clipboard, which decides what Paste does.
#[derive(Debug, PartialEq, Eq)]
pub enum ClipboardContent {
    /// Ordinary text: the composer inserts it.
    Text,
    /// A picture (screenshot, "copy image").
    Image,
    /// Files copied in a file manager.
    Files,
}

/// A picture or files win over text: copying an image from a browser also puts
/// its URL on the clipboard, and what the user wants is the picture. Files
/// copied in a file manager come with their paths as text, which nobody wants.
pub fn classify_clipboard(entries: &[ClipboardEntry]) -> ClipboardContent {
    if entries
        .iter()
        .any(|e| matches!(e, ClipboardEntry::ExternalPaths(p) if !p.paths().is_empty()))
    {
        ClipboardContent::Files
    } else if entries.iter().any(|e| {
        matches!(e, ClipboardEntry::Image(image) if image.format != ImageFormat::Svg && !image.bytes.is_empty())
    }) {
        ClipboardContent::Image
    } else {
        ClipboardContent::Text
    }
}

/// `pasted-image.png`, numbered when several are pasted in one go.
fn pasted_name(format: ImageFormat, index: usize) -> String {
    let ext = format.extension();
    if index == 0 {
        format!("pasted-image.{ext}")
    } else {
        format!("pasted-image-{}.{ext}", index + 1)
    }
}

#[derive(Clone, Debug)]
pub enum AttachmentsEvent {
    /// Files were added or removed.
    Changed,
    /// Something was sent; the timeline should follow.
    Sent,
}

impl EventEmitter<AttachmentsEvent> for Attachments {}

pub struct Attachments {
    state: Entity<AppState>,
    staged: Vec<Staged>,
    next_id: u64,
    /// Last problem, shown until dismissed or the next action.
    notice: Option<String>,
    /// `Some(None)` once asked and the server does not say.
    max_upload: Option<Option<u64>>,
    /// The room the files are meant for; they are dropped when it changes.
    room: Option<String>,
}

impl Attachments {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, state, cx| {
            let selected = state.read(cx).selected_room.clone();
            if selected != this.room {
                this.room = selected;
                this.clear(cx);
            }
        })
        .detach();
        Self {
            room: state.read(cx).selected_room.clone(),
            state,
            staged: Vec::new(),
            next_id: 0,
            notice: None,
            max_upload: None,
        }
    }

    pub fn has_staged(&self) -> bool {
        !self.staged.is_empty()
    }

    /// Asks the homeserver for its upload limit, once.
    fn load_limit(&mut self, cx: &mut Context<Self>) {
        if self.max_upload.is_some() {
            return;
        }
        // Mark as asked so a burst of drops does not ask repeatedly.
        self.max_upload = Some(None);
        let request = self.state.read(cx).core().max_upload_size();
        cx.spawn(async move |this, cx| {
            let limit = request.await.ok().flatten();
            this.update(cx, |this, cx| {
                this.max_upload = Some(limit);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the system file dialog and stages what the user picks.
    pub fn pick_files(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => this.stage_paths(&paths, cx),
                Ok(Err(err)) => {
                    this.notice = Some(format!("Could not open the file dialog: {err:#}"));
                    cx.notify();
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Stages files from disk (picked or dropped). Folders are ignored.
    pub fn stage_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        self.load_limit(cx);
        self.notice = None;
        for path in paths {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let metadata = match std::fs::metadata(path) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => {
                    self.notice = Some(format!("{name} is a folder; only files can be sent."));
                    continue;
                }
                Err(err) => {
                    self.notice = Some(format!("Could not read {name}: {err}"));
                    continue;
                }
            };
            let preview = is_previewable_image(name).then(|| Preview::Path(path.clone()));
            self.stage(
                name.to_owned(),
                metadata.len(),
                AttachmentSource::Path(path.clone()),
                preview,
            );
        }
        cx.emit(AttachmentsEvent::Changed);
        cx.notify();
    }

    /// Stages whatever pictures and files are on the clipboard. Returns
    /// whether it took anything, so the caller knows to skip the text paste.
    pub fn stage_clipboard(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        match classify_clipboard(&item.entries) {
            ClipboardContent::Text => false,
            ClipboardContent::Files => {
                let paths: Vec<PathBuf> = item
                    .entries
                    .iter()
                    .filter_map(|e| match e {
                        ClipboardEntry::ExternalPaths(p) => Some(p.paths().to_vec()),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                self.stage_paths(&paths, cx);
                true
            }
            ClipboardContent::Image => {
                self.load_limit(cx);
                self.notice = None;
                let images = item.entries.iter().filter_map(|e| match e {
                    ClipboardEntry::Image(image) if image.format != ImageFormat::Svg => Some(image),
                    _ => None,
                });
                for (index, image) in images.enumerate() {
                    self.stage(
                        pasted_name(image.format, index),
                        image.bytes.len() as u64,
                        AttachmentSource::Bytes {
                            filename: pasted_name(image.format, index),
                            bytes: image.bytes.clone(),
                        },
                        Some(Preview::Image(Arc::new(image.clone()))),
                    );
                }
                cx.emit(AttachmentsEvent::Changed);
                cx.notify();
                true
            }
        }
    }

    fn stage(
        &mut self,
        name: String,
        size: u64,
        source: AttachmentSource,
        preview: Option<Preview>,
    ) {
        if self.staged.len() >= MAX_STAGED {
            self.notice = Some(format!(
                "At most {MAX_STAGED} files can be attached at once."
            ));
            return;
        }
        if let Err(err) = check_upload_size(size, self.max_upload.flatten()) {
            self.notice = Some(format!("{name}: {err}"));
            return;
        }
        if size == 0 {
            self.notice = Some(format!("{name} is empty."));
            return;
        }
        self.next_id += 1;
        self.staged.push(Staged {
            id: self.next_id,
            name,
            size,
            source,
            preview,
        });
    }

    fn remove(&mut self, id: u64, cx: &mut Context<Self>) {
        self.staged.retain(|s| s.id != id);
        cx.emit(AttachmentsEvent::Changed);
        cx.notify();
    }

    /// Uploads the staged files to `room_id`, in order, `caption` under the
    /// first, which is also the one that answers `in_reply_to`. The messages appear as local echoes with progress; a failure
    /// that happens before that (too large, unreadable) shows up as a notice.
    pub fn send(
        &mut self,
        room_id: String,
        caption: Option<String>,
        in_reply_to: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.staged.is_empty() {
            return;
        }
        let core = self.state.read(cx).core().clone();
        let requests: Vec<_> = std::mem::take(&mut self.staged)
            .into_iter()
            .enumerate()
            .map(|(index, staged)| {
                (
                    staged.name,
                    AttachmentRequest {
                        source: staged.source,
                        caption: caption.clone().filter(|_| index == 0),
                        in_reply_to: in_reply_to.clone().filter(|_| index == 0),
                    },
                )
            })
            .collect();
        self.notice = None;
        cx.emit(AttachmentsEvent::Sent);
        cx.emit(AttachmentsEvent::Changed);
        cx.notify();
        cx.spawn(async move |this, cx| {
            for (name, request) in requests {
                if let Err(err) = core.send_attachment(room_id.clone(), request).await {
                    tracing::warn!("sending {name} failed: {err:#}");
                    this.update(cx, |this, cx| {
                        this.notice = Some(format!("{name}: {err:#}"));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Drops everything, e.g. when the room changes.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.staged.is_empty() && self.notice.is_none() {
            return;
        }
        self.staged.clear();
        self.notice = None;
        cx.emit(AttachmentsEvent::Changed);
        cx.notify();
    }
}

fn file_stem_badge(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.chars().take(4).collect::<String>().to_uppercase())
        .unwrap_or_else(|| "FILE".to_owned())
}

impl Render for Attachments {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if self.staged.is_empty() && self.notice.is_none() {
            return div().into_any_element();
        }
        let chips = self.staged.iter().map(|staged| {
            let id = staged.id;
            let thumb = match &staged.preview {
                Some(Preview::Path(path)) => Some(ImageSource::from(path.clone())),
                Some(Preview::Image(image)) => Some(ImageSource::from(image.clone())),
                None => None,
            };
            let badge = match &staged.source {
                AttachmentSource::Path(path) => file_stem_badge(path),
                AttachmentSource::Bytes { .. } => "IMG".to_owned(),
            };
            h_flex()
                .gap_2()
                .p_1p5()
                .items_center()
                .max_w(px(260.))
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.list_hover)
                .child(match thumb {
                    Some(source) => div()
                        .size(px(THUMB))
                        .flex_none()
                        .rounded_md()
                        .overflow_hidden()
                        .child(img(source).size(px(THUMB)).object_fit(ObjectFit::Cover))
                        .into_any_element(),
                    None => div()
                        .size(px(THUMB))
                        .flex_none()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme.primary)
                        .text_color(theme.primary_foreground)
                        .text_xs()
                        .child(badge)
                        .into_any_element(),
                })
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(staged.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format_size(staged.size)),
                        ),
                )
                .child(
                    Button::new(ElementId::named_usize("unstage", id as usize), "✕")
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| this.remove(id, cx))),
                )
        });
        v_flex()
            .px_3()
            .pt_2()
            .gap_2()
            .when_some(self.notice.clone(), |el, notice| {
                el.child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(div().flex_1().min_w_0().child(SharedString::from(notice)))
                        .child(
                            Button::new("dismiss-attachment-notice", "Dismiss")
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.notice = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(!self.staged.is_empty(), |el| {
                el.child(h_flex().gap_2().flex_wrap().children(chips))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Press Enter to send. Text you type becomes the caption."),
                    )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::ExternalPaths;

    fn image(format: ImageFormat, bytes: &[u8]) -> ClipboardEntry {
        ClipboardEntry::Image(Image::from_bytes(format, bytes.to_vec()))
    }

    fn text(text: &str) -> ClipboardEntry {
        ClipboardItem::new_string(text.to_owned()).entries.remove(0)
    }

    #[test]
    fn text_pastes_as_text() {
        assert_eq!(classify_clipboard(&[text("hello")]), ClipboardContent::Text);
        assert_eq!(classify_clipboard(&[]), ClipboardContent::Text);
    }

    #[test]
    fn a_picture_wins_over_its_url() {
        let entries = [
            text("https://example.org/cat.png"),
            image(ImageFormat::Png, b"x"),
        ];
        assert_eq!(classify_clipboard(&entries), ClipboardContent::Image);
    }

    #[test]
    fn empty_and_vector_images_are_not_attached() {
        assert_eq!(
            classify_clipboard(&[image(ImageFormat::Png, b"")]),
            ClipboardContent::Text
        );
        assert_eq!(
            classify_clipboard(&[image(ImageFormat::Svg, b"<svg/>")]),
            ClipboardContent::Text
        );
    }

    #[test]
    fn copied_files_win_over_their_paths() {
        let files = ClipboardEntry::ExternalPaths(ExternalPaths(
            [PathBuf::from("/tmp/a.txt")].into_iter().collect(),
        ));
        assert_eq!(
            classify_clipboard(&[text("/tmp/a.txt"), files]),
            ClipboardContent::Files
        );
    }

    #[test]
    fn pasted_pictures_get_numbered_names() {
        assert_eq!(pasted_name(ImageFormat::Png, 0), "pasted-image.png");
        assert_eq!(pasted_name(ImageFormat::Jpeg, 1), "pasted-image-2.jpg");
    }
}
