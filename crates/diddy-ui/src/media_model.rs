//! Pure helpers for showing and sending media: sizes, labels and file names.
//! Kept apart from the views so they can be unit-tested.

mod save;

pub use save::SaveState;

use diddy_core::visible_text::is_hidden_format;
use diddy_core::{MediaContent, MediaKind, UploadProgress, format_size};

/// Starting playback consumes the saved pause, even when seeking elsewhere.
pub(crate) fn take_resume<K: PartialEq, P>(
    saved: &mut Option<(K, P)>,
    key: &K,
    seeking: bool,
) -> Option<P> {
    let (_, position) = saved.take_if(|(source, _)| source == key)?;
    (!seeking).then_some(position)
}

pub const IMAGE_MAX: (f32, f32) = (400., 320.);
pub const VIDEO_MAX: (f32, f32) = (400., 360.);
/// On a phone most videos were taken upright, and one sees them in the hand.
pub const PHONE_VIDEO_MAX: (f32, f32) = (400., 420.);
/// Corner radius of an inline picture or video, like a file card's.
pub const PICTURE_RADIUS: f32 = 12.;
/// Stickers are drawn smaller than photos.
pub const STICKER_MAX: (f32, f32) = (160., 160.);
/// The box used before the real size is known, so the row keeps its height.
pub const UNKNOWN_BOX: (f32, f32) = (320., 240.);

/// Scales `natural` down to fit into `max`, keeping the aspect ratio. Never
/// scales up: a 32 px icon stays 32 px. Zero sizes give a zero box.
pub fn fit_within(natural: (f32, f32), max: (f32, f32)) -> (f32, f32) {
    let (w, h) = natural;
    if w <= 0. || h <= 0. || max.0 <= 0. || max.1 <= 0. {
        return (0., 0.);
    }
    let scale = (max.0 / w).min(max.1 / h).min(1.);
    ((w * scale).round().max(1.), (h * scale).round().max(1.))
}

/// How often a small picture is enlarged at most, and up to which side it is as tiny as an emoji,
/// which only gets twice as large.
const ENLARGED: f32 = 4.;
const TINY: f32 = 48.;
const TINY_ENLARGED: f32 = 2.;

/// How large a picture of `pixels` is on a phone: as large as `screen` allows, small ones too, but
/// not so large that one only sees their pixels.
pub fn fit_screen(pixels: (f32, f32), screen: (f32, f32)) -> (f32, f32) {
    let (w, h) = pixels;
    if w <= 0. || h <= 0. || screen.0 <= 0. || screen.1 <= 0. {
        return (0., 0.);
    }
    // From twice at `TINY` on evenly to the most, which twice that side has.
    let most = (w.max(h) / TINY * (ENLARGED - TINY_ENLARGED)).clamp(TINY_ENLARGED, ENLARGED);
    let scale = (screen.0 / w).min(screen.1 / h).min(most);
    ((w * scale).round().max(1.), (h * scale).round().max(1.))
}

/// Biggest original that is downloaded before its picture is clicked.
const PREPARED_MAX: u64 = 20 * 1024 * 1024;

/// Whether the original of a picture is loaded as soon as the pointer rests
/// on it. Not one of unknown size, nor when the user keeps media from
/// loading by itself (`auto_load` off).
pub fn worth_preparing(media: &MediaContent, auto_load: bool) -> bool {
    auto_load
        && media.kind == MediaKind::Image
        && media.upload.is_none()
        && media.size.is_some_and(|size| size <= PREPARED_MAX)
}

/// The box for an inline picture or sticker with the dimensions the sender
/// declared (which may be missing or nonsense).
pub fn inline_box(media: &MediaContent) -> (f32, f32) {
    let max = match media.kind {
        MediaKind::Sticker => STICKER_MAX,
        _ => IMAGE_MAX,
    };
    match (media.width, media.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => fit_within((w as f32, h as f32), max),
        _ => UNKNOWN_BOX,
    }
}

/// The box for a video. `learned` is the size its file turned out to have, for senders that do
/// not say it.
pub fn video_box(media: &MediaContent, learned: Option<(u32, u32)>, phone: bool) -> (f32, f32) {
    let max = if phone { PHONE_VIDEO_MAX } else { VIDEO_MAX };
    let declared = media.width.zip(media.height);
    match declared.filter(|(w, h)| *w > 0 && *h > 0).or(learned) {
        Some((w, h)) if w > 0 && h > 0 => fit_within((w as f32, h as f32), max),
        _ => UNKNOWN_BOX,
    }
}

/// Whether the name, the size and the download button of a video are below it. Pictures do
/// without: the full-size view has the button. One that does not play here can at least be saved.
pub fn has_file_row(phone: bool, messenger: bool, failed: bool) -> bool {
    failed || !(phone || messenger)
}

/// Upload progress as a fraction between 0 and 1; `None` if nothing is known.
pub fn upload_fraction(progress: UploadProgress) -> Option<f32> {
    if progress.total == 0 {
        return None;
    }
    Some((progress.sent as f32 / progress.total as f32).clamp(0., 1.))
}

/// "Uploading 45%" or just "Uploading…" if the total is unknown.
pub fn upload_label(progress: UploadProgress) -> String {
    if progress.total == 0 {
        return diddy_i18n::t!("Uploading…").to_owned();
    }
    let percent = (u128::from(progress.sent) * 100 / u128::from(progress.total)).min(100);
    diddy_i18n::t!("Uploading {{percent}}%", percent = percent)
}

/// How much of a file that is being saved has arrived, in percent. `stated` is the size the sender
/// put into the event, for a server that states none. `None` while the size is unknown, and once
/// `done`: what runs then is the copy to its place.
pub fn save_percent(
    received: u64,
    total: Option<u64>,
    stated: Option<u64>,
    done: bool,
) -> Option<u8> {
    let total = total.or(stated).filter(|total| !done && *total > 0)?;
    Some((u128::from(received) * 100 / u128::from(total)).min(100) as u8)
}

/// "Saving 45%" or just "Saving…" if that is unknown.
pub fn save_label(percent: Option<u8>) -> String {
    match percent {
        Some(percent) => diddy_i18n::t!("Saving {{percent}}%", percent = percent),
        None => diddy_i18n::t!("Saving…").to_owned(),
    }
}

