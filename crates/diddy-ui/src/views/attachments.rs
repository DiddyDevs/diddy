//! Files waiting to be sent: picked with the attach button, dropped onto the
//! room or pasted from the clipboard. They sit in a bar above the composer
//! until the user sends them (Enter), so a stray paste does not upload at once.
//! The text in the composer becomes the caption of the first file.
//! Each room keeps its own, see [`RoomFiles`]; an open thread has its own too.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::theme::img;
use diddy_core::chosen_files;
use diddy_core::{
    AttachmentRequest, AttachmentSource, EarlyLook, SessionState, check_upload_size, format_size,
};
use gpui::prelude::*;
use gpui::{
    ClipboardEntry, ClipboardItem, Context, Div, ElementId, Entity, EventEmitter, FontWeight,
    ImageFormat, ImageSource, ObjectFit, PathPromptOptions, RenderImage, SharedString, Window, div,
    px,
};

use crate::components::{
    Button, IconButton, IconButtonSize, Spinner, Tooltip, focus, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::media_cache;
use crate::media_model::{is_previewable_image, is_previewable_video};
use crate::room_files_model::RoomFiles;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::unsent_model::{self, Place, Unsent, UnsentFile};

/// Most files that can wait at once; pasting a whole folder should not stall the UI.
const MAX_STAGED: usize = 10;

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
    /// Begun when the file was put here, so that sending it does not have to.
    early: Option<EarlyLook>,
    preview: Option<Preview>,
    /// Marked with the "Spoiler" chip: sent hidden, shown blurred here.
    spoiler: bool,
    /// The blurhash that stands in for the preview while it is a spoiler;
    /// `Some(None)` while it is worked out or if the picture cannot be decoded.
    cover: Option<Option<String>>,
}

