//! Images, stickers, videos, audio and files in the timeline, and sending them.
//!
//! The mapping from Matrix message types to plain DTOs is split into small
//! pure functions (caption rules, MIME → kind, preview choice) so it can be
//! tested without a homeserver. Fetching and uploading live at the bottom.

use diddy_i18n::t;
use std::collections::VecDeque;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt as _;
use matrix_sdk::attachment::AttachmentConfig;
use matrix_sdk::attachment::{
    AttachmentInfo, BaseAudioInfo, BaseFileInfo, BaseImageInfo, BaseVideoInfo, Thumbnail,
};
use matrix_sdk::media::{MediaFormat, MediaThumbnailSettings};
use matrix_sdk::ruma::api::client::media::get_content_thumbnail::v3::Method;
use matrix_sdk::ruma::events::room::message::{FormattedBody, MessageFormat, MessageType};
use matrix_sdk::ruma::events::room::{ImageInfo, MediaSource};
use matrix_sdk::ruma::html::{HtmlSanitizerMode, RemoveReplyFallback};
use matrix_sdk::ruma::{EventId, TransactionId, UInt};
use matrix_sdk_ui::Timeline;

use crate::ahead::{Ahead, ahead, in_turn};
use crate::image_limits::PictureFormat;
use crate::outgoing::caption_content;
use crate::service::message_actions::file_reply;
use crate::service::{Core, CoreFuture};
use crate::timeline::EventContent;
use crate::visible_text;

/// Largest side of the thumbnail we upload next to an image.
const THUMBNAIL_MAX: (u32, u32) = (800, 600);
/// JPEG quality of the thumbnail of a photo or a video.
const PHOTO_QUALITY: u8 = 80;
/// The same for a picture with an alpha channel, which mostly is a screenshot: at 80 there are
/// smudges around its text, at 90 one has to enlarge it to find any.
const SCREENSHOT_QUALITY: u8 = 90;
/// Images this small are previewed from the original instead of a server-made
/// thumbnail: the request is cheap and the picture is not downscaled twice.
const SMALL_IMAGE: u64 = 512 * 1024;
/// Animated images are previewed from the original so they move, up to this size.
const ANIMATED_PREVIEW_MAX: u64 = 12 * 1024 * 1024;
/// Largest side asked of the server for a preview thumbnail (2× for HiDPI).
const PREVIEW_PIXELS: u32 = 640;
/// How many files are read, scaled and hashed at once when several are sent.
const PREPARED_AT_ONCE: usize = 3;
/// How much of them is held in memory for that. A bigger file is prepared on its own.
const PREPARED_MIB: u32 = 64;
/// Where [`Core::look_early`] gets its turns: two files at a time.
static LOOKING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// How much of a file tells its type ([`guess_mime`]).
const HEAD: u64 = 64;
/// The biggest file downloaded after the server could not scale it, in case
/// it is a HEIC under another name.
const HEIC_FALLBACK_MAX: u64 = 20 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Sticker,
    Video,
    Audio,
    File,
}

/// Where the bytes of a media file live. Opaque to the UI: hand it back to
/// [`Core::fetch_media_source`], which decrypts if needed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MediaSourceRef {
    Plain(String),
    /// A user-started video in an FxTwitter card, never a Matrix attachment.
    XVideo(String),
    /// An encrypted file; `json` is the serialised key material, kept as text
    /// so no matrix-sdk type crosses into the UI.
    Encrypted {
        url: String,
        json: String,
    },
}

impl MediaSourceRef {
    /// The source URI, which identifies the file in caches.
    pub fn uri(&self) -> &str {
        match self {
            Self::Plain(url) | Self::XVideo(url) | Self::Encrypted { url, .. } => url,
        }
    }

    pub fn is_encrypted(&self) -> bool {
        matches!(self, Self::Encrypted { .. })
    }

    /// A name for a copy of the file on disk, see
    /// [`crate::media_stream::cache_name`].
    pub fn cache_name(&self) -> Result<String> {
        crate::media_stream::cache_name(&self.to_sdk()?)
    }

    fn from_sdk(source: &MediaSource) -> Self {
        match source {
            MediaSource::Plain(uri) => Self::Plain(uri.to_string()),
            MediaSource::Encrypted(file) => Self::Encrypted {
                url: file.url.to_string(),
                json: serde_json::to_string(source).unwrap_or_default(),
            },
        }
    }

    pub(crate) fn to_sdk(&self) -> Result<MediaSource> {
        match self {
            Self::XVideo(_) => bail!("a post video is not a Matrix attachment"),
            Self::Plain(url) => crate::media::validate_mxc(url).map(MediaSource::Plain),
            Self::Encrypted { json, .. } => {
                let source =
                    serde_json::from_str(json).context("invalid encryption info of the file")?;
                if let MediaSource::Encrypted(file) = &source {
                    crate::media::validate_encrypted_url(file.url.as_str())?;
                }
                Ok(source)
            }
        }
    }
}

/// How much of a file to download.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FetchFormat {
    File,
    /// A server-side scaled copy. Only valid for plain sources: encrypted
    /// files cannot be scaled by the server and are fetched whole.
    Thumbnail {
        width: u32,
        height: u32,
    },
}

/// What to download to show a picture inline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaPreview {
    pub source: MediaSourceRef,
    pub format: FetchFormat,
    /// If the server cannot scale the picture, the file itself is downloaded
    /// and shown if it is a HEIC ([`Core::fetch_preview`]).
    pub heic_fallback: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caption {
    pub body: String,
    pub formatted_html: Option<String>,
}

/// Upload progress of a local echo, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UploadProgress {
    pub sent: u64,
    pub total: u64,
}

pub const SPOILER_KEY: &str = "page.codeberg.everypizza.msc4193.spoiler";
pub const SPOILER_REASON_KEY: &str = "page.codeberg.everypizza.msc4193.spoiler.reason";

/// A picture or video the sender marked as a spoiler: hidden until clicked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spoiler {
    /// Shown as a tooltip on the "Spoiler" chip.
    pub reason: Option<String>,
}

/// Reads the spoiler mark from an event's `content`.
pub fn spoiler_of(content: &serde_json::Value) -> Option<Spoiler> {
    (content.get(SPOILER_KEY)? == &serde_json::Value::Bool(true)).then(|| Spoiler {
        reason: content
            .get(SPOILER_REASON_KEY)
            .and_then(|r| r.as_str())
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_owned),
    })
}

pub fn spoiler_extra_content(
    kind: MediaKind,
    spoiler: bool,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    matches!(kind, MediaKind::Image | MediaKind::Video).then(|| {
        let mut extra = serde_json::Map::new();
        extra.insert(SPOILER_KEY.to_owned(), serde_json::Value::Bool(spoiler));
        extra
    })
}

/// Maximum spoiler upload transaction ids kept for local-echo matching.
const MAX_SPOILER_ECHOES: usize = 128;

/// Transaction ids of our own uploads marked as spoilers: their local echo
/// has no event JSON to read the mark from.
static SPOILER_ECHOES: LazyLock<Mutex<VecDeque<String>>> = LazyLock::new(Default::default);

fn record_spoiler_echo(transaction_id: String) {
    if let Ok(mut echoes) = SPOILER_ECHOES.lock() {
        if echoes.len() >= MAX_SPOILER_ECHOES {
            echoes.pop_front();
        }
        echoes.push_back(transaction_id);
    }
}