/// "1:05" or "1:02:03" for a duration in milliseconds.
pub fn format_duration(ms: u64) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Up to four capitals for the badge on a file card: the extension ("PDF").
pub fn file_badge(media: &MediaContent) -> String {
    match media.kind {
        MediaKind::Audio => return "♪".to_owned(),
        MediaKind::Video => return "▶".to_owned(),
        _ => {}
    }
    let extension = media
        .filename
        .rsplit_once('.')
        .map(|(_, ext)| ext)
        .filter(|ext| !ext.is_empty() && ext.len() <= 4 && ext.chars().all(char::is_alphanumeric));
    match extension {
        Some(ext) => ext.to_uppercase(),
        None => "FILE".to_owned(),
    }
}

pub fn audio_badge(media: &MediaContent) -> String {
    let subtype = media
        .mimetype
        .as_deref()
        .map(|mime| mime.split(';').next().unwrap_or(mime).trim())
        .and_then(|mime| mime.rsplit_once('/'))
        .map(|(_, subtype)| subtype.trim())
        .filter(|subtype| !subtype.is_empty());
    match subtype {
        Some(subtype) => subtype.to_uppercase(),
        None => file_badge(&MediaContent {
            kind: MediaKind::File,
            ..media.clone()
        }),
    }
}

/// "1.4 MB · 0:32" style detail line of a file card.
pub fn detail_line(media: &MediaContent) -> String {
    let mut parts = Vec::new();
    if let Some(size) = media.size {
        parts.push(format_size(size));
    }
    if let Some(ms) = media.duration_ms {
        parts.push(format_duration(ms));
    }
    if let (Some(w), Some(h)) = (media.width, media.height)
        && media.kind == MediaKind::Video
    {
        parts.push(format!("{w}×{h}"));
    }
    parts.join(" · ")
}

/// A file name that is safe to suggest in a save dialog: no directories, no
/// control or invisible format characters, nothing Windows reads as anything
/// but a plain file, never empty. Senders choose these names, so the rules are
/// the same on every platform.
pub fn safe_file_name(name: &str) -> String {
    fit_file_name(clean_file_name(name))
}

fn clean_file_name(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .chars()
        // A right-to-left override makes "fdp.exe" read as "exe.pdf".
        .filter(|c| !c.is_control() && !is_hidden_format(*c))
        // `:` also names an alternate data stream on Windows.
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect::<String>();
    let base = base.trim().trim_start_matches('.').trim();
    // Windows drops trailing dots and spaces, which changes the extension.
    let base = base.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if base.is_empty() {
        "download".to_owned()
    } else if is_device_name(base) {
        format!("_{base}")
    } else {
        base.to_owned()
    }
}

// A common filesystem component limit in bytes. UTF-8 also bounds the
// number of UTF-16 code units used on Windows.
const MAX_FILE_BYTES: usize = 255;

fn fit_file_name(mut name: String) -> String {
    if name.len() <= MAX_FILE_BYTES {
        return name;
    }
    // Keep the final suffix if it leaves room for at least one stem character.
    if let Some(dot) = name.rfind('.') {
        let room = MAX_FILE_BYTES.saturating_sub(name.len() - dot);
        let end = name.floor_char_boundary(room);
        if end > 0 {
            name.replace_range(end..dot, "");
            // A very long suffix can shorten "CONcert" to "CON".
            if is_device_name(&name) {
                name.replace_range(..1, "_");
            }
            return name;
        }
    }
    // Cutting an extensionless name can expose trailing dots or a device name.
    name.truncate(name.floor_char_boundary(MAX_FILE_BYTES));
    clean_file_name(&name)
}

/// The name of a file that is handed to another app, which goes by its extension. Some senders
/// leave that out.
pub fn shared_file_name(name: &str, mimetype: Option<&str>, kind: MediaKind) -> String {
    let name = clean_file_name(name);
    let has_one = name.rsplit_once('.').is_some_and(|(_, extension)| {
        (2..=4).contains(&extension.len()) && extension.chars().all(|c| c.is_ascii_alphanumeric())
    });
    if has_one {
        return fit_file_name(name);
    }
    let mimetype = mimetype.map(|mimetype| {
        mimetype
            .split(';')
            .next()
            .unwrap_or(mimetype)
            .trim()
            .to_ascii_lowercase()
    });
    let extension = match (mimetype.as_deref(), kind) {
        (Some("image/png"), _) => "png",
        (Some("image/gif"), _) => "gif",
        (Some("image/webp"), _) => "webp",
        (Some("image/heic"), _) => "heic",
        (Some("video/quicktime"), _) => "mov",
        (Some("video/webm"), _) => "webm",
        (_, MediaKind::Video) => "mp4",
        (_, MediaKind::Image | MediaKind::Sticker) => "jpg",
        _ => return fit_file_name(name),
    };
    fit_file_name(format!("{name}.{extension}"))
}

/// Whether Windows takes `name` for a device, with or without an extension.
fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    stem.strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|port| {
            let mut port = port.chars();
            matches!(port.next(), Some('1'..='9' | '¹' | '²' | '³')) && port.next().is_none()
        })
}

pub use diddy_core::media_stream::VIDEO_EXTENSIONS;

/// How much of the start of a file [`video_container`] looks at.
pub const VIDEO_HEAD_BYTES: u64 = 4096;

/// The extension for the video container the file starting with `head` is in,
/// or `None` if it is none we know. The system picks the program by the
/// extension and may run the file, so it comes from the content, never from
/// the sender's name or MIME type.
pub fn video_container(head: &[u8]) -> Option<&'static str> {
    // MPEG-4 and QuickTime: boxes of a 4-byte size and a 4-byte type. The size
    // of a first box starts below a space unless it is 512 MiB or more, so a
    // program or script ("MZ…", "#!…") never passes for one.
    if let Some((kind, header_size, size)) = iso_box_header(head) {
        match kind {
            b"ftyp" => {
                // major_brand and minor_version must lie inside the declared box.
                let payload_start = header_size;
                if size >= header_size as u64 + 8 {
                    let payload = head.get(payload_start..payload_start + 8)?;
                    let brand = &payload[..4];
                    return Some(match brand {
                        b"qt  " => "mov",
                        b"M4V " => "m4v",
                        _ if brand.starts_with(b"3g") => "3gp",
                        _ => "mp4",
                    });
                }
            }
            // QuickTime from before `ftyp`; size 0 reaches the end of the file.
            b"moov" | b"mdat" | b"wide" | b"free" if size == 0 || size >= header_size as u64 => {
                return Some("mov");
            }
            _ => {}
        }
    }
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return match ebml_doc_type(head)? {
            b"webm" => Some("webm"),
            b"matroska" => Some("mkv"),
            _ => None,
        };
    }
    if head.starts_with(b"OggS") {
        return Some("ogv");
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"AVI ") {
        return Some("avi");
    }
    head.starts_with(&[0, 0, 1, 0xBA]).then_some("mpg")
}

