//! Files waiting to be sent: picked with the attach button, dropped onto the
//! room or pasted from the clipboard. They sit in a bar above the composer
//! until the user sends them (Enter), so a stray paste does not upload at once.
//! The text in the composer becomes the caption of the first file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::theme::img;
use diddy_core::{AttachmentRequest, AttachmentSource, Mention, check_upload_size, format_size};
use gpui::prelude::*;
use gpui::{
    ClipboardEntry, ClipboardItem, Context, Div, ElementId, Entity, EventEmitter, FontWeight,
    ImageFormat, ImageSource, ObjectFit, PathPromptOptions, RenderImage, SharedString, Stateful,
    Window, div, px, relative,
};

use crate::components::{Button, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_cache;
use crate::media_model::is_previewable_image;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// Most files that can wait at once; pasting a whole folder should not stall the UI.
const MAX_STAGED: usize = 10;
const THUMB: f32 = 48.;

enum Preview {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

struct Staged {
    id: u64,
    name: String,
    size: u64,
    source: AttachmentSource,
    preview: Option<Preview>,
    /// Marked with the "Spoiler" chip: sent hidden, shown blurred here.
    spoiler: bool,
    /// The blurhash that stands in for the preview while it is a spoiler;
    /// `Some(None)` while it is worked out or if the picture cannot be decoded.
    cover: Option<Option<String>>,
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
    /// The "Send" button of the board: send the files with the composer text.
    SendRequested,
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
    /// The file cards are shown (the board's header toggles them).
    open: bool,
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
        cx.on_release(|this, cx| {
            for staged in this.staged.drain(..) {
                if let Some(Preview::Ready(image)) = staged.preview {
                    cx.drop_image(image, None);
                }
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
            open: true,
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
                // Files staged while the limit was still on its way were not
                // checked against it.
                let staged = this.staged.len();
                let mut refused = None;
                this.staged
                    .retain(|s| match check_upload_size(s.size, limit) {
                        Ok(()) => true,
                        Err(err) => {
                            refused = Some(format!("{}: {err}", s.name));
                            false
                        }
                    });
                if refused.is_some() {
                    this.notice = refused;
                }
                if this.staged.len() != staged {
                    cx.emit(AttachmentsEvent::Changed);
                }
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
            prompt: Some(diddy_i18n::t!("Attach").into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => this.stage_paths(&paths, cx),
                Ok(Err(err)) => {
                    this.notice = Some(diddy_i18n::t!(
                        "Could not open the file dialog: {{error}}",
                        error = format!("{err:#}")
                    ));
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
                    self.notice = Some(diddy_i18n::t!(
                        "{{name}} is a folder; only files can be sent.",
                        name = name
                    ));
                    continue;
                }
                Err(err) => {
                    self.notice = Some(diddy_i18n::t!(
                        "Could not read {{name}}: {{error}}",
                        name = name,
                        error = err
                    ));
                    continue;
                }
            };
            let want_preview = is_previewable_image(name);
            let id = self.stage(
                name.to_owned(),
                metadata.len(),
                AttachmentSource::Path(path.clone()),
                want_preview.then_some(Preview::Loading),
            );
            if want_preview && let Some(id) = id {
                self.load_preview_from_path(id, path.clone(), cx);
            }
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
                    let bytes = image.bytes.clone();
                    let id = self.stage(
                        pasted_name(image.format, index),
                        bytes.len() as u64,
                        AttachmentSource::Bytes {
                            filename: pasted_name(image.format, index),
                            bytes: bytes.clone(),
                        },
                        Some(Preview::Loading),
                    );
                    if let Some(id) = id {
                        self.load_preview_from_bytes(id, bytes, cx);
                    }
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
    ) -> Option<u64> {
        if self.staged.len() >= MAX_STAGED {
            self.notice = Some(diddy_i18n::t!(
                "At most {{max}} files can be attached at once.",
                max = MAX_STAGED
            ));
            return None;
        }
        if let Err(err) = check_upload_size(size, self.max_upload.flatten()) {
            self.notice = Some(format!("{name}: {err}"));
            return None;
        }
        if size == 0 {
            self.notice = Some(diddy_i18n::t!("{{name}} is empty.", name = name));
            return None;
        }
        // A collapsed board would hide what was just added.
        self.open = true;
        self.next_id += 1;
        let id = self.next_id;
        self.staged.push(Staged {
            id,
            name,
            size,
            source,
            preview,
            spoiler: false,
            cover: None,
        });
        Some(id)
    }

    fn load_preview_from_path(&self, id: u64, path: PathBuf, cx: &mut Context<Self>) {
        let decoded = cx.background_spawn(async move {
            let bytes = std::fs::read(path).ok()?;
            crate::preview_shrink::decode(&bytes)
        });
        self.finish_preview(id, decoded, cx);
    }

    fn load_preview_from_bytes(&self, id: u64, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let decoded = cx.background_spawn(async move { crate::preview_shrink::decode(&bytes) });
        self.finish_preview(id, decoded, cx);
    }

    fn finish_preview(
        &self,
        id: u64,
        decoded: gpui::Task<Option<image::Frame>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let frame = decoded.await;
            let image = frame.map(|frame| Arc::new(RenderImage::new(vec![frame])));
            this.update(cx, |this, cx| {
                if let Some(staged) = this.staged.iter_mut().find(|s| s.id == id) {
                    let next = match image {
                        Some(image) => Preview::Ready(image),
                        None => Preview::Failed,
                    };
                    if let Some(Preview::Ready(old)) = staged.preview.replace(next) {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                } else if let Some(image) = image {
                    cx.drop_image(image, None);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The "Spoiler" chip of a picture: marks or unmarks it, and works out the
    /// blurred stand-in the first time.
    fn toggle_spoiler(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(staged) = self.staged.iter_mut().find(|s| s.id == id) else {
            return;
        };
        staged.spoiler = !staged.spoiler;
        cx.notify();
        if !staged.spoiler || staged.cover.is_some() {
            return;
        }
        staged.cover = Some(None);
        let source = staged.source.clone();
        let hash = cx.background_spawn(async move {
            let bytes = match source {
                AttachmentSource::Path(path) => std::fs::read(path).ok()?,
                AttachmentSource::Bytes { bytes, .. } => bytes,
            };
            diddy_core::image_blurhash(&bytes)
        });
        cx.spawn(async move |this, cx| {
            let hash = hash.await;
            this.update(cx, |this, cx| {
                if let Some(staged) = this.staged.iter_mut().find(|s| s.id == id) {
                    staged.cover = Some(hash);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn remove(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(pos) = self.staged.iter().position(|s| s.id == id) {
            let removed = self.staged.remove(pos);
            if let Some(Preview::Ready(image)) = removed.preview {
                cx.drop_image(image, None);
            }
        }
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
        mentions: Vec<Mention>,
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
                if let Some(Preview::Ready(image)) = staged.preview {
                    cx.drop_image(image, None);
                }
                (
                    staged.name,
                    AttachmentRequest {
                        source: staged.source,
                        caption: caption.clone().filter(|_| index == 0),
                        mentions: if index == 0 {
                            mentions.clone()
                        } else {
                            Vec::new()
                        },
                        in_reply_to: in_reply_to.clone().filter(|_| index == 0),
                        spoiler: staged.spoiler,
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
        for staged in self.staged.drain(..) {
            if let Some(Preview::Ready(image)) = staged.preview {
                cx.drop_image(image, None);
            }
        }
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

/// A pill button of the board header ("Send", "Remove").
fn chip(
    id: &'static str,
    label: &'static str,
    primary: bool,
    theme: &crate::theme::Theme,
) -> Stateful<Div> {
    let hover = theme.list_hover;
    div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded_full()
        .cursor_pointer()
        .text_size(fs(font_size::BODY))
        .font_weight(FontWeight::MEDIUM)
        .when(primary, |el| {
            el.border_1()
                .border_color(theme.primary)
                .text_color(theme.primary)
                .hover(move |el| el.bg(hover))
        })
        .when(!primary, |el| {
            el.bg(theme.foreground.opacity(0.06))
                .hover(move |el| el.bg(hover))
        })
        .child(label)
}

const PREVIEW_HEIGHT: f32 = 152.;
/// Width of that preview: the board minus its padding and the card's.
const PREVIEW_WIDTH: f32 = 400. - 2. * 8. - 2. * 12. - 2.;

/// A picture on its card with the "Spoiler" chip in the corner. A spoiler is
/// shown blurred (its blurhash; GPUI cannot blur a picture itself).
fn media_preview(
    staged: &Staged,
    source: Option<ImageSource>,
    theme: &crate::theme::Theme,
    cx: &mut Context<Attachments>,
) -> Div {
    let id = staged.id;
    let marked = staged.spoiler;
    let cover = staged
        .cover
        .clone()
        .flatten()
        .filter(|_| marked)
        .and_then(|hash| media_cache::blurhash_image(&hash, (PREVIEW_WIDTH, PREVIEW_HEIGHT), cx));
    let (chip_bg, chip_fg) = if marked {
        (theme.warning_container, theme.warning_on_container)
    } else {
        (theme.secondary, theme.foreground)
    };
    let hover = if marked {
        theme.warning_container.opacity(0.85)
    } else {
        theme.secondary_hover
    };
    div()
        .relative()
        .w_full()
        .h(px(PREVIEW_HEIGHT))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(gpui::black())
        .when_some(source.filter(|_| !marked), |el, source| {
            el.child(img(source).size_full().object_fit(ObjectFit::Contain))
        })
        .when_some(cover, |el, cover| {
            el.child(
                img(ImageSource::from(cover))
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        })
        .child(
            h_flex()
                .absolute()
                .bottom(px(4.))
                .left(px(4.))
                .right(px(4.))
                .justify_end()
                .child(
                    h_flex()
                        .id(ElementId::named_usize("spoiler", id as usize))
                        .h(px(24.))
                        .px(px(8.))
                        .gap(px(4.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(chip_bg)
                        .text_color(chip_fg)
                        .hover(move |el| el.bg(hover))
                        .text_size(fs(font_size::CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_spoiler(id, cx)))
                        .child(icon(Icon::EyeBlind, px(16.)))
                        .child(diddy_i18n::t!("Spoiler")),
                ),
        )
}

impl Render for Attachments {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if self.staged.is_empty() && self.notice.is_none() {
            return div().into_any_element();
        }
        let cards: Vec<_> = self
            .staged
            .iter()
            .map(|staged| {
                let id = staged.id;
                let thumb = match &staged.preview {
                    Some(Preview::Ready(image)) => Some(ImageSource::from(image.clone())),
                    Some(Preview::Loading | Preview::Failed) | None => None,
                };
                let badge = match &staged.source {
                    AttachmentSource::Path(path) => file_stem_badge(path),
                    AttachmentSource::Bytes { .. } => "IMG".to_owned(),
                };
                let remove = div()
                    .id(ElementId::named_usize("unstage", id as usize))
                    .size(px(28.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .hover({
                        let hover = theme.list_hover;
                        move |el| el.bg(hover)
                    })
                    .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Remove"), cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.remove(id, cx)))
                    .child(icon(Icon::Cross, px(16.)));
                v_flex()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(radius::ROW)
                    .bg(theme.foreground.opacity(0.05))
                    .border_1()
                    .border_color(theme.foreground.opacity(0.08))
                    .when(staged.preview.is_some(), |el| {
                        el.child(media_preview(staged, thumb, &theme, cx))
                    })
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .size(px(THUMB / 1.5))
                                    .flex_none()
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .text_size(fs(font_size::CAPTION2))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(badge),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(fs(font_size::BODY))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(staged.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(font_size::CAPTION))
                                            .text_color(theme.foreground.opacity(0.65))
                                            .child(format_size(staged.size)),
                                    ),
                            )
                            .child(remove),
                    )
            })
            .collect();
        let many = self.staged.len() > 1;
        let open = self.open;
        let header = h_flex()
            .h(px(44.))
            .flex_none()
            .px(px(8.))
            .gap(px(8.))
            .border_t_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .id("board-toggle")
                    .flex_1()
                    .h_full()
                    .gap(px(4.))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open = !this.open;
                        cx.notify();
                    }))
                    .child(icon(
                        if open {
                            Icon::ChevronTop
                        } else {
                            Icon::ChevronRight
                        },
                        px(16.),
                    ))
                    .child(
                        div()
                            .text_size(fs(font_size::BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Files")),
                    ),
            )
            .when(!self.staged.is_empty(), |el| {
                el.child(
                    chip("board-send", diddy_i18n::t!("Send"), true, &theme)
                        .child(icon(Icon::Send, px(14.)))
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(AttachmentsEvent::SendRequested);
                        })),
                )
                .when(open, |el| {
                    el.child(
                        chip(
                            "board-remove",
                            if many {
                                diddy_i18n::t!("Remove all")
                            } else {
                                diddy_i18n::t!("Remove")
                            },
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                    )
                })
            });
        v_flex()
            // Clicks and scrolling stay off the timeline underneath.
            .occlude()
            .absolute()
            .bottom(relative(1.))
            .right(px(32.))
            .mb(px(8.))
            .w(px(400.))
            .max_h(px(450.))
            .rounded(radius::PANEL)
            .overflow_hidden()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow {
                color: theme.shadow,
                offset: gpui::point(px(0.), px(4.)),
                blur_radius: px(16.),
                spread_radius: px(0.),
                inset: false,
            }])
            .when(open || self.notice.is_some(), |el| {
                el.child(
                    v_flex()
                        .id("board-content")
                        .gap(px(8.))
                        .p(px(8.))
                        .min_h_0()
                        .overflow_y_scroll()
                        .when_some(self.notice.clone(), |el, notice| {
                            el.child(
                                h_flex()
                                    .gap_2()
                                    .text_size(fs(font_size::BODY))
                                    .text_color(theme.danger)
                                    .child(
                                        div().flex_1().min_w_0().child(SharedString::from(notice)),
                                    )
                                    .child(
                                        Button::new(
                                            "dismiss-attachment-notice",
                                            diddy_i18n::t!("Dismiss"),
                                        )
                                        .ghost()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.notice = None;
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            )
                        })
                        .when(open, |el| el.children(cards)),
                )
            })
            .child(header)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::ExternalPaths;
    use gpui::Image;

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