/// Whether this local echo is one of our spoiler uploads.
pub(crate) fn is_spoiler_echo(transaction_id: &str) -> bool {
    SPOILER_ECHOES
        .lock()
        .is_ok_and(|echoes| echoes.iter().any(|id| id == transaction_id))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaContent {
    pub kind: MediaKind,
    pub filename: String,
    pub caption: Option<Caption>,
    pub mimetype: Option<String>,
    pub size: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub blurhash: Option<String>,
    pub duration_ms: Option<u64>,
    pub source: MediaSourceRef,
    /// Present for images, stickers and anything with a thumbnail.
    pub preview: Option<MediaPreview>,
    /// Whether the picture may be animated (GIF, animated WebP).
    pub animated: bool,
    /// Set while this is a local echo that is still uploading.
    pub upload: Option<UploadProgress>,
    /// Hidden behind a "Spoiler" chip until clicked.
    pub spoiler: Option<Spoiler>,
    /// Set for a voice message (`org.matrix.msc3245.voice`), an audio message
    /// that shows a waveform instead of a file name.
    pub voice: Option<crate::voice::VoiceDetails>,
}

/// The caption of a media message as defined by the spec: the `body` counts
/// as a caption only if a `filename` is set and differs from it. Formatted
/// text is kept only as HTML.
pub fn caption_of(
    body: &str,
    filename: Option<&str>,
    formatted: Option<&FormattedBody>,
) -> Option<Caption> {
    let filename = filename?;
    if filename == body || body.trim().is_empty() {
        return None;
    }
    Some(Caption {
        body: body.to_owned(),
        formatted_html: formatted
            .filter(|f| f.format == MessageFormat::Html)
            .map(sanitized_html),
    })
}

/// The SDK sanitizes the HTML of text messages but leaves captions as sent, so
/// they get the same here: its bound on abusive HTML (vendor/ruma-html), off
/// the UI thread. Like the timeline, which uses the compat mode.
fn sanitized_html(formatted: &FormattedBody) -> String {
    let mut formatted = formatted.clone();
    formatted.sanitize_html(HtmlSanitizerMode::Compat, RemoveReplyFallback::Yes);
    formatted.body
}

/// The kind of attachment for a MIME type, as sent in `msgtype`.
pub fn kind_for_mime(mime: &str) -> MediaKind {
    let essence = mime
        .split(';')
        .next()
        .unwrap_or(mime)
        .trim()
        .to_ascii_lowercase();
    match essence.split('/').next() {
        Some("image") => MediaKind::Image,
        Some("video") => MediaKind::Video,
        Some("audio") => MediaKind::Audio,
        _ => MediaKind::File,
    }
}

/// Whether the MIME type is a format that may hold several frames.
pub fn may_animate(mime: &str) -> bool {
    matches!(
        mime.trim().to_ascii_lowercase().as_str(),
        "image/gif" | "image/webp" | "image/apng"
    )
}

/// Decides what to download to show an image inline.
///
/// Small files and animations come whole; for big pictures a thumbnail the
/// sender uploaded wins, otherwise the server scales one. Encrypted files
/// cannot be scaled by the server, so they use the sender's thumbnail or the
/// whole file, and so do HEIC photos (`heic`: the message says it is one),
/// which servers cannot scale either.
pub fn choose_preview(
    source: &MediaSourceRef,
    thumbnail: Option<&MediaSourceRef>,
    size: Option<u64>,
    animated: bool,
    heic: bool,
) -> MediaPreview {
    let whole = MediaPreview {
        source: source.clone(),
        format: FetchFormat::File,
        heic_fallback: false,
    };
    if animated && size.is_none_or(|s| s <= ANIMATED_PREVIEW_MAX) {
        return whole;
    }
    if size.is_some_and(|s| s <= SMALL_IMAGE) {
        return whole;
    }
    if let Some(thumbnail) = thumbnail {
        return MediaPreview {
            source: thumbnail.clone(),
            format: FetchFormat::File,
            heic_fallback: false,
        };
    }
    if source.is_encrypted() || heic && size.is_none_or(|s| s <= crate::heif::MAX_PHOTO_BYTES) {
        return whole;
    }
    MediaPreview {
        source: source.clone(),
        format: FetchFormat::Thumbnail {
            width: PREVIEW_PIXELS,
            height: PREVIEW_PIXELS,
        },
        heic_fallback: size.is_some_and(|s| s <= HEIC_FALLBACK_MAX),
    }
}

fn uint(value: Option<UInt>) -> Option<u64> {
    value.map(u64::from)
}

fn dimension(value: Option<UInt>) -> Option<u32> {
    value.and_then(|v| u32::try_from(u64::from(v)).ok())
}

/// The metadata shared by all media message types.
struct Parts<'a> {
    kind: MediaKind,
    body: &'a str,
    filename: Option<&'a str>,
    formatted: Option<&'a FormattedBody>,
    source: &'a MediaSource,
    mimetype: Option<&'a String>,
    size: Option<UInt>,
    width: Option<UInt>,
    height: Option<UInt>,
    blurhash: Option<&'a String>,
    duration: Option<std::time::Duration>,
    thumbnail: Option<&'a MediaSource>,
}

fn build(parts: Parts<'_>) -> MediaContent {
    let source = MediaSourceRef::from_sdk(parts.source);
    let thumbnail = parts.thumbnail.map(MediaSourceRef::from_sdk);
    let size = uint(parts.size);
    let animated = parts.mimetype.is_some_and(|m| may_animate(m));
    let heic = crate::heif::named_heic(
        parts.mimetype.map(String::as_str),
        parts.filename.unwrap_or(parts.body),
    );
    let preview = match parts.kind {
        MediaKind::Image => Some(choose_preview(
            &source,
            thumbnail.as_ref(),
            size,
            animated,
            heic,
        )),
        // Stickers are small; never scale them.
        MediaKind::Sticker => Some(MediaPreview {
            source: source.clone(),
            format: FetchFormat::File,
            heic_fallback: false,
        }),
        // A video's poster frame, if the sender uploaded one.
        MediaKind::Video => thumbnail.clone().map(|source| MediaPreview {
            source,
            format: FetchFormat::File,
            heic_fallback: false,
        }),
        MediaKind::Audio | MediaKind::File => None,
    };
    MediaContent {
        kind: parts.kind,
        // What is shown: a right-to-left override would make "fdp.exe" read
        // as "exe.pdf".
        filename: visible_text::clean(parts.filename.unwrap_or(parts.body)).into_owned(),
        caption: caption_of(parts.body, parts.filename, parts.formatted),
        mimetype: parts.mimetype.cloned(),
        size,
        width: dimension(parts.width),
        height: dimension(parts.height),
        blurhash: parts.blurhash.cloned(),
        duration_ms: parts
            .duration
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        source,
        preview,
        animated,
        upload: None,
        spoiler: None,
        voice: None,
    }
}

/// Maps `m.image`, `m.video`, `m.audio` and `m.file` messages. Other message
/// types return `None`. A file that names itself a HEIC photo is an image
/// ([`crate::heif::file_is_photo`]).
pub(crate) fn map_media_message(msgtype: &MessageType) -> Option<EventContent> {
    let content = match msgtype {
        MessageType::Image(c) => {
            let info = c.info.as_deref();
            build(Parts {
                kind: MediaKind::Image,
                body: &c.body,
                filename: c.filename.as_deref(),
                formatted: c.formatted.as_ref(),
                source: &c.source,
                mimetype: info.and_then(|i| i.mimetype.as_ref()),
                size: info.and_then(|i| i.size),
                width: info.and_then(|i| i.width),
                height: info.and_then(|i| i.height),
                blurhash: info.and_then(|i| i.blurhash.as_ref()),
                duration: None,
                thumbnail: info.and_then(|i| i.thumbnail_source.as_ref()),
            })
        }
        MessageType::Video(c) => {
            let info = c.info.as_deref();
            build(Parts {
                kind: MediaKind::Video,
                body: &c.body,
                filename: c.filename.as_deref(),
                formatted: c.formatted.as_ref(),
                source: &c.source,
                mimetype: info.and_then(|i| i.mimetype.as_ref()),
                size: info.and_then(|i| i.size),
                width: info.and_then(|i| i.width),
                height: info.and_then(|i| i.height),
                blurhash: info.and_then(|i| i.blurhash.as_ref()),
                duration: info.and_then(|i| i.duration),
                thumbnail: info.and_then(|i| i.thumbnail_source.as_ref()),
            })
        }
        MessageType::Audio(c) => {
            let info = c.info.as_deref();
            let mut audio = build(Parts {
                kind: MediaKind::Audio,
                body: &c.body,
                filename: c.filename.as_deref(),
                formatted: c.formatted.as_ref(),
                source: &c.source,
                mimetype: info.and_then(|i| i.mimetype.as_ref()),
                size: info.and_then(|i| i.size),
                width: None,
                height: None,
                blurhash: None,
                duration: info.and_then(|i| i.duration),
                thumbnail: None,
            });
            audio.voice = crate::voice::voice_details(c.voice.is_some(), c.audio.as_ref());
            if audio.duration_ms.is_none() {
                audio.duration_ms = c
                    .audio
                    .as_ref()
                    .map(|a| u64::try_from(a.duration.as_millis()).unwrap_or(u64::MAX));
            }
            audio
        }
        MessageType::File(c) => {
            let info = c.info.as_deref();
            let photo = crate::heif::file_is_photo(
                info.and_then(|i| i.mimetype.as_deref()),
                c.filename.as_deref().unwrap_or(&c.body),
                info.and_then(|i| uint(i.size)),
            );
            build(Parts {
                kind: if photo {
                    MediaKind::Image
                } else {
                    MediaKind::File
                },
                body: &c.body,
                filename: c.filename.as_deref(),
                formatted: c.formatted.as_ref(),
                source: &c.source,
                mimetype: info.and_then(|i| i.mimetype.as_ref()),
                size: info.and_then(|i| i.size),
                width: None,
                height: None,
                blurhash: None,
                duration: None,
                thumbnail: info
                    .and_then(|i| i.thumbnail_source.as_ref())
                    .filter(|_| photo),
            })
        }
        _ => return None,
    };
    Some(EventContent::Media(Box::new(content)))
}

/// Maps an `m.sticker`. The sticker's `body` is its description, never a caption.
pub(crate) fn map_sticker(body: &str, info: &ImageInfo, source: &MediaSource) -> EventContent {
    let mut content = build(Parts {
        kind: MediaKind::Sticker,
        body,
        filename: None,
        formatted: None,
        source,
        mimetype: info.mimetype.as_ref(),
        size: info.size,
        width: info.width,
        height: info.height,
        blurhash: info.blurhash.as_ref(),
        duration: None,
        thumbnail: None,
    });
    content.animated = content.mimetype.as_deref().is_some_and(may_animate);
    EventContent::Media(Box::new(content))
}

/// Fills in the upload progress of a local echo.
pub(crate) fn set_upload_progress(content: &mut EventContent, current: usize, total: usize) {
    if let EventContent::Media(media) = content {
        media.upload = Some(UploadProgress {
            sent: current as u64,
            total: total as u64,
        });
    }
}

/// A short label for lists and notifications, e.g. "Photo".
pub fn kind_label(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Image => t!("Photo"),
        MediaKind::Sticker => t!("Sticker"),
        MediaKind::Video => t!("Video"),
        MediaKind::Audio => t!("Audio"),
        MediaKind::File => t!("File"),
    }
}