/// A top-level ISO-BMFF box header: its kind, header length and declared box size.
fn iso_box_header(head: &[u8]) -> Option<(&[u8], usize, u64)> {
    if head.len() < 8 || head[0] >= b' ' {
        return None;
    }
    let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let kind = &head[4..8];
    if size == 1 {
        // A complete 16-byte header carries the 64-bit size after the type.
        let extended = u64::from_be_bytes(head.get(8..16)?.try_into().ok()?);
        (extended >= 16).then_some((kind, 16, extended))
    } else if size == 0 {
        Some((kind, 8, 0))
    } else if size >= 8 {
        Some((kind, 8, u64::from(size)))
    } else {
        None
    }
}

/// The `DocType` in the EBML header that `head` starts with.
fn ebml_doc_type(head: &[u8]) -> Option<&[u8]> {
    /// A variable-length integer: its value without the length marker, and its
    /// length.
    fn number(bytes: &[u8]) -> Option<(usize, usize)> {
        let first = *bytes.first()?;
        let len = first.leading_zeros() as usize + 1;
        if len > 8 {
            return None;
        }
        let mut value = u64::from(first) & (0xFF >> len);
        for byte in bytes.get(1..len)? {
            value = (value << 8) | u64::from(*byte);
        }
        Some((usize::try_from(value).ok()?, len))
    }
    let (size, len) = number(head.get(4..)?)?;
    let header = head.get(4 + len..)?;
    let mut rest = &header[..size.min(header.len())];
    while let Some(&first) = rest.first() {
        // An element's id keeps its marker, so it is compared as bytes.
        let id_len = first.leading_zeros() as usize + 1;
        let id = rest.get(..id_len)?;
        let (size, len) = number(rest.get(id_len..)?)?;
        let start = id_len + len;
        let data = rest.get(start..start.checked_add(size)?)?;
        if id == [0x42, 0x82] {
            // Strings may be padded with zeros.
            return data.split(|byte| *byte == 0).next();
        }
        rest = &rest[start + size..];
    }
    None
}

/// The picture file extensions we offer a thumbnail for when staging a file.
pub fn is_previewable_image(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic" | "heif"
        )
    })
}

/// The video file extensions we take a picture out of when staging a file.
pub fn is_previewable_video(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(), "mp4" | "m4v" | "mov"))
}

/// Expands a blurhash to a tiny RGBA picture, or `None` if it is malformed.
/// The size is small on purpose: the blur is stretched over the picture box.
pub fn blurhash_rgba(hash: &str, width: u32, height: u32) -> Option<Vec<u8>> {
    let pixels = blurhash::decode(hash, width, height, 1.0).ok()?;
    (pixels.len() == (width * height * 4) as usize).then_some(pixels)
}

pub fn waits_for_view(auto_load: bool, viewed: bool, spoiler: bool, uploading: bool) -> bool {
    !auto_load && !viewed && !spoiler && !uploading
}

/// The key under which a click on "View" is remembered for the media `key`,
/// apart from the spoiler that is revealed under `key` itself.
pub fn view_key(key: &str) -> String {
    format!("view:{key}")
}

/// The most the text viewer opens: a bigger file is saved instead.
pub const MAX_TEXT_BYTES: u64 = 512 * 1024;
/// The most lines the text viewer draws; the rest stays in the file.
pub const MAX_TEXT_LINES: usize = 5000;

const READABLE_APPLICATION_TYPES: [&str; 6] = [
    "application/json",
    "application/x-sh",
    "application/ecmascript",
    "application/javascript",
    "application/xhtml+xml",
    "application/xml",
];

/// Whether "Open File" is offered: a text type, or a name ending in `.sql`
/// (which senders often leave without a type).
pub fn is_readable_text(mimetype: Option<&str>, filename: &str) -> bool {
    let kind = mimetype
        .and_then(|mimetype| mimetype.split(';').next())
        .map(|kind| kind.trim().to_ascii_lowercase());
    if kind
        .as_deref()
        .is_some_and(|kind| kind.starts_with("text/") || READABLE_APPLICATION_TYPES.contains(&kind))
    {
        return true;
    }
    filename
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("sql"))
}

/// The in-app viewer "Open File" opens a file in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileViewer {
    Text,
    Pdf,
}

/// Which viewer a plain file opens in, if any. A PDF is checked first: it is
/// not text, whatever its name.
pub fn file_viewer(mimetype: Option<&str>, filename: &str) -> Option<FileViewer> {
    if crate::pdf_model::is_pdf(mimetype, filename) {
        Some(FileViewer::Pdf)
    } else if is_readable_text(mimetype, filename) {
        Some(FileViewer::Text)
    } else {
        None
    }
}

/// What the text viewer shows of a file.
#[derive(Debug, PartialEq, Eq)]
pub struct TextPage {
    pub lines: Vec<String>,
    /// Lines of the file that are not in `lines`.
    pub hidden_lines: usize,
}

/// The lines of a file's bytes for the viewer: invalid UTF-8 is replaced,
/// line ends are normalised and tabs become four spaces. At most
/// [`MAX_TEXT_LINES`] lines are kept.
pub fn text_page(bytes: &[u8]) -> TextPage {
    let text = String::from_utf8_lossy(bytes);
    let mut remaining = text.lines();
    let lines = remaining
        .by_ref()
        .take(MAX_TEXT_LINES)
        .map(|line| line.replace('\t', "    "))
        .collect();
    let hidden_lines = remaining.count();
    TextPage {
        lines,
        hidden_lines,
    }
}

/// Why a file is too big for the viewer, if it is, going by the size the
/// sender declared.
pub fn text_too_big(size: Option<u64>) -> bool {
    size.is_some_and(|size| size > MAX_TEXT_BYTES)
}

/// Zoom of the picture viewer is relative to the fitted picture: 1 is "fit".
pub const ZOOM_STEP: f32 = 0.2;
pub const ZOOM_MIN: f32 = 0.1;
/// How far a viewer zooms at least. A computer's goes further for a picture that needs it, see
/// [`zoom_limit`].
pub const ZOOM_MAX: f32 = 5.;

/// One step of "+" (`steps` > 0) or "−" (`steps` < 0) from `zoom`, kept in
/// the viewer's range up to `limit` and rounded to whole percents so repeated steps do not
/// drift (0.2 + 0.2 + 0.2 is not 0.6 in `f32`).
pub fn step_zoom(zoom: f32, steps: i32, limit: f32) -> f32 {
    let next = zoom + ZOOM_STEP * steps as f32;
    // A window that grew can leave the zoom above the limit; "+" does not go back for that.
    ((next.clamp(ZOOM_MIN, limit.max(zoom))) * 100.).round() / 100.
}

