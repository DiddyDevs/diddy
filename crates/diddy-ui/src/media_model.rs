//! Pure helpers for showing and sending media: sizes, labels and file names.
//! Kept apart from the views so they can be unit-tested.

use diddy_core::{MediaContent, MediaKind, UploadProgress, format_size};

pub const IMAGE_MAX: (f32, f32) = (400., 320.);
pub const VIDEO_MAX: (f32, f32) = (400., 360.);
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
        MediaKind::Video => VIDEO_MAX,
        _ => IMAGE_MAX,
    };
    match (media.width, media.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => fit_within((w as f32, h as f32), max),
        _ => UNKNOWN_BOX,
    }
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
    match upload_fraction(progress) {
        Some(fraction) => diddy_i18n::t!(
            "Uploading {{percent}}%",
            percent = (fraction * 100.).floor() as u32
        )
        .to_owned(),
        None => diddy_i18n::t!("Uploading…").to_owned(),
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
/// control characters, never empty. Senders choose these names.
pub fn safe_file_name(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>();
    let base = base.trim().trim_start_matches('.').trim();
    if base.is_empty() {
        "download".to_owned()
    } else {
        base.to_owned()
    }
}

/// The name a video gets in the folder the system's player opens it from:
/// a tag from its source, so a second Play reuses the file and two videos
/// with the same name do not overwrite each other, then the file's own name,
/// with an extension from its type when it has none, since players go by it.
pub fn playback_file_name(source_uri: &str, filename: &str, mimetype: Option<&str>) -> String {
    // FNV-1a: stable across runs and platforms, unlike `DefaultHasher`.
    let tag = source_uri
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let name: String = safe_file_name(filename).chars().take(100).collect();
    let has_extension = name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && (1..=5).contains(&ext.len()));
    let extension = if has_extension {
        None
    } else {
        video_extension(mimetype)
    };
    match extension {
        Some(extension) => format!("{tag:016x}-{name}.{extension}"),
        None => format!("{tag:016x}-{name}"),
    }
}

/// The usual file extension of a video type.
fn video_extension(mimetype: Option<&str>) -> Option<&'static str> {
    let essence = mimetype?.split(';').next()?.trim().to_ascii_lowercase();
    Some(match essence.as_str() {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "video/ogg" => "ogv",
        "video/x-msvideo" => "avi",
        "video/3gpp" => "3gp",
        "video/mpeg" => "mpeg",
        _ => return None,
    })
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
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| line.replace('\t', "    "))
        .collect();
    let hidden_lines = lines.len().saturating_sub(MAX_TEXT_LINES);
    lines.truncate(MAX_TEXT_LINES);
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
pub const ZOOM_MAX: f32 = 5.;

/// One step of "+" (`steps` > 0) or "−" (`steps` < 0) from `zoom`, kept in
/// the viewer's range and rounded to whole percents so repeated steps do not
/// drift (0.2 + 0.2 + 0.2 is not 0.6 in `f32`).
pub fn step_zoom(zoom: f32, steps: i32) -> f32 {
    let next = zoom + ZOOM_STEP * steps as f32;
    ((next.clamp(ZOOM_MIN, ZOOM_MAX)) * 100.).round() / 100.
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
    fn a_video_to_play_keeps_its_name_behind_a_tag_from_its_source() {
        let name = playback_file_name("mxc://x/a", "Holiday.mp4", Some("video/mp4"));
        assert!(name.ends_with("-Holiday.mp4"));
        assert_eq!(name.len(), 16 + 1 + "Holiday.mp4".len());
        // The same source gives the same file, another source another one.
        assert_eq!(
            name,
            playback_file_name("mxc://x/a", "Holiday.mp4", Some("video/mp4"))
        );
        assert_ne!(
            name,
            playback_file_name("mxc://x/b", "Holiday.mp4", Some("video/mp4"))
        );
    }

    #[test]
    fn a_video_without_an_extension_gets_one_from_its_type() {
        assert!(
            playback_file_name("mxc://x/a", "clip", Some("video/webm")).ends_with("-clip.webm")
        );
        assert!(
            playback_file_name("mxc://x/a", "clip", Some("video/QuickTime; codecs=x"))
                .ends_with("-clip.mov")
        );
        assert!(
            playback_file_name("mxc://x/a", "clip", Some("video/x-unknown")).ends_with("-clip")
        );
        assert!(playback_file_name("mxc://x/a", "clip", None).ends_with("-clip"));
        // Folders in the name and hidden-file dots are dropped.
        assert!(
            playback_file_name("mxc://x/a", "../../.secret.mp4", None).ends_with("-secret.mp4")
        );
        assert!(playback_file_name("mxc://x/a", "", Some("video/mp4")).ends_with("-download.mp4"));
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
        assert_eq!(inline_box(&video), (203., 360.));
        let mut image = media(MediaKind::Image, "p.png");
        image.width = Some(720);
        image.height = Some(1280);
        assert_eq!(inline_box(&image), (180., 320.));
    }

    #[test]
    fn upload_progress_text() {
        let progress = |sent, total| UploadProgress { sent, total };
        assert_eq!(upload_fraction(progress(1, 4)), Some(0.25));
        assert_eq!(upload_fraction(progress(9, 4)), Some(1.0));
        assert_eq!(upload_fraction(progress(0, 0)), None);
        assert_eq!(upload_label(progress(459, 1000)), "Uploading 45%");
        assert_eq!(upload_label(progress(0, 0)), "Uploading…");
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
        let mut zoom = 1.;
        for _ in 0..3 {
            zoom = step_zoom(zoom, 1);
        }
        assert_eq!(zoom, 1.6);
        assert_eq!(step_zoom(ZOOM_MAX, 1), ZOOM_MAX);
        assert_eq!(step_zoom(0.2, -1), ZOOM_MIN);
        assert_eq!(step_zoom(ZOOM_MIN, -1), ZOOM_MIN);
        assert_eq!(step_zoom(4.9, 1), ZOOM_MAX);
    }

    #[test]
    fn the_zoom_chip_toggles_between_fit_and_double() {
        assert_eq!(toggle_zoom(1.), 2.);
        assert_eq!(toggle_zoom(2.), 1.);
        assert_eq!(toggle_zoom(0.6), 1.);
        assert_eq!(toggle_zoom(step_zoom(step_zoom(1., 1), -1)), 2.);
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