/// "1.4 MB", "820 KB", "12 B" with decimal units, as file managers show them.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    if value >= 10.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// One line standing for a media message where it is quoted: its caption, or
/// else what it is. Pictures, videos and stickers are named by their kind
/// ("Photo"), since their file name is mostly made up by the sending client
/// ("pasted-image.png", "IMG_2041.jpg"); files and audio by their name
/// ("report.pdf"), which is what tells them apart.
pub fn media_summary(media: &MediaContent) -> String {
    if let Some(caption) = &media.caption {
        return caption.body.clone();
    }
    if media.voice.is_some() {
        return t!("Voice message").to_owned();
    }
    match media.kind {
        MediaKind::File | MediaKind::Audio if !media.filename.trim().is_empty() => {
            media.filename.clone()
        }
        kind => kind_label(kind).to_owned(),
    }
}

/// Fails if the file is larger than the server accepts. A server that does not
/// say what it accepts never blocks an upload.
pub fn check_upload_size(size: u64, max: Option<u64>) -> Result<()> {
    match max {
        Some(max) if size > max => bail!(diddy_i18n::t!(
            "The file size exceeds the limit. Maximum allowed size is {{max}}, but the uploaded file is {{size}}.",
            max = format_size(max),
            size = format_size(size)
        )),
        _ => Ok(()),
    }
}

/// Why a message could not be sent, in words: the SDK's own text, unless the
/// homeserver (or a proxy in front of it) refused the upload as too large, or
/// there was no answer.
/// `error` is the SDK error as text; failures read back from the store after a
/// restart only exist as text, so this works on that alone. `file` is the name
/// and size of the file, for a media message.
pub(crate) fn send_failure_text(error: &str, file: Option<(&str, Option<u64>)>) -> String {
    // The SDK's own check against the advertised limit.
    let sdk_check = error.contains("too large to upload");
    // `[413 / M_TOO_LARGE] …` from the homeserver, `[413] <non-json bytes>`
    // from a proxy with a lower limit.
    let refused = error.contains("M_TOO_LARGE") || error.contains("[413");
    if !sdk_check && !refused {
        return crate::no_answer::in_the_words_of_diddy(error);
    }
    let Some((name, size)) = file else {
        return t!("The message is larger than your homeserver accepts.").to_owned();
    };
    let max = number_after(error, "Maximum upload length is ");
    let size = number_after(error, "tried to upload ").or(size);
    match (size, max) {
        (Some(size), Some(max)) => diddy_i18n::t!(
            "{{name}} is {{size}}, your homeserver accepts at most {{max}}.",
            name = name,
            size = format_size(size),
            max = format_size(max)
        ),
        (None, Some(max)) => diddy_i18n::t!(
            "{{name}} is larger than your homeserver accepts (at most {{max}}).",
            name = name,
            max = format_size(max)
        ),
        (Some(size), None) => diddy_i18n::t!(
            "{{name}} ({{size}}) is larger than your homeserver accepts.",
            name = name,
            size = format_size(size)
        ),
        (None, None) => diddy_i18n::t!(
            "{{name}} is larger than your homeserver accepts.",
            name = name
        ),
    }
}

/// The number right after `prefix` in `text`.
fn number_after(text: &str, prefix: &str) -> Option<u64> {
    let rest = &text[text.find(prefix)? + prefix.len()..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// The MIME type of a file: the content for pictures (the extension of a
/// pasted or renamed file is unreliable), the extension for everything else.
pub fn guess_mime(filename: &str, bytes: &[u8]) -> String {
    if let Some(format) = picture_format(bytes) {
        return format.to_mime_type().to_owned();
    }
    mime_guess::from_path(filename)
        .first()
        .map(|m| m.to_string())
        .unwrap_or_else(|| "application/octet-stream".to_owned())
}

/// The format of a picture. BMP ("BM") and PNM ("P1" to "P7") begin with two
/// letters that any text may begin with, so those need more than that.
fn picture_format(bytes: &[u8]) -> Option<image::ImageFormat> {
    let format = image::guess_format(bytes).ok()?;
    let sure = match format {
        // The size of the second header, at a fixed place; there are only these.
        image::ImageFormat::Bmp => bytes
            .get(14..18)
            .is_some_and(|size| matches!(size, [12 | 16 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0])),
        // Text itself: only the extension can tell.
        image::ImageFormat::Pnm => false,
        _ => true,
    };
    sure.then_some(format)
}

/// What we learn about a picture before uploading it.
pub struct ImagePlan {
    pub width: u32,
    pub height: u32,
    pub blurhash: Option<String>,
    pub animated: bool,
    pub thumbnail: Option<Thumbnail>,
}

/// Decodes a picture with its EXIF rotation applied, as viewers show it,
/// within [`crate::image_limits`].
fn decode_oriented(bytes: &[u8]) -> Option<(PictureFormat, image::DynamicImage)> {
    crate::image_limits::decode(bytes)
}

fn blurhash_of(picture: &image::DynamicImage) -> Option<String> {
    let small = picture.thumbnail(32, 32).to_rgba8();
    blurhash::encode(4, 3, small.width(), small.height(), small.as_raw()).ok()
}

/// The blurhash of a picture that is about to be sent, which stands in for it
/// while it is marked as a spoiler. `None` if it cannot be decoded. Slow for
/// big pictures: call it off the UI thread.
pub fn image_blurhash(bytes: &[u8]) -> Option<String> {
    blurhash_of(&decode_oriented(bytes)?.1)
}

/// Decodes `bytes` to find the size (with the EXIF rotation applied, as
/// viewers show it), a blurhash, and a JPEG/PNG thumbnail if the picture is
/// bigger than [`THUMBNAIL_MAX`]. `None` if the format is not decodable, in
/// which case the file is sent without these.
pub fn plan_image(bytes: &[u8]) -> Option<ImagePlan> {
    // A HEIC goes up as the file it is, without a size, blurhash or thumbnail.
    if crate::heif::is_heic(bytes) {
        return None;
    }
    let (format, picture) = decode_oriented(bytes)?;
    let (width, height) = (picture.width(), picture.height());
    let animated = match format {
        PictureFormat::Image(image::ImageFormat::Gif) => is_animated_gif(bytes),
        PictureFormat::Image(image::ImageFormat::WebP) => is_animated_webp(bytes),
        _ => false,
    };

    let blurhash = blurhash_of(&picture);

    // An animation loses its motion when rescaled, so it goes up as it is.
    let thumbnail = (!animated && (width > THUMBNAIL_MAX.0 || height > THUMBNAIL_MAX.1))
        .then(|| encode_thumbnail(&picture, bytes.len()))
        .flatten();
    Some(ImagePlan {
        width,
        height,
        blurhash,
        animated,
        thumbnail,
    })
}

fn is_animated_gif(bytes: &[u8]) -> bool {
    crate::image_limits::frame_count(image::ImageFormat::Gif, bytes) > 1
}

fn is_animated_webp(bytes: &[u8]) -> bool {
    image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
        .map(|d| d.has_animation())
        .unwrap_or(false)
}

/// Skipped if it would not be smaller than the original.
fn encode_thumbnail(picture: &image::DynamicImage, original_len: usize) -> Option<Thumbnail> {
    thumbnail_of(
        &picture.thumbnail(THUMBNAIL_MAX.0, THUMBNAIL_MAX.1),
        original_len,
    )
}

/// The JPEG quality for a thumbnail. `None` if one can see through it somewhere: it stays PNG,
/// which is much bigger. The format of the pixels does not tell, since most screenshots have an
/// alpha channel and nothing in it.
fn jpeg_quality(scaled: &image::DynamicImage) -> Option<u8> {
    if !scaled.color().has_alpha() {
        return Some(PHOTO_QUALITY);
    }
    let opaque = scaled
        .to_rgba8()
        .pixels()
        .all(|pixel| pixel.0[3] == u8::MAX);
    opaque.then_some(SCREENSHOT_QUALITY)
}

/// A picture that is small enough already, as a thumbnail to upload.
fn thumbnail_of(scaled: &image::DynamicImage, original_len: usize) -> Option<Thumbnail> {
    let mut data = Vec::new();
    let content_type = if let Some(quality) = jpeg_quality(scaled) {
        let rgb = scaled.to_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, quality)
            .encode_image(&rgb)
            .ok()?;
        mime::IMAGE_JPEG
    } else {
        scaled
            .write_to(&mut Cursor::new(&mut data), image::ImageFormat::Png)
            .ok()?;
        mime::IMAGE_PNG
    };
    if data.len() >= original_len {
        return None;
    }
    Some(Thumbnail {
        size: UInt::new(data.len() as u64)?,
        width: UInt::new(u64::from(scaled.width()))?,
        height: UInt::new(u64::from(scaled.height()))?,
        data,
        content_type,
    })
}

/// A file to send, either on disk or already in memory (pasted pictures).
#[derive(Clone, Debug)]
pub enum AttachmentSource {
    Path(PathBuf),
    Bytes { filename: String, bytes: Vec<u8> },
}

impl AttachmentSource {
    /// A file from a dialog. On the disk it is read when it is sent; in the
    /// browser there is nothing to read it from later.
    pub fn chosen(path: &Path, name: &str) -> std::io::Result<Self> {
        #[cfg(target_family = "wasm")]
        {
            let bytes = crate::chosen_files::take(path)?;
            Ok(Self::Bytes {
                filename: name.to_owned(),
                bytes,
            })
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let _ = name;
            Ok(Self::Path(path.to_owned()))
        }
    }

    /// The contents, `None` if they cannot be read.
    pub fn read(self) -> Option<Vec<u8>> {
        match self {
            Self::Path(path) => std::fs::read(path).ok(),
            Self::Bytes { bytes, .. } => Some(bytes),
        }
    }
}

#[derive(Debug)]
pub struct AttachmentRequest {
    pub source: AttachmentSource,
    /// What [`Core::look_early`] gave for the file.
    pub early: Option<EarlyLook>,
    /// Markdown shown under the file.
    pub caption: Option<String>,
    /// The caption is sent as typed, without Markdown, see
    /// [`Outgoing::plain`](crate::Outgoing::plain).
    pub plain: bool,
    /// Event id of the message this file answers.
    pub in_reply_to: Option<String>,
    /// People and rooms named in the caption.
    pub mentions: Vec<crate::Mention>,
    /// Marked as a spoiler (pictures and videos).
    pub spoiler: bool,
}

/// What a file of `bytes` takes of [`PREPARED_MIB`].
fn prepared_weight(bytes: u64) -> u32 {
    u32::try_from(bytes / (1024 * 1024) + 1)
        .unwrap_or(u32::MAX)
        .min(PREPARED_MIB)
}

/// Sends `items`, each with its weight, one after another in their order, while the next ones are
/// prepared already: at most [`PREPARED_AT_ONCE`], and no more than weigh [`PREPARED_MIB`]
/// together. One that fails is reported with its index and does not stop the others.
async fn prepare_ahead<T, P, Preparing, Sending>(
    items: Vec<(u32, T)>,
    prepare: impl Fn(T) -> Preparing,
    send: impl Fn(P) -> Sending,
    failed: impl Fn(usize, anyhow::Error),
) where
    Preparing: Future<Output = Result<P>>,
    Sending: Future<Output = Result<()>>,
{
    let memory = Arc::new(tokio::sync::Semaphore::new(PREPARED_MIB as usize));
    // Taken in the order of the items, so the one that is sent next never waits for a later one.
    let admitted = futures_util::stream::iter(items.into_iter().enumerate()).then(
        |(index, (weight, item))| {
            let memory = memory.clone();
            async move { (index, item, memory.acquire_many_owned(weight).await.ok()) }
        },
    );
    let mut prepared = std::pin::pin!(
        admitted
            .map(|(index, item, held)| {
                let preparing = prepare(item);
                async move { (index, preparing.await, held) }
            })
            .buffered(PREPARED_AT_ONCE)
    );
    while let Some((index, prepared, _held)) = prepared.next().await {
        let sent = match prepared {
            Ok(prepared) => send(prepared).await,
            Err(err) => Err(err),
        };
        if let Err(err) = sent {
            failed(index, err);
        }
    }
}

/// What a message says about its file besides the name and the type. For a picture or a video it
/// takes a look at the pixels, which is what takes long about sending one.
#[derive(Debug)]
struct Details {
    info: AttachmentInfo,
    thumbnail: Option<Thumbnail>,
}

/// Tells whether a file is still the one that was looked at. Bytes in memory have no time and
/// never change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Version {
    len: u64,
    modified: Option<SystemTime>,
}