/// The most a viewer zooms a picture that is `fitted_width` wide at "fit" and `natural_width` wide
/// at its own size, both in logical pixels: twice its own size, so that a long screenshot, which is
/// fitted very small, can be read.
pub fn zoom_limit(fitted_width: f32, natural_width: f32) -> f32 {
    let limit = 2. * natural_width / fitted_width;
    if limit.is_finite() && fitted_width > 0. && natural_width > 0. {
        limit.clamp(ZOOM_MAX, 40.)
    } else {
        ZOOM_MAX
    }
}

/// The zoom and pan after zooming by `factor` around `at`, the pointer relative to the middle of
/// the area: what was under it stays there. The zoom stays between `lowest` and `limit`.
pub fn zoom_at(
    zoom: f32,
    pan: (f32, f32),
    factor: f32,
    at: (f32, f32),
    lowest: f32,
    limit: f32,
) -> (f32, (f32, f32)) {
    if !factor.is_finite() || factor <= 0. {
        return (zoom, pan);
    }
    let mut next = (zoom * factor).max(lowest).min(limit);
    // Coming close to "fit" lands on it. Leaving it does not: a trackpad's slow steps are smaller
    // than this.
    if (next - 1.).abs() <= 0.01 && (next - 1.).abs() < (zoom - 1.).abs() {
        next = 1.;
    }
    if is_fitted(next) {
        return (next, (0., 0.));
    }
    let grown = next / zoom;
    let moved = |at: f32, pan: f32| at - (at - pan) * grown;
    (next, (moved(at.0, pan.0), moved(at.1, pan.1)))
}

/// What a double click on a fitted picture zooms to: its own size if that is more than twice the
/// fitted one, else twice the fitted one. Widths as for [`zoom_limit`].
pub fn double_click_zoom(fitted_width: f32, natural_width: f32) -> f32 {
    let own_size = natural_width / fitted_width;
    if own_size.is_finite() && own_size > 2. {
        own_size
    } else {
        2.
    }
}

/// The percentage chip: back to the fitted size, or twice that.
pub fn toggle_zoom(zoom: f32) -> f32 {
    if is_fitted(zoom) { 2. } else { 1. }
}

pub fn is_fitted(zoom: f32) -> bool {
    (zoom - 1.).abs() < 0.005
}

/// The text of the percentage chip.
pub fn zoom_label(zoom: f32) -> String {
    format!("{}%", (zoom * 100.).round() as i32)
}

/// The picture moved by the mouse by `delta`. A fitted picture cannot be
/// moved, and falls back to the centre.
pub fn pan_by(pan: (f32, f32), delta: (f32, f32), zoom: f32) -> (f32, f32) {
    if is_fitted(zoom) {
        (0., 0.)
    } else {
        (pan.0 + delta.0, pan.1 + delta.1)
    }
}

/// `pan` as far as a picture of `size` can go without a gap at the edge of `area` it could fill.
pub fn within_edges(pan: (f32, f32), size: (f32, f32), area: (f32, f32)) -> (f32, f32) {
    let within = |pan: f32, size: f32, area: f32| {
        let most = ((size - area) / 2.).max(0.);
        pan.clamp(-most, most)
    };
    (within(pan.0, size.0, area.0), within(pan.1, size.1, area.1))
}