impl Staged {
    /// The bytes that are nowhere but here.
    fn held(&self) -> u64 {
        match &self.source {
            AttachmentSource::Path(_) => 0,
            AttachmentSource::Bytes { bytes, .. } => bytes.len() as u64,
        }
    }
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

fn unreadable(name: &str, error: &std::io::Error) -> String {
    diddy_i18n::t!(
        "Could not read {{name}}: {{error}}",
        name = name,
        error = error
    )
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

/// Whether a card shows a picture of the file.
fn has_preview(name: &str) -> bool {
    is_previewable_image(name) || is_previewable_video(name)
}

/// The picture of a file, still encoded: itself, or one out of a video. Blocking.
fn picture_of(source: AttachmentSource, film: bool) -> Option<Vec<u8>> {
    if film {
        diddy_core::video_poster(source)
    } else {
        source.read()
    }
}

#[derive(Clone, Debug)]
pub enum AttachmentsEvent {
    /// Files were added or removed.
    Changed,
    /// Something was sent; the timeline should follow.
    Sent,
    /// These files, and the text if the first is one of them, were not sent.
    NotSent(Box<(Place, Unsent)>),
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
    /// The room the files are meant for.
    room: Option<String>,
    /// The first message of the thread they are meant for.
    thread: Option<String>,
    /// The files of the other rooms, for when they are open again.
    others: RoomFiles<Staged>,
    /// The file cards are shown (the board's header toggles them).
    open: bool,
}

impl Attachments {
    /// For the open room, whichever that is.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let room = state.read(cx).selected_room.clone();
        cx.observe(&state, |this, state, cx| {
            let selected = state.read(cx).selected_room.clone();
            if selected != this.room {
                this.change_room(selected, cx);
            }
            if !matches!(state.read(cx).session, SessionState::LoggedIn { .. }) {
                this.others.clear();
            }
        })
        .detach();
        Self::waiting_for(room, None, cx)
    }

    /// For one thread. They are gone when it is closed.
    pub fn in_thread(room: String, root: String, cx: &mut Context<Self>) -> Self {
        Self::waiting_for(Some(room), Some(root), cx)
    }

    fn waiting_for(room: Option<String>, thread: Option<String>, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            for staged in this.staged.drain(..) {
                if let Some(Preview::Ready(image)) = staged.preview {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        Self {
            room,
            thread,
            others: RoomFiles::default(),
            state: AppState::global(cx),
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
                let mut dropped_images = Vec::new();
                this.staged
                    .retain(|s| match check_upload_size(s.size, limit) {
                        Ok(()) => true,
                        Err(err) => {
                            refused = Some(format!("{}: {err}", s.name));
                            if let Some(Preview::Ready(image)) = &s.preview {
                                dropped_images.push(image.clone());
                            }
                            false
                        }
                    });
                for image in dropped_images {
                    cx.drop_image(image, None);
                }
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
        let picked = crate::choose_files(
            cx,
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(diddy_i18n::t!("Attach").into()),
            },
        );
        // A dialog that went away without an answer is one that was closed.
        self.stage_picked(async move { picked.await.unwrap_or(Ok(None)) }, cx);
    }

    /// Opens the photo library and stages what the user picks.
    pub fn pick_photos(&mut self, cx: &mut Context<Self>) {
        if let Some(library) = cx.try_global::<crate::PhotoLibrary>() {
            let picked = (library.0)(true);
            self.stage_picked(picked, cx);
        }
    }

    fn stage_picked(
        &self,
        picked: impl Future<Output = crate::PickedFiles> + 'static,
        cx: &mut Context<Self>,
    ) {
        let room = self.room.clone();
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| match result {
                Ok(Some(paths)) => {
                    let open = this.room.as_deref();
                    let paths = this.others.picked(room.as_deref(), open, paths);
                    if !paths.is_empty() {
                        this.stage_paths(&paths, cx);
                    }
                }
                Err(err) => {
                    this.notice = Some(diddy_i18n::t!(
                        "Could not open the file dialog: {{error}}",
                        error = format!("{err:#}")
                    ));
                    cx.notify();
                }
                Ok(None) => {}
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
            let size = match file_size(name, path) {
                Ok(size) => size,
                Err(problem) => {
                    self.notice = Some(problem);
                    continue;
                }
            };
            let source = match AttachmentSource::chosen(path, name) {
                Ok(source) => source,
                Err(err) => {
                    self.notice = Some(unreadable(name, &err));
                    continue;
                }
            };
            let preview = has_preview(name).then(|| source.clone());
            let id = self.stage(
                name.to_owned(),
                size,
                source,
                preview.is_some().then_some(Preview::Loading),
                cx,
            );
            if let Some((id, source)) = id.zip(preview) {
                self.load_preview(id, source, cx);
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
                    let source = AttachmentSource::Bytes {
                        filename: pasted_name(image.format, index),
                        bytes: image.bytes.clone(),
                    };
                    let id = self.stage(
                        pasted_name(image.format, index),
                        image.bytes.len() as u64,
                        source.clone(),
                        Some(Preview::Loading),
                        cx,
                    );
                    if let Some(id) = id {
                        self.load_preview(id, source, cx);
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
        cx: &Context<Self>,
    ) -> Option<u64> {
        if self.staged.len() >= MAX_STAGED {
            self.notice = Some(diddy_i18n::t!(
                "At most {{max}} files can be attached at once.",
                max = MAX_STAGED
            ));
            return None;
        }
        if let Err(problem) = check_size(&name, size, self.max_upload.flatten()) {
            self.notice = Some(problem);
            return None;
        }
        Some(self.push_staged(name, size, source, preview, cx))
    }

    fn push_staged(
        &mut self,
        name: String,
        size: u64,
        source: AttachmentSource,
        preview: Option<Preview>,
        cx: &Context<Self>,
    ) -> u64 {
        // A collapsed board would hide what was just added.
        self.open = true;
        self.next_id += 1;
        let id = self.next_id;
        let early = self.state.read(cx).core().look_early(&source);
        self.staged.push(Staged {
            id,
            name,
            size,
            source,
            early,
            preview,
            spoiler: false,
            cover: None,
        });
        id
    }

    /// Puts files back that could not be sent. They are not checked again: the
    /// workspace says why they are back, and they can be sent once that is
    /// solved.
    pub fn stage_again(&mut self, files: Vec<UnsentFile>, cx: &mut Context<Self>) {
        for file in files {
            let pasted = matches!(file.source, AttachmentSource::Bytes { .. });
            let preview = (pasted || has_preview(&file.name)).then_some(Preview::Loading);
            let load = preview.is_some();
            let source = file.source.clone();
            let id = self.push_staged(file.name, file.size, file.source, preview, cx);
            if load {
                self.load_preview(id, source, cx);
            }
            if file.spoiler {
                self.toggle_spoiler(id, cx);
            }
        }
        cx.emit(AttachmentsEvent::Changed);
        cx.notify();
    }

    fn is_film(&self, id: u64) -> bool {
        (self.staged.iter()).any(|staged| staged.id == id && is_previewable_video(&staged.name))
    }

    fn load_preview(&self, id: u64, source: AttachmentSource, cx: &mut Context<Self>) {
        let film = self.is_film(id);
        let decoded = cx.background_spawn(async move {
            crate::preview_shrink::decode(&picture_of(source, film)?, crate::preview_shrink::side())
        });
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
        self.load_cover(id, source, cx);
    }

    fn load_cover(&self, id: u64, source: AttachmentSource, cx: &mut Context<Self>) {
        let film = self.is_film(id);
        let hash =
            cx.background_spawn(
                async move { diddy_core::image_blurhash(&picture_of(source, film)?) },
            );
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
    /// first, with the mentions and the reply of `written`, the message it was
    /// made of. The messages appear as local echoes with progress; what fails
    /// before that (too large, unreadable) comes back as
    /// [`AttachmentsEvent::NotSent`].
    pub fn send(
        &mut self,
        room_id: String,
        caption: Option<String>,
        written: Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.staged.is_empty() {
            return;
        }
        let core = self.state.read(cx).core().clone();
        let plain = !crate::settings::markdown(cx);
        let (files, early): (Vec<_>, Vec<_>) = std::mem::take(&mut self.staged)
            .into_iter()
            .map(|staged| {
                if let Some(Preview::Ready(image)) = staged.preview {
                    cx.drop_image(image, None);
                }
                let file = UnsentFile {
                    name: staged.name,
                    size: staged.size,
                    source: staged.source,
                    spoiler: staged.spoiler,
                };
                (file, staged.early)
            })
            .unzip();
        let mut with_first = Some((caption, written.mentions.clone(), written.mode.reply_id()));
        let requests = files
            .iter()
            .zip(early)
            .map(|(file, early)| {
                let (caption, mentions, in_reply_to) = with_first.take().unwrap_or_default();
                AttachmentRequest {
                    source: file.source.clone(),
                    early,
                    caption,
                    plain,
                    mentions,
                    in_reply_to,
                    spoiler: file.spoiler,
                }
            })
            .collect();
        let place = Place::new(&room_id, self.thread.as_deref(), cx);
        self.notice = None;
        cx.emit(AttachmentsEvent::Sent);
        cx.emit(AttachmentsEvent::Changed);
        cx.notify();
        let failures = core.send_attachments(room_id, self.thread.clone(), requests);
        cx.spawn_in(window, async move |this, cx| {
            let mut first_sent = true;
            let mut failed = Vec::new();
            while let Ok((index, err)) = failures.recv().await {
                let file = files[index].clone();
                tracing::warn!("sending {} failed: {err:#}", file.name);
                first_sent &= index != 0;
                failed.push((file, format!("{err:#}")));
            }
            if let Some(message) = written.after_files(first_sent, failed) {
                unsent_model::give_back(&this, place, message, cx, |_, place, message, _, cx| {
                    cx.emit(AttachmentsEvent::NotSent(Box::new((place, message))))
                });
            }
        })
        .detach();
    }

    /// Shows the files of `room`; those of the room from before wait there.
    fn change_room(&mut self, room: Option<String>, cx: &mut Context<Self>) {
        let left = std::mem::replace(&mut self.room, room);
        let mut files = std::mem::take(&mut self.staged);
        for staged in &mut files {
            // Decoded again when they are on screen again.
            if let Some(Preview::Ready(image)) = &staged.preview {
                cx.drop_image(image.clone(), None);
                staged.preview = Some(Preview::Loading);
            }
        }
        if let Some(left) = left {
            let held = files.iter().map(Staged::held).sum();
            self.others.leave(&left, files, held);
        }
        // A room that was left with its files, now or on another device.
        let rooms = &self.state.read(cx).rooms;
        self.others
            .retain(|id| rooms.iter().any(|room| room.id == id));
        // The last problem was about the old room.
        self.notice = None;
        if let Some(room) = self.room.clone() {
            let waiting = self.others.enter(&room);
            self.staged = waiting.files;
            self.check_again(cx);
            if !waiting.picked.is_empty() {
                self.stage_paths(&waiting.picked, cx);
            }
        }
        cx.notify();
    }

    /// Loads the pictures of files that waited in a room that was not open,
    /// and drops the files that are not there any more, saying so.
    fn check_again(&mut self, cx: &mut Context<Self>) {
        let mut files = Vec::new();
        for staged in &self.staged {
            if matches!(staged.preview, Some(Preview::Loading)) {
                self.load_preview(staged.id, staged.source.clone(), cx);
            }
            if staged.spoiler && staged.cover == Some(None) {
                self.load_cover(staged.id, staged.source.clone(), cx);
            }
            if let AttachmentSource::Path(path) = &staged.source {
                files.push((staged.id, staged.name.clone(), path.clone()));
            }
        }
        if files.is_empty() {
            return;
        }
        let limit = self.max_upload.flatten();
        let checked = cx.background_spawn(async move {
            files
                .into_iter()
                .map(|(id, name, path)| {
                    let size = file_size(&name, &path)
                        .and_then(|size| check_size(&name, size, limit).map(|()| size));
                    (id, size)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let checked = checked.await;
            this.update(cx, |this, cx| {
                let mut problems = Vec::new();
                for (id, size) in checked {
                    let Some(at) = this.staged.iter().position(|s| s.id == id) else {
                        continue;
                    };
                    match size {
                        Ok(size) => this.staged[at].size = size,
                        Err(problem) => {
                            problems.push(problem);
                            this.remove(id, cx);
                        }
                    }
                }
                if !problems.is_empty() {
                    this.notice = Some(problems.join("\n"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Drops the files that are on screen.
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

/// The size of the file at `path`, or why it cannot be sent.
fn file_size(name: &str, path: &Path) -> Result<u64, String> {
    match chosen_files::metadata(path) {
        Ok(metadata) if metadata.is_file => Ok(metadata.len),
        Ok(_) => Err(diddy_i18n::t!(
            "{{name}} is a folder; only files can be sent.",
            name = name
        )),
        Err(err) => Err(unreadable(name, &err)),
    }
}

fn check_size(name: &str, size: u64, limit: Option<u64>) -> Result<(), String> {
    check_upload_size(size, limit).map_err(|err| format!("{name}: {err}"))?;
    if size == 0 {
        return Err(diddy_i18n::t!("{{name}} is empty.", name = name));
    }
    Ok(())
}

fn file_stem_badge(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.chars().take(4).collect::<String>().to_uppercase())
        .unwrap_or_else(|| "FILE".to_owned())
}

const CARD_WIDTH: f32 = 164.;
const PREVIEW_HEIGHT: f32 = 100.;
/// Width of that preview: the card minus its padding and border.
const PREVIEW_WIDTH: f32 = CARD_WIDTH - 2. * 6. - 2.;

/// "1 file", "3 files".
fn count_label(files: usize) -> String {
    diddy_i18n::tn!("{{count}} file", "{{count}} files", files)
}

/// The top of a card: the picture, or what kind of file it is, with the
/// buttons that act on it. A spoiler is shown blurred (its blurhash; GPUI
/// cannot blur a picture itself).
fn preview(staged: &Staged, theme: &Theme, cx: &mut Context<Attachments>) -> Div {
    let id = staged.id;
    let marked = staged.spoiler;
    let cover = staged
        .cover
        .clone()
        .flatten()
        .filter(|_| marked)
        .and_then(|hash| media_cache::blurhash_image(&hash, (PREVIEW_WIDTH, PREVIEW_HEIGHT), cx));
    let source = match &staged.preview {
        Some(Preview::Ready(image)) => Some(ImageSource::from(image.clone())),
        _ => None,
    };
    let loading = matches!(staged.preview, Some(Preview::Loading));
    let badge = file_stem_badge(Path::new(&staged.name));
    let picture = staged.preview.is_some();
    let film = is_previewable_video(&staged.name) && source.is_some() && !marked;
    // Over a picture the buttons need a plate to be seen on.
    let plate = || {
        div()
            .flex_none()
            .rounded(radius::SMALL)
            .bg(theme.menu.opacity(0.9))
    };
    let spoiler = staged.preview.is_some().then(|| {
        plate()
            .when(marked, |el| el.bg(theme.warning_container))
            .child(
                IconButton::new(
                    ElementId::named_usize("spoiler", id as usize),
                    Icon::EyeBlind,
                    diddy_i18n::t!("Spoiler"),
                )
                .size(IconButtonSize::Small)
                .active(marked)
                .on_click({
                    let this = cx.weak_entity();
                    move |_, _, cx| {
                        this.update(cx, |this, cx| this.toggle_spoiler(id, cx)).ok();
                    }
                }),
            )
    });
    let remove = plate().child(
        IconButton::new(
            ElementId::named_usize("unstage", id as usize),
            Icon::Cross,
            diddy_i18n::t!("Remove"),
        )
        .size(IconButtonSize::Small)
        .danger()
        .on_click({
            let this = cx.weak_entity();
            move |_, _, cx| {
                this.update(cx, |this, cx| this.remove(id, cx)).ok();
            }
        }),
    );
    div()
        .relative()
        .w_full()
        .h(px(PREVIEW_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::SMALL)
        .overflow_hidden()
        .bg(if picture && !loading {
            gpui::black()
        } else {
            theme.foreground.opacity(0.06)
        })
        .map(|el| {
            if let Some(cover) = cover {
                el.child(
                    img(ImageSource::from(cover))
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                )
            } else if let Some(source) = source.filter(|_| !marked) {
                el.child(img(source).size_full().object_fit(ObjectFit::Contain))
            } else if loading {
                el.child(Spinner::new())
            } else {
                el.child(
                    v_flex()
                        .items_center()
                        .gap(px(4.))
                        .text_color(theme.muted_foreground)
                        .child(icon(Icon::File, px(32.)))
                        .child(
                            div()
                                .text_size(fs(font_size::CAPTION2))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(badge),
                        ),
                )
            }
        })
        .when(film, |el| {
            el.child(
                h_flex().absolute().inset_0().justify_center().child(
                    h_flex()
                        .size(px(32.))
                        .justify_center()
                        .rounded_full()
                        .bg(gpui::black().opacity(0.55))
                        .child(icon(Icon::Play, px(16.)).filled(true).color(gpui::white())),
                ),
            )
        })
        .child(
            h_flex()
                .absolute()
                .top(px(4.))
                .right(px(4.))
                .gap(px(4.))
                .children(spoiler)
                .child(remove),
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
                v_flex()
                    .id(ElementId::named_usize("staged", staged.id as usize))
                    .flex_none()
                    .w(px(CARD_WIDTH))
                    .p(px(6.))
                    .gap(px(4.))
                    .rounded(radius::ROW)
                    .bg(theme.foreground.opacity(0.05))
                    .border_1()
                    .border_color(theme.foreground.opacity(0.08))
                    .tooltip({
                        let name = SharedString::from(staged.name.clone());
                        move |_, cx| Tooltip::text(name.clone(), cx)
                    })
                    .child(preview(staged, &theme, cx))
                    .child(
                        v_flex()
                            .px(px(2.))
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(fs(font_size::CAPTION))
                                    .line_height(fs(17.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(staged.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(fs(font_size::CAPTION2))
                                    .line_height(fs(15.))
                                    .text_color(theme.muted_foreground)
                                    .child(format_size(staged.size)),
                            ),
                    )
            })
            .collect();
        let files = self.staged.len();
        let open = self.open;
        let header = (files > 0).then(|| {
            let toggle = h_flex()
                .id("staged-toggle")
                .flex_none()
                .h(fs(24.))
                .px(px(4.))
                .gap(px(4.))
                .rounded(radius::SMALL)
                .text_size(fs(font_size::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .hover(|el| el.text_color(theme.foreground))
                .child(icon(
                    if open {
                        Icon::ChevronBottom
                    } else {
                        Icon::ChevronRight
                    },
                    px(14.),
                ))
                .child(count_label(files));
            h_flex()
                .gap(px(8.))
                .child(
                    focus::control(toggle, &theme)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open = !this.open;
                            cx.notify();
                        })),
                )
                .child(div().flex_1())
                .child(
                    Button::new(
                        "staged-remove",
                        if files > 1 {
                            diddy_i18n::t!("Remove all")
                        } else {
                            diddy_i18n::t!("Remove")
                        },
                    )
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                )
                // Only the files: what is typed stays for its own message.
                .child(
                    Button::new("staged-send", diddy_i18n::t!("Send files"))
                        .soft()
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(AttachmentsEvent::SendRequested);
                        })),
                )
        });
        let notice = self.notice.clone().map(|notice| {
            h_flex()
                .gap(px(6.))
                .px(px(4.))
                .text_color(theme.danger)
                .child(icon(Icon::Warning, px(14.)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(fs(font_size::CAPTION))
                        .child(notice),
                )
                // A notice on its own has nothing else to close it with.
                .when(files == 0, |el| {
                    el.child(
                        IconButton::new("staged-dismiss", Icon::Cross, diddy_i18n::t!("Dismiss"))
                            .size(IconButtonSize::Small)
                            .on_click({
                                let this = cx.weak_entity();
                                move |_, _, cx| {
                                    this.update(cx, |this, cx| this.clear(cx)).ok();
                                }
                            }),
                    )
                })
        });
        v_flex()
            .px(px(7.))
            .pt(px(7.))
            .gap(px(6.))
            .children(header)
            .children(notice)
            .when(open && files > 0, |el| {
                el.child(
                    h_flex()
                        .id("staged-files")
                        .items_start()
                        .gap(px(8.))
                        .overflow_x_scroll()
                        .children(cards),
                )
            })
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
    fn a_file_that_is_gone_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cat.png");
        std::fs::write(&path, "meow").unwrap();
        assert_eq!(file_size("cat.png", &path), Ok(4));
        std::fs::remove_file(&path).unwrap();
        let problem = file_size("cat.png", &path).unwrap_err();
        assert!(problem.starts_with("Could not read cat.png"), "{problem}");
        assert!(file_size("cats", dir.path()).is_err());
    }

    #[test]
    fn a_file_that_grew_is_checked_again() {
        assert_eq!(check_size("cat.png", 4, None), Ok(()));
        assert_eq!(check_size("cat.png", 4, Some(4)), Ok(()));
        assert!(check_size("cat.png", 5, Some(4)).is_err());
        assert!(check_size("cat.png", 0, None).is_err());
    }

    #[test]
    fn pasted_pictures_get_numbered_names() {
        assert_eq!(pasted_name(ImageFormat::Png, 0), "pasted-image.png");
        assert_eq!(pasted_name(ImageFormat::Jpeg, 1), "pasted-image-2.jpg");
    }
}