impl Version {
    fn on_disk(metadata: &std::fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }

    fn in_memory(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            modified: None,
        }
    }
}

/// The details of a file as it was at some time.
#[derive(Debug)]
struct Looked {
    version: Version,
    details: Details,
}

/// A look at a file that waits to be sent, see [`Core::look_early`].
#[derive(Debug)]
pub struct EarlyLook(Ahead<Looked>);

/// Looks at a picture or a video before it is sent. `None` for any other file, which has nothing
/// to look at, and for one that cannot be read or told from a later version of itself.
fn look(source: AttachmentSource) -> Option<Looked> {
    let (version, details) = match source {
        AttachmentSource::Bytes { filename, bytes } => {
            let version = Version::in_memory(&bytes);
            let kind = kind_for_mime(&guess_mime(&filename, &bytes));
            if !matches!(kind, MediaKind::Image | MediaKind::Video) {
                return None;
            }
            (version, details_of(kind, bytes).1)
        }
        AttachmentSource::Path(path) => {
            // Before anything is read: what changes from here on is a later version.
            let version = Version::on_disk(&std::fs::metadata(&path).ok()?);
            version.modified?;
            let mut head = Vec::new();
            std::fs::File::open(&path)
                .ok()?
                .take(HEAD)
                .read_to_end(&mut head)
                .ok()?;
            let mime = guess_mime(path.file_name()?.to_str()?, &head);
            let details = match kind_for_mime(&mime) {
                MediaKind::Image => image_details(&std::fs::read(&path).ok()?),
                MediaKind::Video => video_details(
                    crate::video_still::plan_waiting(AttachmentSource::Path(path)),
                    version.len,
                ),
                _ => return None,
            };
            (version, details)
        }
    };
    Some(Looked { version, details })
}

/// Everything needed for the upload, computed off the async runtime.
struct Prepared {
    filename: String,
    mime: mime::Mime,
    bytes: Vec<u8>,
    details: Details,
}

/// What [`Core::send_prepared`] needs of a request besides the file.
struct Outgoing {
    caption: Option<String>,
    plain: bool,
    in_reply_to: Option<String>,
    mentions: Vec<crate::Mention>,
    spoiler: bool,
}

/// [`prepare`] off the async runtime.
async fn prepare_request(
    request: AttachmentRequest,
    max_size: Option<u64>,
) -> Result<(Outgoing, Prepared)> {
    let AttachmentRequest {
        source,
        early,
        caption,
        plain,
        in_reply_to,
        mentions,
        spoiler,
    } = request;
    let looked = match early {
        Some(EarlyLook(looked)) => looked.result().await,
        None => None,
    };
    let prepared = crate::tasks::task::spawn_blocking(move || prepare(source, max_size, looked))
        .await
        .map_err(crate::tasks::error)
        .context("preparing the file was interrupted")??;
    let outgoing = Outgoing {
        caption,
        plain,
        in_reply_to,
        mentions,
        spoiler,
    };
    Ok((outgoing, prepared))
}

/// `looked` is what is known of the file already. It counts if the file is still the same.
fn prepare(
    source: AttachmentSource,
    max_size: Option<u64>,
    looked: Option<Looked>,
) -> Result<Prepared> {
    let (filename, bytes, version) = match source {
        AttachmentSource::Bytes { filename, bytes } => {
            let version = Version::in_memory(&bytes);
            (filename, bytes, version)
        }
        AttachmentSource::Path(path) => {
            let filename = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("the file has no usable name")?
                .to_owned();
            let unreadable = || format!("could not read {}", path.display());
            // Checked before reading, so a huge file is never loaded into memory.
            let version = Version::on_disk(&std::fs::metadata(&path).with_context(unreadable)?);
            check_upload_size(version.len, max_size)?;
            let bytes = std::fs::read(&path).with_context(unreadable)?;
            (filename, bytes, version)
        }
    };
    if bytes.is_empty() {
        bail!(diddy_i18n::t!("The file is empty."));
    }
    check_upload_size(bytes.len() as u64, max_size)?;
    let mime_text = guess_mime(&filename, &bytes);
    let mime: mime::Mime = mime_text.parse().unwrap_or(mime::APPLICATION_OCTET_STREAM);
    let kind = kind_for_mime(&mime_text);
    // Header first, so the video starts while it downloads (#640).
    let bytes = match kind {
        MediaKind::Video => crate::faststart::faststart(&bytes).unwrap_or(bytes),
        _ => bytes,
    };
    let (bytes, details) = match looked.filter(|looked| looked.version == version) {
        Some(looked) => (bytes, looked.details),
        None => details_of(kind, bytes),
    };
    Ok(Prepared {
        filename,
        mime,
        bytes,
        details,
    })
}

/// The details of a file, which is handed back.
fn details_of(kind: MediaKind, bytes: Vec<u8>) -> (Vec<u8>, Details) {
    let len = bytes.len() as u64;
    let size = UInt::new(len);
    let info = match kind {
        MediaKind::Image => {
            let details = image_details(&bytes);
            return (bytes, details);
        }
        MediaKind::Video => {
            let bytes = Arc::new(bytes);
            let details = video_details(crate::video_still::plan(bytes.clone()), len);
            return (Arc::unwrap_or_clone(bytes), details);
        }
        MediaKind::Audio => AttachmentInfo::Audio(BaseAudioInfo {
            size,
            ..Default::default()
        }),
        MediaKind::File | MediaKind::Sticker => AttachmentInfo::File(BaseFileInfo { size }),
    };
    let details = Details {
        info,
        thumbnail: None,
    };
    (bytes, details)
}

fn image_details(bytes: &[u8]) -> Details {
    let size = UInt::new(bytes.len() as u64);
    match plan_image(bytes) {
        Some(plan) => Details {
            info: AttachmentInfo::Image(BaseImageInfo {
                width: UInt::new(u64::from(plan.width)),
                height: UInt::new(u64::from(plan.height)),
                size,
                blurhash: plan.blurhash,
                is_animated: Some(plan.animated),
            }),
            thumbnail: plan.thumbnail,
        },
        None => Details {
            info: AttachmentInfo::Image(BaseImageInfo {
                size,
                ..Default::default()
            }),
            thumbnail: None,
        },
    }
}

/// `len` is the size of the file, whose `plan` is `None` if it cannot be read.
fn video_details(plan: Option<crate::video_still::VideoPlan>, len: u64) -> Details {
    let size = UInt::new(len);
    match plan {
        Some(video) => {
            let picture = video.picture.map(image::DynamicImage::ImageRgb8);
            let original_len = usize::try_from(len).unwrap_or(usize::MAX);
            Details {
                info: AttachmentInfo::Video(BaseVideoInfo {
                    duration: Some(video.duration).filter(|length| !length.is_zero()),
                    width: UInt::new(u64::from(video.width)),
                    height: UInt::new(u64::from(video.height)),
                    size,
                    blurhash: picture.as_ref().and_then(blurhash_of),
                }),
                thumbnail: picture.and_then(|picture| thumbnail_of(&picture, original_len)),
            }
        }
        None => Details {
            info: AttachmentInfo::Video(BaseVideoInfo {
                size,
                ..Default::default()
            }),
            thumbnail: None,
        },
    }
}