/// Top left corner of a picture of `size` centred in the area at `origin` with
/// size `area`, moved by `pan`.
pub fn picture_origin(
    origin: (f32, f32),
    area: (f32, f32),
    size: (f32, f32),
    pan: (f32, f32),
) -> (f32, f32) {
    (
        origin.0 + (area.0 - size.0) / 2. + pan.0,
        origin.1 + (area.1 - size.1) / 2. + pan.1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeking_consumes_only_this_items_saved_pause() {
        let mut saved = Some(("a", 9));
        assert_eq!(take_resume(&mut saved, &"b", true), None);
        assert!(saved.is_some());
        assert_eq!(take_resume(&mut saved, &"a", true), None);
        assert_eq!(take_resume(&mut saved, &"a", false), None);
    }

    #[test]
    fn long_file_names_keep_their_extension_within_the_byte_limit() {
        for (stem, suffix, kind) in [
            ("x".repeat(500), ".jpeg", MediaKind::Image),
            ("🎥".repeat(300), ".webm", MediaKind::Video),
            (
                format!("CON.{}", "x".repeat(500)),
                ".jpeg",
                MediaKind::Image,
            ),
        ] {
            let input = format!("{stem}{suffix}");
            let saved = safe_file_name(&input);
            assert!(saved.len() <= MAX_FILE_BYTES);
            assert!(saved.ends_with(suffix));
            assert!(!is_device_name(&saved));
            assert_eq!(shared_file_name(&input, None, kind), saved);
            #[cfg(not(target_family = "wasm"))]
            {
                let directory = tempfile::tempdir().unwrap();
                std::fs::File::create_new(directory.path().join(saved)).unwrap();
            }
        }
        let suffix = "a".repeat(251);
        assert_eq!(
            safe_file_name(&format!("CONcert.{suffix}")),
            format!("_ON.{suffix}")
        );
        let padded = format!("NUL{}more", " ".repeat(260));
        assert_eq!(safe_file_name(&padded), "_NUL");
    }

    #[test]
    fn inferred_extensions_share_the_budget_with_the_stem() {
        let stem = "🎥".repeat(100);
        assert_eq!(
            shared_file_name(&stem, Some("video/webm"), MediaKind::Video),
            format!("{}.webm", "🎥".repeat(62))
        );
        let sentence = format!("{}.png and more", "x".repeat(251));
        assert_eq!(
            shared_file_name(&sentence, None, MediaKind::Image),
            format!("{}.jpg", "x".repeat(251))
        );
    }

    #[test]
    fn a_shared_file_says_what_it_is() {
        let name = |name, mimetype| shared_file_name(name, mimetype, MediaKind::Image);
        assert_eq!(name("a cat.jpeg", Some("image/png")), "a cat.jpeg");
        assert_eq!(name("image", Some("image/png")), "image.png");
        assert_eq!(name("image", None), "image.jpg");
        assert_eq!(
            name("photo", Some("IMAGE/PNG; charset=binary")),
            "photo.png"
        );
        // No extension, only the end of a sentence.
        assert_eq!(name("me at 3.5 metres", None), "me at 3.5 metres.jpg");
        assert_eq!(
            shared_file_name("clip", Some("video/quicktime"), MediaKind::Video),
            "clip.mov"
        );
        assert_eq!(shared_file_name("notes", None, MediaKind::File), "notes");
        assert_eq!(name("../../etc/x.png", None), "x.png");
    }

    #[test]
    fn on_a_phone_every_picture_fills_the_screen_one_way() {
        let screen = (393., 852.);
        // A photo, a panorama, a screenshot, and one that is a little small.
        assert_eq!(fit_screen((4032., 3024.), screen), (393., 295.));
        assert_eq!(fit_screen((9000., 1000.), screen), (393., 44.));
        assert_eq!(fit_screen((1179., 2556.), screen), (393., 852.));
        assert_eq!(fit_screen((174., 141.), screen), (393., 318.));
        assert_eq!(fit_screen((100., 80.), screen), (393., 314.));
        assert_eq!(fit_screen((0., 80.), screen), (0., 0.));
    }

    #[test]
    fn tiny_pictures_are_enlarged_less_and_a_larger_one_is_never_shown_smaller() {
        let screen = (393., 852.);
        assert_eq!(fit_screen((32., 32.), screen), (64., 64.));
        assert_eq!(fit_screen((48., 48.), screen), (96., 96.));
        assert_eq!(fit_screen((1., 1.), screen), (2., 2.));
        let mut last = 0.;
        for side in 1..200_u16 {
            let (width, height) = fit_screen((side.into(), side.into()), screen);
            assert_eq!(width, height);
            assert!(width >= last, "{side}");
            last = width;
        }
        assert_eq!(last, 393.);
    }

    #[test]
    fn a_zoomed_picture_leaves_no_gap_at_the_edges() {
        let area = (400., 800.);
        assert_eq!(within_edges((300., -300.), (800., 600.), area), (200., 0.));
        assert_eq!(within_edges((-90., 40.), (800., 1000.), area), (-90., 40.));
    }
    use diddy_core::MediaSourceRef;

    fn media(kind: MediaKind, filename: &str) -> MediaContent {
        MediaContent {
            kind,
            filename: filename.into(),
            caption: None,
            mimetype: None,
            size: None,
            width: None,
            height: None,
            blurhash: None,
            duration_ms: None,
            source: MediaSourceRef::Plain("mxc://a/b".into()),
            preview: None,
            animated: false,
            upload: None,
            spoiler: None,
            voice: None,
        }
    }

    #[test]
    fn video_containers_are_told_by_their_content() {
        let iso = |brand: &[u8]| [b"\0\0\0\x18ftyp", brand, b"\0\0\x02\0"].concat();
        let extended = |kind: &[u8], size: u64, payload: &[u8]| {
            let mut head = [b"\0\0\0\x01".as_slice(), kind].concat();
            head.extend(size.to_be_bytes());
            head.extend(payload);
            head
        };
        let extended_ftyp =
            |brand: &[u8], size: u64| extended(b"ftyp", size, &[brand, b"\0\0\x02\0"].concat());
        let ebml = |doc: &[u8]| {
            let mut head = vec![0x1A, 0x45, 0xDF, 0xA3, 0x80 | (7 + doc.len() as u8)];
            // EBMLVersion 1, then the DocType.
            head.extend([0x42, 0x86, 0x81, 1, 0x42, 0x82, 0x80 | doc.len() as u8]);
            head.extend(doc);
            head
        };
        let cases: [(Vec<u8>, &str); 22] = [
            (iso(b"isom"), "mp4"),
            (iso(b"mp42"), "mp4"),
            (iso(b"qt  "), "mov"),
            (iso(b"3gp4"), "3gp"),
            (iso(b"3g2a"), "3gp"),
            (iso(b"M4V "), "m4v"),
            (extended_ftyp(b"isom", 24), "mp4"),
            (extended_ftyp(b"qt  ", 24), "mov"),
            (extended_ftyp(b"isom", 1 << 40), "mp4"),
            (extended_ftyp(b"qt  ", 1 << 40), "mov"),
            (extended(b"mdat", 16, &[]), "mov"),
            (extended(b"moov", 16, &[]), "mov"),
            (b"\0\0\x01\0moov".to_vec(), "mov"),
            (b"\x08\0\0\0mdat".to_vec(), "mov"),
            (b"\0\0\0\x08wide\0\0\0\0mdat".to_vec(), "mov"),
            (b"\0\0\0\x08free".to_vec(), "mov"),
            (ebml(b"webm"), "webm"),
            (ebml(b"matroska"), "mkv"),
            (ebml(b"webm\0\0"), "webm"),
            (b"OggS\0\x02".to_vec(), "ogv"),
            (b"RIFF\x10\0\0\0AVI LIST".to_vec(), "avi"),
            (b"\0\0\x01\xBAD".to_vec(), "mpg"),
        ];
        for (head, extension) in cases {
            assert_eq!(video_container(&head), Some(extension), "{head:?}");
            assert!(VIDEO_EXTENSIONS.contains(&extension));
        }
    }

    #[test]
    fn what_is_not_a_video_is_never_one() {
        let cases: [&[u8]; 29] = [
            b"",
            b"\0\0\0",
            b"MZ\x90\0\x03\0\0\0\x04\0\0\0",
            // Programs that carry a box type where a video has it.
            b"MZ\x90\0ftypisom",
            b"MZ\x90\0mdat",
            b"#!/bftypisom",
            b"#!/bin/sh\nrm -rf ~\n",
            b"@echo off\r\nstart calc\r\n",
            b"<html><script>alert(1)</script>",
            b"<?xml version=\"1.0\"?><!DOCTYPE plist>",
            b"PK\x03\x04\x14\0\x08\0",
            b"\x7fELF\x02\x01\x01\0",
            b"RIFF\x10\0\0\0WAVEfmt ",
            b"\0\0\0\x18ftyp",
            // A box header that is too short to hold its own type.
            b"\0\0\0\x05ftypisom",
            b"\0\0\0\x01ftypisom",
            b"\0\0\0\x01moov",
            // Extended-size markers without the complete 64-bit header.
            b"\0\0\0\x01ftyp\0\0\0\x18",
            b"\0\0\0\x01ftyp\0\0\0\x18\0\0\0\x18\0\0\0\x18",
            b"\0\0\0\x01mdat\0\0\0\x10",
            // Declared ftyp boxes that do not hold major_brand and minor_version.
            b"\0\0\0\x08ftypisomqt  ",
            b"\0\0\0\x0fftypisomqt  ",
            b"\0\0\0\x18ftypisom",
            b"\0\0\0\x01ftyp\0\0\0\0\0\0\0\x17isom\0\0\x02\0",
            b"\0\0\0\x01mdat\0\0\0\0\0\0\0\x0f",
            b"\x1A\x45\xDF\xA3",
            b"\x1A\x45\xDF\xA3\x87\x42\x82\x84evil",
            b"\x1A\x45\xDF\xA3\xFF\x42\x82\x01\xFF\xFF\xFF\xFF\xFF\xFF\xFF",
            b"\x1A\x45\xDF\xA3\x80webm",
        ];
        for head in cases {
            assert_eq!(video_container(head), None, "{head:?}");
        }
    }

    #[test]
    fn big_pictures_shrink_to_the_box() {
        assert_eq!(fit_within((1680., 840.), (420., 320.)), (420., 210.));
        assert_eq!(fit_within((600., 1200.), (420., 320.)), (160., 320.));
    }

    #[test]
    fn small_pictures_are_not_enlarged() {
        assert_eq!(fit_within((32., 32.), (420., 320.)), (32., 32.));
    }

    #[test]
    fn degenerate_sizes_give_an_empty_box() {
        assert_eq!(fit_within((0., 10.), (420., 320.)), (0., 0.));
        assert_eq!(fit_within((10., 10.), (0., 320.)), (0., 0.));
    }

    #[test]
    fn extreme_aspect_ratios_keep_a_visible_box() {
        let (w, h) = fit_within((10000., 1.), (420., 320.));
        assert_eq!((w, h), (420., 1.));
    }

    #[test]
    fn inline_box_uses_sender_dimensions_or_the_fallback() {
        let mut image = media(MediaKind::Image, "a.png");
        assert_eq!(inline_box(&image), UNKNOWN_BOX);
        image.width = Some(840);
        image.height = Some(420);
        assert_eq!(inline_box(&image), (400., 200.));
        image.width = Some(0);
        assert_eq!(inline_box(&image), UNKNOWN_BOX);
        let mut sticker = media(MediaKind::Sticker, "s");
        sticker.width = Some(512);
        sticker.height = Some(512);
        assert_eq!(inline_box(&sticker), (160., 160.));
    }

    #[test]
    fn only_originals_worth_the_download_are_prepared() {
        let mut image = media(MediaKind::Image, "a.png");
        image.size = Some(4_000_000);
        assert!(worth_preparing(&image, true));
        assert!(!worth_preparing(&image, false));
        image.size = Some(PREPARED_MAX + 1);
        assert!(!worth_preparing(&image, true));
        image.size = None;
        assert!(!worth_preparing(&image, true));
        let mut video = media(MediaKind::Video, "v.mp4");
        video.size = Some(1000);
        assert!(!worth_preparing(&video, true));
        let mut sending = media(MediaKind::Image, "b.png");
        sending.size = Some(1000);
        sending.upload = Some(UploadProgress { sent: 1, total: 2 });
        assert!(!worth_preparing(&sending, true));
    }

    #[test]
    fn videos_may_be_taller_than_pictures() {
        let mut video = media(MediaKind::Video, "v.mp4");
        video.width = Some(720);
        video.height = Some(1280);
        assert_eq!(video_box(&video, None, false), (203., 360.));
        assert_eq!(video_box(&video, None, true), (236., 420.));
        let mut image = media(MediaKind::Image, "p.png");
        image.width = Some(720);
        image.height = Some(1280);
        assert_eq!(inline_box(&image), (180., 320.));
    }

    #[test]
    fn a_video_of_unknown_size_takes_the_shape_it_turns_out_to_have() {
        let mut video = media(MediaKind::Video, "v.mp4");
        assert_eq!(video_box(&video, None, true), UNKNOWN_BOX);
        // A recording of an iPhone's screen.
        let learned = Some((1170, 2532));
        assert_eq!(video_box(&video, learned, true), (194., 420.));
        video.width = Some(0);
        video.height = Some(0);
        assert_eq!(video_box(&video, learned, true), (194., 420.));
        // What the sender says holds: the box must not change while it plays.
        video.width = Some(1280);
        video.height = Some(720);
        assert_eq!(video_box(&video, learned, false), (400., 225.));
    }

    #[test]
    fn the_file_row_is_for_computers_and_for_what_does_not_play() {
        assert!(has_file_row(false, false, false));
        assert!(!has_file_row(true, false, false));
        assert!(!has_file_row(false, true, false));
        assert!(has_file_row(true, true, true));
    }

    #[test]
    fn videos_get_a_picture_while_they_wait() {
        for name in ["a.mp4", "ScreenRecording_12-27.MP4", "IMG_1.MOV", "b.m4v"] {
            assert!(is_previewable_video(name), "{name}");
        }
        for name in ["a.webm", "mp4", "a.mp4.zip", "a.png"] {
            assert!(!is_previewable_video(name), "{name}");
        }
    }

    #[test]
    fn upload_progress_text() {
        let progress = |sent, total| UploadProgress { sent, total };
        assert_eq!(upload_fraction(progress(1, 4)), Some(0.25));
        assert_eq!(upload_fraction(progress(9, 4)), Some(1.0));
        assert_eq!(upload_fraction(progress(0, 0)), None);
        assert_eq!(upload_label(progress(53, 100)), "Uploading 53%");
        assert_eq!(upload_label(progress(u64::MAX, u64::MAX)), "Uploading 100%");
        assert_eq!(upload_label(progress(459, 1000)), "Uploading 45%");
        assert_eq!(upload_label(progress(0, 0)), "Uploading…");
    }

    #[test]
    fn save_progress_text() {
        assert_eq!(save_percent(1, Some(4), None, false), Some(25));
        // The server's size counts, the sender's stands in.
        assert_eq!(save_percent(1, Some(4), Some(100), false), Some(25));
        assert_eq!(save_percent(1, None, Some(100), false), Some(1));
        assert_eq!(save_percent(9, None, Some(4), false), Some(100));
        assert_eq!(
            save_percent(u64::MAX, Some(u64::MAX), None, false),
            Some(100)
        );
        assert_eq!(save_percent(1, None, None, false), None);
        assert_eq!(save_percent(0, Some(0), None, false), None);
        assert_eq!(save_percent(4, Some(4), None, true), None);
        assert_eq!(save_label(Some(45)), "Saving 45%");
        assert_eq!(save_label(None), "Saving…");
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(65_000), "1:05");
        assert_eq!(format_duration(3_723_000), "1:02:03");
    }

    #[test]
    fn badges_come_from_the_extension() {
        assert_eq!(file_badge(&media(MediaKind::File, "report.pdf")), "PDF");
        assert_eq!(file_badge(&media(MediaKind::File, "archive.tar.gz")), "GZ");
        assert_eq!(file_badge(&media(MediaKind::File, "Makefile")), "FILE");
        assert_eq!(file_badge(&media(MediaKind::File, "x.toolong")), "FILE");
        assert_eq!(file_badge(&media(MediaKind::Audio, "a.ogg")), "♪");
    }

    #[test]
    fn audio_badges_come_from_the_mime_type() {
        let mut audio = media(MediaKind::Audio, "LL-Q188_(deu)-Jeuwre-Eppstein.wav");
        assert_eq!(audio_badge(&audio), "WAV");
        audio.mimetype = Some("audio/wav".into());
        assert_eq!(audio_badge(&audio), "WAV");
        audio.mimetype = Some("audio/ogg; codecs=opus".into());
        assert_eq!(audio_badge(&audio), "OGG");
        audio.mimetype = Some("audio/".into());
        assert_eq!(audio_badge(&audio), "WAV");
        audio.filename = "track".into();
        audio.mimetype = None;
        assert_eq!(audio_badge(&audio), "FILE");
    }

    #[test]
    fn detail_line_joins_what_is_known() {
        let mut video = media(MediaKind::Video, "v.mp4");
        assert_eq!(detail_line(&video), "");
        video.size = Some(2_500_000);
        video.duration_ms = Some(32_000);
        video.width = Some(1920);
        video.height = Some(1080);
        assert_eq!(detail_line(&video), "2.5 MB · 0:32 · 1920×1080");
    }

    #[test]
    fn suggested_names_cannot_escape_the_folder() {
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name("C:\\Users\\x\\a.txt"), "a.txt");
        assert_eq!(safe_file_name(".bashrc"), "bashrc");
        assert_eq!(safe_file_name("   "), "download");
        assert_eq!(safe_file_name("a\nb.txt"), "ab.txt");
        assert_eq!(safe_file_name("photo.png"), "photo.png");
        // Nothing invisible that reorders the name.
        assert_eq!(safe_file_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_file_name("\u{200B}.bashrc\u{2069}"), "bashrc");
        // Nothing Windows forbids or reads as more than a name.
        assert_eq!(safe_file_name("a<b>c:d\"e|f?g*.txt"), "a_b_c_d_e_f_g_.txt");
        assert_eq!(safe_file_name("notes.txt:run.exe"), "notes.txt_run.exe");
        assert_eq!(safe_file_name("setup.exe. . "), "setup.exe");
        assert_eq!(safe_file_name(" . . "), "download");
        for device in [
            "CON",
            "prn.txt",
            "Aux.tar.gz",
            "nul",
            "COM1",
            "com9.log",
            "LPT1 .txt",
            "COM¹",
            "CONIN$",
            "con.",
        ] {
            assert!(safe_file_name(device).starts_with('_'), "{device}");
        }
        for plain in ["CONsole.txt", "COM0", "COM10", "lpt", "mycon", "a.con"] {
            assert_eq!(safe_file_name(plain), plain);
        }
    }

    #[test]
    fn previewable_images_by_extension() {
        assert!(is_previewable_image("a.PNG"));
        assert!(is_previewable_image("IMG_1.HEIC"));
        assert!(!is_previewable_image("a.svg"));
        assert!(!is_previewable_image("png"));
    }

    #[test]
    fn blurhash_decodes_to_rgba() {
        let hash = "LEHV6nWB2yk8pyo0adR*.7kCMdnj";
        let pixels = blurhash_rgba(hash, 8, 6).expect("valid hash");
        assert_eq!(pixels.len(), 8 * 6 * 4);
        assert!(blurhash_rgba("not a hash", 8, 6).is_none());
    }

    #[test]
    fn media_loads_by_itself_unless_auto_load_is_off() {
        assert!(!waits_for_view(true, false, false, false));
        assert!(waits_for_view(false, false, false, false));
        // Clicked "View".
        assert!(!waits_for_view(false, true, false, false));
        // A spoiler has its own click, our own upload is local.
        assert!(!waits_for_view(false, false, true, false));
        assert!(!waits_for_view(false, false, false, true));
    }

    #[test]
    fn viewing_is_remembered_apart_from_the_spoiler() {
        assert_eq!(view_key("$e:mxc://a/b"), "view:$e:mxc://a/b");
        assert_ne!(view_key("k"), "k");
    }

    #[test]
    fn text_types_open_in_the_viewer() {
        assert!(is_readable_text(Some("text/plain"), "a.txt"));
        assert!(is_readable_text(
            Some("text/markdown; charset=utf-8"),
            "a.md"
        ));
        assert!(is_readable_text(Some("Application/JSON"), "a.json"));
        assert!(is_readable_text(Some("application/x-sh"), "run"));
        assert!(is_readable_text(None, "dump.SQL"));
        assert!(is_readable_text(Some("application/octet-stream"), "q.sql"));
        assert!(!is_readable_text(Some("application/pdf"), "a.pdf"));
        assert!(!is_readable_text(Some("application/octet-stream"), "a.bin"));
        assert!(!is_readable_text(None, "sql"));
        assert!(!is_readable_text(None, "notes"));
    }

    #[test]
    fn text_is_shown_as_clean_lines() {
        let page = text_page(b"one\r\n\ttwo\n\nthree");
        assert_eq!(page.lines, ["one", "    two", "", "three"]);
        assert_eq!(page.hidden_lines, 0);
        assert_eq!(text_page(b"").lines, Vec::<String>::new());
        // Bytes that are not UTF-8 do not stop the viewer.
        assert_eq!(text_page(&[b'a', 0xff, b'b']).lines, ["a\u{fffd}b"]);
    }

    #[test]
    fn a_long_file_shows_its_first_lines_and_counts_the_rest() {
        let text = "x\n".repeat(MAX_TEXT_LINES + 7);
        let page = text_page(text.as_bytes());
        assert_eq!(page.lines.len(), MAX_TEXT_LINES);
        assert_eq!(page.hidden_lines, 7);
    }

    #[test]
    fn plain_files_open_in_the_viewer_that_fits() {
        assert_eq!(
            file_viewer(Some("application/pdf"), "a.pdf"),
            Some(FileViewer::Pdf)
        );
        assert_eq!(file_viewer(None, "scan.PDF"), Some(FileViewer::Pdf));
        assert_eq!(
            file_viewer(Some("text/plain"), "notes.txt"),
            Some(FileViewer::Text)
        );
        assert_eq!(file_viewer(None, "query.sql"), Some(FileViewer::Text));
        assert_eq!(file_viewer(Some("application/zip"), "a.zip"), None);
    }

    #[test]
    fn a_big_declared_size_is_refused_before_the_download() {
        assert!(!text_too_big(None));
        assert!(!text_too_big(Some(MAX_TEXT_BYTES)));
        assert!(text_too_big(Some(MAX_TEXT_BYTES + 1)));
    }

    #[test]
    fn zoom_steps_stay_in_range_and_do_not_drift() {
        let step = |zoom, steps| step_zoom(zoom, steps, ZOOM_MAX);
        let mut zoom = 1.;
        for _ in 0..3 {
            zoom = step(zoom, 1);
        }
        assert_eq!(zoom, 1.6);
        assert_eq!(step(ZOOM_MAX, 1), ZOOM_MAX);
        assert_eq!(step(0.2, -1), ZOOM_MIN);
        assert_eq!(step(ZOOM_MIN, -1), ZOOM_MIN);
        assert_eq!(step(4.9, 1), ZOOM_MAX);
    }

    #[test]
    fn a_step_beyond_five_times_does_not_jump_back() {
        assert_eq!(step_zoom(9., 1, 20.), 9.2);
        assert_eq!(step_zoom(19.9, 1, 20.), 20.);
        // The window grew, which lowered the limit: "+" stays, "−" goes down.
        assert_eq!(step_zoom(9., 1, 5.), 9.);
        assert_eq!(step_zoom(9., -1, 5.), 8.8);
    }

    #[test]
    fn a_long_screenshot_zooms_further_than_a_small_picture() {
        // 1000 x 8000 fitted into a height of 850.
        let (width, _) = fit_within((1000., 8000.), (1200., 850.));
        assert_eq!(zoom_limit(width, 1000.), 2000. / width);
        assert!(zoom_limit(width, 1000.) > 18.);
        assert_eq!(zoom_limit(400., 400.), ZOOM_MAX);
        assert_eq!(zoom_limit(1., 100_000.), 40.);
        for (fitted, natural) in [
            (0., 100.),
            (100., 0.),
            (f32::NAN, 100.),
            (100., f32::INFINITY),
        ] {
            assert_eq!(zoom_limit(fitted, natural), ZOOM_MAX);
        }
    }

    #[test]
    fn the_point_under_the_pointer_stays_under_it() {
        // Which point of the fitted picture is at `at`.
        let under = |zoom: f32, pan: (f32, f32), at: (f32, f32)| {
            ((at.0 - pan.0) / zoom, (at.1 - pan.1) / zoom)
        };
        let close =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01;
        let at = (200., -80.);
        let (zoom, pan) = zoom_at(1., (0., 0.), 2.5, at, 1., ZOOM_MAX);
        assert_eq!(zoom, 2.5);
        assert!(close(under(zoom, pan, at), under(1., (0., 0.), at)));
        let (back, moved) = zoom_at(zoom, pan, 0.8, (-40., 10.), 1., ZOOM_MAX);
        assert_eq!(back, 2.);
        assert!(close(
            under(back, moved, (-40., 10.)),
            under(zoom, pan, (-40., 10.))
        ));
    }

    #[test]
    fn zooming_out_to_fit_centres_the_picture() {
        assert_eq!(
            zoom_at(2., (50., 60.), 0.1, (200., 100.), 1., ZOOM_MAX),
            (1., (0., 0.))
        );
        // Nearly there is there.
        assert_eq!(
            zoom_at(1.05, (5., 5.), 0.958, (9., 9.), 1., ZOOM_MAX),
            (1., (0., 0.))
        );
    }

    #[test]
    fn small_steps_leave_fit() {
        let mut zoomed = (1., (0., 0.));
        for _ in 0..10 {
            zoomed = zoom_at(zoomed.0, zoomed.1, 1.004, (100., 0.), 1., ZOOM_MAX);
        }
        assert!(zoomed.0 > 1.03, "{zoomed:?}");
    }

    #[test]
    fn zooming_keeps_its_limits() {
        assert_eq!(zoom_at(4., (0., 0.), 3., (0., 0.), 1., 5.).0, 5.);
        // "−" went below "fit": the wheel comes up from there and does not go further down.
        assert_eq!(zoom_at(0.6, (0., 0.), 0.5, (0., 0.), 0.6, 5.).0, 0.6);
        assert_eq!(zoom_at(0.6, (0., 0.), 1.25, (0., 0.), 0.6, 5.).0, 0.75);
        for factor in [0., -1., f32::NAN, f32::INFINITY] {
            assert_eq!(
                zoom_at(2., (3., 4.), factor, (9., 9.), 1., 5.),
                (2., (3., 4.))
            );
        }
    }

    #[test]
    fn a_double_click_shows_a_large_picture_at_its_own_size() {
        assert_eq!(double_click_zoom(500., 4000.), 8.);
        assert_eq!(double_click_zoom(500., 600.), 2.);
        assert_eq!(double_click_zoom(0., 600.), 2.);
        assert_eq!(double_click_zoom(0., 0.), 2.);
    }

    #[test]
    fn the_zoom_chip_toggles_between_fit_and_double() {
        assert_eq!(toggle_zoom(1.), 2.);
        assert_eq!(toggle_zoom(2.), 1.);
        assert_eq!(toggle_zoom(0.6), 1.);
        assert_eq!(
            toggle_zoom(step_zoom(step_zoom(1., 1, ZOOM_MAX), -1, ZOOM_MAX)),
            2.
        );
        assert_eq!(zoom_label(1.), "100%");
        assert_eq!(zoom_label(0.8), "80%");
        assert_eq!(zoom_label(1.6), "160%");
    }

    #[test]
    fn only_a_zoomed_picture_can_be_dragged() {
        assert_eq!(pan_by((5., 5.), (3., -2.), 1.), (0., 0.));
        assert_eq!(pan_by((5., 5.), (3., -2.), 2.), (8., 3.));
        assert_eq!(pan_by((0., 0.), (1., 1.), 0.5), (1., 1.));
    }

    #[test]
    fn the_picture_is_centred_in_the_area_and_follows_the_pan() {
        assert_eq!(
            picture_origin((0., 56.), (1000., 600.), (400., 200.), (0., 0.)),
            (300., 256.)
        );
        assert_eq!(
            picture_origin((0., 56.), (1000., 600.), (2000., 1000.), (10., -20.)),
            (-490., -164.)
        );
    }
}