/// The SDK format of a request, and the part of the cache key that names it.
fn media_format(format: FetchFormat, encrypted: bool) -> (String, MediaFormat) {
    match (format, encrypted) {
        (FetchFormat::Thumbnail { width, height }, false) => (
            format!("scale:{width}x{height}"),
            MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(
                Method::Scale,
                UInt::from(width),
                UInt::from(height),
            )),
        ),
        _ => ("file".to_owned(), MediaFormat::File),
    }
}

impl Core {
    /// Downloads (and decrypts) a media file. Cached in memory; the SDK also
    /// keeps its own store.
    pub fn fetch_media_source(
        &self,
        source: MediaSourceRef,
        format: FetchFormat,
    ) -> CoreFuture<std::sync::Arc<Vec<u8>>> {
        let core = self.clone();
        self.run(async move {
            if let MediaSourceRef::XVideo(url) = source {
                return crate::link_preview::fetch_post_video(&url)
                    .await
                    .map(std::sync::Arc::new);
            }
            let sdk_source = source.to_sdk()?;
            let (format_key, format) = media_format(format, source.is_encrypted());
            // Include full encrypted key material so two encrypted sources
            // pointing at the same MXC URI never collide in RAM or in-flight
            // deduplication.
            let key = match &source {
                MediaSourceRef::Encrypted { json, .. } => format!("{format_key}:enc:{json}"),
                _ => format!("{}:{format_key}:plain", source.uri()),
            };
            core.fetch_cached_source(key, sdk_source, format).await
        })
    }

    /// Downloads what an inline preview shows. A server cannot scale a HEIC
    /// photo, and the sender may have called it something else, so where the
    /// preview allows it a failed thumbnail is made up for with the file, if
    /// that turns out to be a HEIC.
    pub fn fetch_preview(&self, preview: MediaPreview) -> CoreFuture<std::sync::Arc<Vec<u8>>> {
        let core = self.clone();
        self.run(async move {
            let fetched = core
                .fetch_media_source(preview.source.clone(), preview.format)
                .await;
            match fetched {
                Err(error) if preview.heic_fallback => {
                    let file = core
                        .fetch_media_source(preview.source, FetchFormat::File)
                        .await?;
                    if crate::heif::is_heic(&file) {
                        Ok(file)
                    } else {
                        Err(error)
                    }
                }
                fetched => fetched,
            }
        })
    }

    /// The largest upload the homeserver accepts, if it says.
    pub fn max_upload_size(&self) -> CoreFuture<Option<u64>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(client
                .load_or_fetch_max_upload_size()
                .await
                .ok()
                .map(u64::from))
        })
    }

    /// Looks at a picture or a video while it waits to be sent, for [`AttachmentRequest::early`]:
    /// its message then shows up as soon as it is sent. At most two files are looked at at the
    /// same time. One that is dropped before its turn is left alone.
    ///
    /// Not in the browser. Its one thread would do this while the user types the caption.
    pub fn look_early(&self, source: &AttachmentSource) -> Option<EarlyLook> {
        if cfg!(target_family = "wasm") {
            return None;
        }
        let (turn, looked) = ahead();
        let source = source.clone();
        self.spawn(async move {
            let looking = || async move {
                let looked = crate::tasks::task::spawn_blocking(move || look(source)).await;
                looked.ok().flatten()
            };
            in_turn(&LOOKING, turn, looking).await;
        });
        Some(EarlyLook(looked))
    }

    /// Uploads files as messages of the room (encrypted in encrypted rooms), in
    /// the order given. The messages show up as local echoes with upload
    /// progress right away. Yields the files that failed before that, by their
    /// index, and closes when all are on their way.
    pub fn send_attachments(
        &self,
        room_id: String,
        thread_root: Option<String>,
        requests: Vec<AttachmentRequest>,
    ) -> async_channel::Receiver<(usize, anyhow::Error)> {
        let (failures, failed) = async_channel::unbounded();
        let core = self.clone();
        self.spawn(async move {
            // Held until the last file is on its way: the thread may be closed
            // meanwhile.
            let timeline = match core.scoped_timeline(&room_id, thread_root.as_deref()).await {
                Ok(timeline) => timeline,
                Err(err) => {
                    for index in 0..requests.len() {
                        let _ = failures.try_send((index, anyhow::anyhow!("{err:#}")));
                    }
                    return;
                }
            };
            let max = core.max_upload_size().await.ok().flatten();
            let mut items = Vec::with_capacity(requests.len());
            for request in requests {
                let bytes = match &request.source {
                    AttachmentSource::Bytes { bytes, .. } => bytes.len() as u64,
                    // Unreadable: preparing it says so.
                    AttachmentSource::Path(path) => crate::tasks::fs::metadata(path)
                        .await
                        .map_or(0, |metadata| metadata.len()),
                };
                items.push((prepared_weight(bytes), request));
            }
            prepare_ahead(
                items,
                |request| prepare_request(request, max),
                |prepared| core.send_prepared(timeline.clone(), thread_root.clone(), prepared),
                |index, err| {
                    // An error means nobody shows it any more.
                    let _ = failures.try_send((index, err));
                },
            )
            .await;
        });
        failed
    }

    /// Hands a file to the send queue of the room, which uploads it. A timeline of
    /// a thread puts it into the thread.
    fn send_prepared(
        &self,
        timeline: Arc<Timeline>,
        thread_root: Option<String>,
        (mut request, prepared): (Outgoing, Prepared),
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.link_rooms(&mut request.mentions).await;
            let in_reply_to = request.in_reply_to.map(EventId::parse).transpose()?;
            let reply =
                file_reply(&timeline, thread_root.as_deref(), in_reply_to.as_deref()).await?;
            let room = timeline.room();
            let (caption, mentions) = match request
                .caption
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .map(|c| caption_content(c, &request.mentions, request.plain))
            {
                Some((caption, mentions)) => (Some(caption), mentions),
                None => (None, None),
            };
            let extra_content =
                spoiler_extra_content(kind_for_mime(prepared.mime.as_ref()), request.spoiler);
            let txn_id = TransactionId::new();
            if request.spoiler && extra_content.is_some() {
                record_spoiler_echo(txn_id.to_string());
            }
            let config = AttachmentConfig {
                txn_id: Some(txn_id),
                info: Some(prepared.details.info),
                thumbnail: prepared.details.thumbnail,
                caption,
                mentions,
                reply,
                extra_content,
            };
            room.send_queue()
                .send_attachment(prepared.filename, prepared.mime, prepared.bytes, config)
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }
}

/// Where the user's downloads go by default.
pub fn default_download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|dirs| dirs.download_dir().map(PathBuf::from))
        .or_else(|| directories::UserDirs::new().map(|d| d.home_dir().to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::events::room::message::{
        FileMessageEventContent, ImageMessageEventContent, VideoMessageEventContent,
    };
    use matrix_sdk::ruma::owned_mxc_uri;

    fn plain(uri: &str) -> MediaSourceRef {
        MediaSourceRef::Plain(uri.to_owned())
    }

    /// Lets every task that can go on do so.
    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn files_are_prepared_together_and_sent_in_their_order() {
        use std::cell::RefCell;

        let gates: Vec<_> = (0..5).map(|_| tokio::sync::Notify::new()).collect();
        let started = RefCell::new(Vec::new());
        let sent = RefCell::new(Vec::new());
        let failures = RefCell::new(Vec::new());
        let batch = prepare_ahead(
            (0..5).map(|item| (1, item)).collect(),
            |item: usize| {
                started.borrow_mut().push(item);
                let gate = &gates[item];
                async move {
                    gate.notified().await;
                    anyhow::ensure!(item != 1, "unreadable");
                    Ok(item)
                }
            },
            |item| {
                sent.borrow_mut().push(item);
                async move {
                    anyhow::ensure!(item != 3, "no room");
                    Ok(())
                }
            },
            |index, err| failures.borrow_mut().push((index, err.to_string())),
        );
        let release = async {
            settle().await;
            assert_eq!(*started.borrow(), [0, 1, 2], "three at once");
            for gate in gates[1..].iter().rev() {
                gate.notify_one();
            }
            settle().await;
            assert!(sent.borrow().is_empty(), "the first one is still missing");
            assert_eq!(started.borrow().len(), PREPARED_AT_ONCE);
            gates[0].notify_one();
        };
        futures_util::future::join(batch, release).await;
        assert_eq!(*sent.borrow(), [0, 2, 3, 4]);
        assert_eq!(
            *failures.borrow(),
            [(1, "unreadable".to_owned()), (3, "no room".to_owned())]
        );
    }

    #[tokio::test]
    async fn big_files_are_prepared_one_at_a_time() {
        use std::cell::Cell;

        let mib = 1024 * 1024;
        let sizes = [1, 500 * mib, 40 * mib, 30 * mib, 2 * mib, 0];
        let (held, most) = (Cell::new(0), Cell::new(0));
        let done = Cell::new(0);
        prepare_ahead(
            sizes
                .into_iter()
                .map(|bytes| (prepared_weight(bytes), prepared_weight(bytes)))
                .collect(),
            |weight| {
                held.set(held.get() + weight);
                most.set(most.get().max(held.get()));
                async move {
                    tokio::task::yield_now().await;
                    Ok(weight)
                }
            },
            |weight| {
                let (held, done) = (&held, &done);
                async move {
                    tokio::task::yield_now().await;
                    held.set(held.get() - weight);
                    done.set(done.get() + 1);
                    Ok(())
                }
            },
            |_, err| panic!("{err}"),
        )
        .await;
        assert_eq!(done.get(), sizes.len());
        assert!(most.get() <= PREPARED_MIB, "{} MiB at once", most.get());
    }

    #[test]
    fn a_video_is_sent_with_its_size_its_length_and_a_picture() {
        let clip = include_bytes!("../../diddy-video/src/fixtures/clip.mp4");
        let source = |bytes: &[u8]| AttachmentSource::Bytes {
            filename: "clip.mp4".into(),
            bytes: bytes.to_vec(),
        };
        let prepared = prepare(source(clip), None, None).unwrap();
        let AttachmentInfo::Video(info) = &prepared.details.info else {
            panic!("no video");
        };
        assert_eq!((info.width, info.height), (UInt::new(64), UInt::new(48)));
        assert!(info.duration.is_some() && info.blurhash.is_some());
        let picture = prepared.details.thumbnail.expect("a picture");
        assert_eq!(picture.content_type, mime::IMAGE_JPEG);
        assert_eq!(
            (picture.width, picture.height),
            (64_u32.into(), 48_u32.into())
        );

        // One nobody can read goes as it is.
        let prepared = prepare(source(b"\0\0\0\x18ftypmp42 and nothing else"), None, None).unwrap();
        let AttachmentInfo::Video(info) = &prepared.details.info else {
            panic!("no video");
        };
        assert!(
            info.width.is_none() && info.size.is_some() && prepared.details.thumbnail.is_none()
        );
    }

    #[test]
    fn caption_needs_a_filename_that_differs() {
        assert_eq!(caption_of("cat.png", Some("cat.png"), None), None);
        assert_eq!(caption_of("cat.png", None, None), None);
        assert_eq!(caption_of("   ", Some("cat.png"), None), None);
        assert_eq!(
            caption_of("My cat", Some("cat.png"), None),
            Some(Caption {
                body: "My cat".into(),
                formatted_html: None
            })
        );
    }

    #[test]
    fn caption_keeps_only_html() {
        let html = FormattedBody::html("<b>My</b> cat");
        let caption = caption_of("My cat", Some("cat.png"), Some(&html));
        assert_eq!(
            caption.and_then(|c| c.formatted_html).as_deref(),
            Some("<b>My</b> cat")
        );
    }

    fn caption_html(html: &str) -> String {
        let html = FormattedBody::html(html);
        caption_of("caption", Some("cat.png"), Some(&html))
            .and_then(|caption| caption.formatted_html)
            .unwrap_or_default()
    }

    #[test]
    fn caption_is_sanitized_like_a_text_message() {
        let kept = concat!(
            "<a href=\"https://matrix.to/#/@ava:example.org\">Ava</a> ",
            "<img data-mx-emoticon=\"\" src=\"mxc://a/b\" alt=\":p:\" height=\"32\"> ",
            "<span data-mx-spoiler=\"why\">secret</span>",
            "<pre><code class=\"language-rust\">let a;\n</code></pre>",
        );
        // Attributes come out sorted by ruma, so compare as a parser sees them.
        let normal = |html: &str| matrix_sdk::ruma::html::Html::parse(html).to_string();
        assert_eq!(caption_html(kept), normal(kept));

        let dropped = caption_html(concat!(
            "<mx-reply>quoted</mx-reply><script>alert(1)</script>",
            "<b onclick=\"x\">bold</b>",
        ));
        assert_eq!(dropped, "alert(1)<b>bold</b>");
    }

    #[test]
    fn a_caption_that_multiplies_its_tags_stays_small() {
        let tags: String = (0..3_000).map(|i| format!("<b a={i}>")).collect();
        // 39 KiB, which without the bound makes 18 million elements.
        let html = format!("<p>{tags}{}", "<p>x".repeat(6_000));
        assert!(caption_html(&html).len() < 32 << 10);
    }

    #[test]
    fn quoted_media_shows_its_caption_or_what_it_is() {
        let mut content =
            ImageMessageEventContent::plain("pasted-image.png".into(), owned_mxc_uri!("mxc://a/b"));
        let summary = |msgtype: MessageType| {
            let Some(EventContent::Media(media)) = map_media_message(&msgtype) else {
                panic!("expected media");
            };
            media_summary(&media)
        };
        assert_eq!(summary(MessageType::Image(content.clone())), "Photo");
        content.filename = Some("cat.png".into());
        content.body = "My cat".into();
        assert_eq!(summary(MessageType::Image(content)), "My cat");
        let file = FileMessageEventContent::plain("report.pdf".into(), owned_mxc_uri!("mxc://a/b"));
        assert_eq!(summary(MessageType::File(file)), "report.pdf");
        let file = FileMessageEventContent::plain(" ".into(), owned_mxc_uri!("mxc://a/b"));
        assert_eq!(summary(MessageType::File(file)), "File");
        let video =
            VideoMessageEventContent::plain("VID_1.mp4".into(), owned_mxc_uri!("mxc://a/b"));
        assert_eq!(summary(MessageType::Video(video)), "Video");
    }

    #[test]
    fn mime_types_map_to_kinds() {
        assert_eq!(kind_for_mime("image/png"), MediaKind::Image);
        assert_eq!(kind_for_mime("IMAGE/JPEG; charset=x"), MediaKind::Image);
        assert_eq!(kind_for_mime("video/mp4"), MediaKind::Video);
        assert_eq!(kind_for_mime("audio/ogg"), MediaKind::Audio);
        assert_eq!(kind_for_mime("application/pdf"), MediaKind::File);
        assert_eq!(kind_for_mime("text/plain"), MediaKind::File);
        assert_eq!(kind_for_mime(""), MediaKind::File);
    }

    #[test]
    fn sizes_use_decimal_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1_000), "1.0 KB");
        assert_eq!(format_size(1_450), "1.4 KB");
        assert_eq!(format_size(820_000), "820 KB");
        assert_eq!(format_size(1_400_000), "1.4 MB");
        assert_eq!(format_size(999_999), "1.0 MB");
        assert_eq!(format_size(52_428_800), "52 MB");
        assert_eq!(format_size(3_200_000_000), "3.2 GB");
    }

    #[test]
    fn a_too_large_upload_says_so() {
        let video = ("trip.mp4", Some(60_000_000));
        // The SDK's own check, live and as read back after a restart.
        let sdk = "The provided media is too large to upload. Maximum upload length is \
                   52428800 bytes, tried to upload 60000000 bytes";
        assert_eq!(
            send_failure_text(sdk, Some(video)),
            "trip.mp4 is 60 MB, your homeserver accepts at most 52 MB."
        );
        let wedged = format!("Other unrecoverable error: {sdk}");
        assert_eq!(
            send_failure_text(&wedged, Some(video)),
            "trip.mp4 is 60 MB, your homeserver accepts at most 52 MB."
        );
        // The homeserver refused it.
        let server = "the server returned an error: [413 / M_TOO_LARGE] Cannot upload files larger than 50MB";
        assert_eq!(
            send_failure_text(server, Some(video)),
            "trip.mp4 (60 MB) is larger than your homeserver accepts."
        );
        // A proxy in front of it refused it, size unknown.
        let proxy = "the server returned an error: [413] <non-json bytes>";
        assert_eq!(
            send_failure_text(proxy, Some(("a.bin", None))),
            "a.bin is larger than your homeserver accepts."
        );
        assert_eq!(
            send_failure_text(server, None),
            "The message is larger than your homeserver accepts."
        );
    }

    #[test]
    fn other_send_failures_keep_their_text() {
        let video = ("trip.mp4", Some(60_000_000));
        assert_eq!(
            send_failure_text("Own verification is required", Some(video)),
            "Own verification is required"
        );
    }

    #[test]
    fn a_message_sent_to_a_server_that_is_down_says_so() {
        assert_eq!(
            send_failure_text("the server returned an error: [502] <non-json bytes>", None),
            "The server is not available right now. Try again in a moment."
        );
    }

    #[test]
    fn size_limit_is_enforced_only_when_known() {
        assert!(check_upload_size(10, Some(10)).is_ok());
        assert!(check_upload_size(11, None).is_ok());
        let err = check_upload_size(60_000_000, Some(50_000_000)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "The file size exceeds the limit. Maximum allowed size is 50 MB, \
             but the uploaded file is 60 MB."
        );
    }

    #[test]
    fn spoilers_are_read_from_the_content() {
        let marked = serde_json::json!({ "msgtype": "m.image", SPOILER_KEY: true });
        assert_eq!(spoiler_of(&marked), Some(Spoiler { reason: None }));
        let with_reason = serde_json::json!({
            SPOILER_KEY: true,
            SPOILER_REASON_KEY: " Ending of the film ",
        });
        assert_eq!(
            spoiler_of(&with_reason),
            Some(Spoiler {
                reason: Some("Ending of the film".into())
            })
        );
        let blank_reason = serde_json::json!({ SPOILER_KEY: true, SPOILER_REASON_KEY: "  " });
        assert_eq!(spoiler_of(&blank_reason), Some(Spoiler { reason: None }));
        // Only a real `true` hides the picture.
        for content in [
            serde_json::json!({ SPOILER_KEY: false }),
            serde_json::json!({ SPOILER_KEY: "true" }),
            serde_json::json!({ "msgtype": "m.image" }),
        ] {
            assert_eq!(spoiler_of(&content), None, "{content}");
        }
    }

    #[test]
    fn pictures_and_videos_say_whether_they_are_spoilers() {
        let extra = spoiler_extra_content(MediaKind::Image, true).expect("images carry the key");
        assert_eq!(extra.get(SPOILER_KEY), Some(&serde_json::Value::Bool(true)));
        let extra = spoiler_extra_content(MediaKind::Video, false).expect("videos carry the key");
        assert_eq!(
            extra.get(SPOILER_KEY),
            Some(&serde_json::Value::Bool(false))
        );
        assert_eq!(spoiler_extra_content(MediaKind::File, true), None);
        assert_eq!(spoiler_extra_content(MediaKind::Audio, true), None);
    }

    #[test]
    fn preview_uses_the_original_when_small_or_animated() {
        let src = plain("mxc://a/b");
        let thumb = plain("mxc://a/t");
        let whole = |s: &MediaSourceRef| MediaPreview {
            source: s.clone(),
            format: FetchFormat::File,
            heic_fallback: false,
        };
        assert_eq!(
            choose_preview(&src, Some(&thumb), Some(10_000), false, false),
            whole(&src)
        );
        assert_eq!(
            choose_preview(&src, Some(&thumb), Some(5_000_000), true, false),
            whole(&src)
        );
        // Too big to animate: use the thumbnail.
        assert_eq!(
            choose_preview(&src, Some(&thumb), Some(50_000_000), true, false),
            whole(&thumb)
        );
    }

    #[test]
    fn big_pictures_prefer_sender_thumbnail_then_server_scaling() {
        let src = plain("mxc://a/b");
        let thumb = plain("mxc://a/t");
        assert_eq!(
            choose_preview(&src, Some(&thumb), Some(4_000_000), false, false).source,
            thumb
        );
        assert!(matches!(
            choose_preview(&src, None, Some(4_000_000), false, false).format,
            FetchFormat::Thumbnail { .. }
        ));
        // Unknown size: scale, do not download a possible 40 MB original.
        assert!(matches!(
            choose_preview(&src, None, None, false, false).format,
            FetchFormat::Thumbnail { .. }
        ));
    }

    #[test]
    fn encrypted_pictures_are_never_scaled_by_the_server() {
        let src = MediaSourceRef::Encrypted {
            url: "mxc://a/b".into(),
            json: "{}".into(),
        };
        assert_eq!(
            choose_preview(&src, None, Some(4_000_000), false, false).format,
            FetchFormat::File
        );
    }

    #[test]
    fn image_message_maps_dimensions_and_caption() {
        let mut content = ImageMessageEventContent::plain(
            "Look at this".into(),
            owned_mxc_uri!("mxc://example.org/abc"),
        );
        content.filename = Some("cat.png".into());
        let mut info = ImageInfo::new();
        info.width = UInt::new(640);
        info.height = UInt::new(480);
        info.size = UInt::new(1_000_000);
        info.mimetype = Some("image/png".into());
        content.info = Some(Box::new(info));
        let Some(EventContent::Media(media)) = map_media_message(&MessageType::Image(content))
        else {
            panic!("expected media");
        };
        assert_eq!(media.kind, MediaKind::Image);
        assert_eq!(media.filename, "cat.png");
        assert_eq!(
            media.caption.map(|c| c.body).as_deref(),
            Some("Look at this")
        );
        assert_eq!((media.width, media.height), (Some(640), Some(480)));
        assert_eq!(media.size, Some(1_000_000));
        assert!(media.preview.is_some());
    }

    #[test]
    fn legacy_image_body_is_the_filename() {
        let content =
            ImageMessageEventContent::plain("cat.png".into(), owned_mxc_uri!("mxc://a/b"));
        let Some(EventContent::Media(media)) = map_media_message(&MessageType::Image(content))
        else {
            panic!("expected media");
        };
        assert_eq!(media.filename, "cat.png");
        assert_eq!(media.caption, None);
    }

    fn mapped(msgtype: &MessageType) -> MediaContent {
        let Some(EventContent::Media(media)) = map_media_message(msgtype) else {
            panic!("expected media");
        };
        *media
    }

    #[test]
    fn a_shown_file_name_cannot_disguise_its_extension() {
        for name in ["invoice\u{202E}fdp.exe", "\u{2067}invoicefdp.e\u{200B}xe"] {
            let content = FileMessageEventContent::plain(name.into(), owned_mxc_uri!("mxc://a/b"));
            let media = mapped(&MessageType::File(content.clone()));
            assert_eq!(media.filename, "invoicefdp.exe");
            assert_eq!(media_summary(&media), "invoicefdp.exe");
            // The same with a name of its own beside a caption.
            let mut content = content;
            content.filename = Some(name.into());
            content.body = "a caption".into();
            assert_eq!(
                mapped(&MessageType::File(content)).filename,
                "invoicefdp.exe"
            );
        }
    }

    fn heic_file(name: &str, mimetype: Option<&str>, size: u64) -> MessageType {
        let mut content = FileMessageEventContent::plain(name.into(), owned_mxc_uri!("mxc://a/b"));
        let mut info = matrix_sdk::ruma::events::room::message::FileInfo::new();
        info.mimetype = mimetype.map(str::to_owned);
        info.size = UInt::new(size);
        content.info = Some(Box::new(info));
        MessageType::File(content)
    }

    #[test]
    fn a_heic_sent_as_a_file_is_a_photo() {
        for (name, mimetype) in [
            ("IMG_0001.HEIC", None),
            ("IMG_0001.heif", Some("application/octet-stream")),
            ("photo", Some("image/heic")),
        ] {
            let media = mapped(&heic_file(name, mimetype, 3_000_000));
            assert_eq!(media.kind, MediaKind::Image, "{name} {mimetype:?}");
            // The server cannot scale it, so the file itself is shown.
            let preview = media.preview.as_ref().expect("preview");
            assert_eq!(preview.format, FetchFormat::File);
            assert_eq!(preview.source, media.source);
            assert_eq!(media_summary(&media), "Photo");
        }
        // Not downloaded unasked: too big to be a photo.
        let media = mapped(&heic_file("huge.heic", None, 500_000_000));
        assert_eq!(media.kind, MediaKind::File);
        assert!(media.preview.is_none());
    }

    #[test]
    fn a_heic_sent_as_an_image_is_never_scaled_by_the_server() {
        for (name, mimetype) in [
            ("a.jpg", Some("image/heif")),
            ("a.heic", Some("image/jpeg")),
            ("a.HEIF", None),
        ] {
            let mut content =
                ImageMessageEventContent::plain(name.into(), owned_mxc_uri!("mxc://a/b"));
            let mut info = ImageInfo::new();
            info.size = UInt::new(3_000_000);
            info.mimetype = mimetype.map(str::to_owned);
            content.info = Some(Box::new(info));
            let preview = mapped(&MessageType::Image(content))
                .preview
                .expect("preview");
            assert_eq!(preview.format, FetchFormat::File, "{name} {mimetype:?}");
        }
    }

    #[test]
    fn a_picture_the_server_cannot_scale_may_still_be_a_heic() {
        let src = plain("mxc://a/b");
        // Nothing says HEIC: the server scales, and the file is the way out.
        let preview = choose_preview(&src, None, Some(4_000_000), false, false);
        assert!(matches!(preview.format, FetchFormat::Thumbnail { .. }));
        assert!(preview.heic_fallback);
        // Not for a file that is too big or of unknown size.
        assert!(!choose_preview(&src, None, Some(40_000_000), false, false).heic_fallback);
        assert!(!choose_preview(&src, None, None, false, false).heic_fallback);
        // Named a HEIC: whole, unless it is too big for a photo.
        assert_eq!(
            choose_preview(&src, None, None, false, true).format,
            FetchFormat::File
        );
        assert!(matches!(
            choose_preview(&src, None, Some(500_000_000), false, true).format,
            FetchFormat::Thumbnail { .. }
        ));
        // The sender's thumbnail wins.
        let thumb = plain("mxc://a/t");
        let preview = choose_preview(&src, Some(&thumb), Some(4_000_000), false, true);
        assert_eq!(preview.source, thumb);
    }

    #[test]
    fn a_heic_goes_up_as_it_is() {
        let bytes = include_bytes!("fixtures/heif/rotated.heic");
        assert!(plan_image(bytes).is_none());
        assert_eq!(guess_mime("IMG_0001.HEIC", bytes), "image/heic");
    }

    #[test]
    fn files_have_no_preview() {
        let content = FileMessageEventContent::plain("a.pdf".into(), owned_mxc_uri!("mxc://a/b"));
        let Some(EventContent::Media(media)) = map_media_message(&MessageType::File(content))
        else {
            panic!("expected media");
        };
        assert_eq!(media.kind, MediaKind::File);
        assert!(media.preview.is_none());
    }

    #[test]
    fn text_is_not_media() {
        let text = MessageType::text_plain("hi");
        assert!(map_media_message(&text).is_none());
    }

    #[test]
    fn source_round_trips_through_text() {
        let source = MediaSource::Plain(owned_mxc_uri!("mxc://example.org/abc"));
        let reference = MediaSourceRef::from_sdk(&source);
        assert_eq!(reference.uri(), "mxc://example.org/abc");
        assert!(matches!(reference.to_sdk(), Ok(MediaSource::Plain(_))));
        assert!(plain("https://evil/x").to_sdk().is_err());
        // The SDK's stand-in URI for a file that is still uploading.
        assert!(plain("mxc://send-queue.localhost/abc123").to_sdk().is_ok());
        // Names Diddy keeps files of its own under.
        assert!(plain("mxc://web-picture.invalid/abc").to_sdk().is_err());
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        });
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode");
        out
    }

    #[test]
    fn planning_a_big_picture_makes_a_thumbnail_and_blurhash() {
        let bytes = png(1000, 500);
        let plan = plan_image(&bytes).expect("decodable");
        assert_eq!((plan.width, plan.height), (1000, 500));
        assert!(!plan.animated);
        assert!(plan.blurhash.is_some_and(|h| h.len() > 6));
        let thumbnail = plan.thumbnail.expect("thumbnail");
        assert!(u64::from(thumbnail.width) <= 800 && u64::from(thumbnail.height) <= 600);
        assert_eq!(u64::from(thumbnail.width), 800);
        assert_eq!(u64::from(thumbnail.height), 400);
    }

    #[test]
    fn only_a_thumbnail_one_can_see_through_is_a_png() {
        use image::DynamicImage::{ImageRgb8, ImageRgba8};

        let photo = image::RgbImage::from_pixel(80, 60, image::Rgb([20, 40, 60]));
        let screenshot = image::RgbaImage::from_pixel(80, 60, image::Rgba([20, 40, 60, 255]));
        let mut cut_out = screenshot.clone();
        cut_out.put_pixel(79, 59, image::Rgba([20, 40, 60, 254]));
        for (picture, quality, content_type) in [
            (ImageRgb8(photo), Some(PHOTO_QUALITY), mime::IMAGE_JPEG),
            (
                ImageRgba8(screenshot),
                Some(SCREENSHOT_QUALITY),
                mime::IMAGE_JPEG,
            ),
            (ImageRgba8(cut_out), None, mime::IMAGE_PNG),
        ] {
            assert_eq!(jpeg_quality(&picture), quality);
            let thumbnail = thumbnail_of(&picture, usize::MAX).expect("thumbnail");
            assert_eq!(thumbnail.content_type, content_type);
        }
    }

    #[test]
    fn small_pictures_need_no_thumbnail() {
        let plan = plan_image(&png(64, 48)).expect("decodable");
        assert_eq!((plan.width, plan.height), (64, 48));
        assert!(plan.thumbnail.is_none());
    }

    #[test]
    fn garbage_is_not_a_picture() {
        assert!(plan_image(b"not an image").is_none());
    }

    #[test]
    fn mime_comes_from_content_then_extension() {
        assert_eq!(guess_mime("whatever.bin", &png(2, 2)), "image/png");
        assert_eq!(guess_mime("notes.pdf", b"%PDF-1.7"), "application/pdf");
        assert_eq!(guess_mime("blob", b"zzz"), "application/octet-stream");
    }

    #[test]
    fn a_text_that_begins_like_a_picture_is_a_text() {
        assert_eq!(
            guess_mime("cars.txt", b"BMW, Audi, Fiat, Opel"),
            "text/plain"
        );
        assert_eq!(
            guess_mime("todo.txt", b"P1 fix the login\nP2"),
            "text/plain"
        );
        assert_eq!(guess_mime("BMW.txt", b"BM"), "text/plain");
        let mut bmp = b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
        bmp.resize(70, 0);
        assert_eq!(guess_mime("pasted", &bmp), "image/bmp");
        assert_eq!(
            guess_mime("scan.pbm", b"P1 1 1 0"),
            "image/x-portable-bitmap"
        );
    }

    #[test]
    fn preparing_an_in_memory_picture_fills_the_info() {
        let pasted = AttachmentSource::Bytes {
            filename: "pasted.png".into(),
            bytes: png(100, 50),
        };
        let prepared = prepare(pasted, None, None).expect("prepared");
        assert_eq!(prepared.mime, mime::IMAGE_PNG);
        let AttachmentInfo::Image(info) = prepared.details.info else {
            panic!("expected image info");
        };
        assert_eq!(info.width, UInt::new(100));
        assert_eq!(info.height, UInt::new(50));
        assert!(info.blurhash.is_some());
        let empty = AttachmentSource::Bytes {
            filename: "empty".into(),
            bytes: Vec::new(),
        };
        assert!(prepare(empty, None, None).is_err());
    }

    #[test]
    fn an_early_look_finds_what_sending_finds() {
        let clip = include_bytes!("../../diddy-video/src/fixtures/clip.mp4");
        let heic = include_bytes!("fixtures/heif/rotated.heic");
        let dir = tempfile::tempdir().expect("temp dir");
        for (filename, bytes) in [
            ("big.png", png(1000, 500)),
            ("small.png", png(100, 50)),
            // Told by its contents.
            ("picture", png(100, 50)),
            ("clip.mp4", clip.to_vec()),
            ("photo.heic", heic.to_vec()),
            ("broken.jpg", b"not a picture".to_vec()),
        ] {
            let path = dir.path().join(filename);
            std::fs::write(&path, &bytes).expect("write");
            let pasted = AttachmentSource::Bytes {
                filename: filename.to_owned(),
                bytes,
            };
            for source in [AttachmentSource::Path(path), pasted] {
                let looked = look(source.clone()).expect("something to look at");
                let prepared = prepare(source, None, None).expect("prepared");
                assert_eq!(
                    format!("{:?}", looked.details),
                    format!("{:?}", prepared.details),
                    "{filename}"
                );
            }
        }
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "notes").expect("write");
        assert!(look(AttachmentSource::Path(path.clone())).is_none());
        std::fs::remove_file(&path).expect("remove");
        assert!(look(AttachmentSource::Path(path)).is_none());
    }

    #[test]
    fn an_early_look_counts_until_the_file_changes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("photo.png");
        let written = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let write = |width: u32, seconds: u64| {
            std::fs::write(&path, png(width, 50)).expect("write");
            let file = std::fs::File::options().write(true).open(&path);
            file.expect("open")
                .set_modified(written + std::time::Duration::from_secs(seconds))
                .expect("a time");
        };
        let on_disk = || AttachmentSource::Path(path.clone());
        // Marked, to be told from what sending finds by itself.
        let looked = || {
            let mut looked = look(on_disk()).expect("a picture");
            looked.details.info = AttachmentInfo::Image(BaseImageInfo {
                width: UInt::new(1),
                ..Default::default()
            });
            looked
        };
        let sent_width = |looked: Looked| {
            let prepared = prepare(on_disk(), None, Some(looked)).expect("prepared");
            let AttachmentInfo::Image(info) = prepared.details.info else {
                panic!("expected image info");
            };
            info.width
        };

        write(100, 0);
        assert_eq!(sent_width(looked()), UInt::new(1));
        let before = looked();
        write(100, 1);
        assert_eq!(sent_width(before), UInt::new(100), "a later time");
        let before = looked();
        write(200, 1);
        assert_eq!(sent_width(before), UInt::new(200), "another size");
    }

    #[test]
    fn files_over_the_server_limit_are_refused() {
        let file = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(file.path(), [0u8; 100]).expect("write");
        let on_disk = || AttachmentSource::Path(file.path().to_path_buf());
        let error = prepare(on_disk(), Some(99), None).err().expect("too large");
        assert!(error.to_string().contains("exceeds the limit"));
        assert!(prepare(on_disk(), Some(100), None).is_ok());

        let in_memory = AttachmentSource::Bytes {
            filename: "a.bin".into(),
            bytes: vec![0; 100],
        };
        assert!(prepare(in_memory, Some(99), None).is_err());
    }

    #[test]
    fn previews_are_requested_at_their_full_size() {
        let preview = choose_preview(&plain("mxc://a/b"), None, Some(4_000_000), false, false);
        let (key, format) = media_format(preview.format, false);
        assert_eq!(key, "scale:640x640");
        let MediaFormat::Thumbnail(settings) = format else {
            panic!("expected a thumbnail request");
        };
        assert_eq!(settings.width, UInt::from(PREVIEW_PIXELS));
        assert_eq!(settings.height, UInt::from(PREVIEW_PIXELS));
        // The server cannot scale what it cannot read.
        assert!(matches!(
            media_format(preview.format, true).1,
            MediaFormat::File
        ));
    }

    #[test]
    fn encrypted_source_round_trips_through_text() {
        let source: MediaSource = serde_json::from_value(serde_json::json!({
            "file": {
                "url": "mxc://example.org/secret",
                "key": {
                    "kty": "oct",
                    "key_ops": ["encrypt", "decrypt"],
                    "alg": "A256CTR",
                    "k": "aWF6-32KGYaC3A_FEUCk1Bt0JA37zP0wrStgmdCaW-0",
                    "ext": true
                },
                "iv": "w+sE15fzSc0AAAAAAAAAAA",
                "hashes": { "sha256": "fdSLu/YkRx3Wyh3KQabP3rd6+SFiKg5lsJZQHtkSAYA" },
                "v": "v2"
            }
        }))
        .expect("valid encrypted source");
        let reference = MediaSourceRef::from_sdk(&source);
        assert!(reference.is_encrypted());
        assert_eq!(reference.uri(), "mxc://example.org/secret");
        let Ok(MediaSource::Encrypted(file)) = reference.to_sdk() else {
            panic!("the key material must survive");
        };
        assert_eq!(file.url.as_str(), "mxc://example.org/secret");

        // A copy on disk is not the one of a plain message with the same URL.
        assert_ne!(
            reference.cache_name().unwrap(),
            plain("mxc://example.org/secret").cache_name().unwrap()
        );
        // An encrypted file never has a local or made-up URI.
        for other in ["send-queue.localhost", "encrypted-media.invalid"] {
            let MediaSourceRef::Encrypted { url, json } = reference.clone() else {
                unreachable!()
            };
            let changed = MediaSourceRef::Encrypted {
                url,
                json: json.replace("example.org", other),
            };
            assert!(changed.to_sdk().is_err(), "{other}");
        }
    }
}
