//! Images, stickers, videos, audio clips and files in the timeline.
//!
//! Pictures load through [`crate::media_cache`]; the row already has its final
//! height from the sender's dimensions (or a fixed fallback), so a loading
//! picture never makes the list jump. Videos play in place
//! ([`super::video_message`]); audio files and voice messages have their
//! players ([`super::audio_player`]); other files are cards you can save.

use std::rc::Rc;

use crate::theme::img;
use diddy_core::{Caption, EventContent, EventItem, MediaContent, MediaKind};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Corners, ElementId, EventEmitter, FontWeight,
    ImageSource, ObjectFit, SharedString, Window, div, px,
};

use super::audio_player;
use super::file_card::{self, CARD_PADDING, CARD_WIDTH};
use super::message_actions::MessageIntent;
use super::message_body::on_mention;
use super::thread_panel::ThreadPanel;
use super::timeline::{Lift, Moves, TimelineView};
use super::video_message;
use crate::animations::{self, Moving, Reel};
use crate::components::{IconButton, Spinner, Tooltip, h_flex, v_flex};
use crate::icons::Icon;
use crate::media_budget;
use crate::media_cache::{self, PlayState, SaveState};
use crate::media_model::{
    PICTURE_RADIUS, detail_line, file_badge, file_viewer, fit_within, inline_box, save_label,
    upload_fraction, upload_label, view_key, waits_for_view,
};
use crate::moving_layer_model::Depth;
use crate::originals;
use crate::rich_text::{EndRoom, MentionContext, RichText, rich_text_element};
use crate::settings as prefs;
use crate::theme::{ActiveTheme as _, Theme, fs};
use crate::video_player::{self, VideoPlayback};
use crate::viewer_gallery_model::picture_key;
use crate::views::image_viewer::thumbnails;

/// Asks the workspace to open the full-size viewer for a picture.
#[derive(Clone, Debug)]
pub struct OpenViewer(pub MediaContent);

impl EventEmitter<OpenViewer> for TimelineView {}
impl EventEmitter<OpenViewer> for ThreadPanel {}

/// How the caption of a picture sits below it.
#[derive(Default)]
pub(super) struct CaptionPlace {
    /// Left and right of it.
    pub side: f32,
    /// The room after its last line.
    pub end: Option<EndRoom>,
}

/// Whether the message ends with a line of its caption.
pub(super) fn ends_in_a_line(media: &MediaContent, cx: &mut App) -> bool {
    (media.caption.as_ref()).is_some_and(|caption| cached_caption(caption, cx).ends_in_a_line())
}

/// Whether something lies over the lower edge of the picture or video, where the time of the
/// message would be: the bar of an upload, or the controls of the player.
pub(super) fn covers_the_edge(event: &EventItem, cx: &mut App) -> bool {
    match &event.content {
        EventContent::Media(media) => {
            media.upload.is_some()
                || (media.kind == MediaKind::Video && video_message::shows_controls(media, cx))
        }
        _ => false,
    }
}

/// How wide the picture or video is, if the message is that and nothing else.
pub(super) fn lone_picture(media: &MediaContent, max_width: f32, cx: &mut App) -> Option<f32> {
    if media.kind == MediaKind::Video {
        let alone = media.caption.is_none() && !video_message::shows_file_row(media, cx);
        return alone.then(|| video_message::drawn_size(media, max_width, cx).0);
    }
    let failed = (media.preview.as_ref())
        .is_some_and(|preview| media_cache::failed(&preview.source, preview.format, cx));
    // One that cannot be shown is offered as a file.
    let alone = media.kind == MediaKind::Image && media.caption.is_none() && !failed;
    alone.then(|| fit_within(inline_box(media), (max_width, f32::MAX)).0)
}

/// What of the picture or video of `media` changes by itself, as
/// [`render_media`] draws it now: a film that is loaded, or a video that plays.
/// Neither while something covers or fades it.
pub(super) fn moves(event: &EventItem, media: &MediaContent, cx: &mut App) -> Option<Moves> {
    let key = picture_key(event, media);
    let hidden = media.spoiler.is_some() && !media_cache::is_revealed(&key, cx);
    if media.upload.is_some() || hidden || held_back(&key, media, cx) {
        return None;
    }
    match media.kind {
        MediaKind::Image | MediaKind::Sticker if media.animated => {
            let preview = media.preview.as_ref()?;
            let reel = Reel::Media((preview.source.clone(), preview.format));
            animations::is_film(&reel, cx).then(|| Moves::Film(reel, crate::preview_shrink::side()))
        }
        MediaKind::Video => matches!(
            video_player::playback(&media.source, cx),
            VideoPlayback::Active {
                paused: false,
                frame: Some(_),
                ..
            }
        )
        .then(|| Moves::Video(media.source.clone())),
        _ => None,
    }
}

/// The body of a media message: picture or card, then the caption. Nothing is
/// drawn wider than `max_width`. Used by the room timeline and thread panel;
/// `theme` is what the caption is drawn in. With a `lift`, see [`moves`], the
/// frames are painted under the messages.
pub(super) fn render_media<V: EventEmitter<OpenViewer> + EventEmitter<MessageIntent>>(
    event: &EventItem,
    media: &MediaContent,
    max_width: f32,
    caption: CaptionPlace,
    theme: &Theme,
    lift: Option<&Lift>,
    cx: &mut Context<V>,
) -> AnyElement {
    let key = picture_key(event, media);
    let body = match media.kind {
        MediaKind::Image | MediaKind::Sticker => render_picture(&key, media, max_width, lift, cx),
        MediaKind::Video => video_message::render_video(&key, media, max_width, lift, cx),
        MediaKind::Audio if media.voice.is_some() => {
            audio_player::render_voice(&key, media, max_width, cx)
        }
        MediaKind::Audio => audio_player::render_audio(&key, media, max_width, cx),
        MediaKind::File => render_card(&key, media, max_width, cx),
    };
    v_flex()
        .gap(px(4.))
        .items_start()
        .child(body)
        .children((media.caption.as_ref()).map(|text| render_caption(text, caption, theme, cx)))
        .into_any_element()
}

/// Bounded UI cache for parsed media captions so scrolling and redraws do not
/// re-parse HTML/plain captions on every frame.
const MAX_CACHED_CAPTIONS: usize = 64;

/// Drops the parsed captions when nobody looks at Diddy, but none the reader
/// did something to: a spoiler clicked open would be closed again.
pub(crate) fn release_captions(cx: &mut gpui::App) {
    if cx.has_global::<CaptionCache>() {
        let CaptionCache { entries, order } = cx.global_mut::<CaptionCache>();
        entries.retain(|_, rich| rich.touched());
        order.retain(|key| entries.contains_key(key));
    }
}

#[derive(Default)]
struct CaptionCache {
    entries: std::collections::HashMap<(Option<String>, String), std::rc::Rc<RichText>>,
    order: std::collections::VecDeque<(Option<String>, String)>,
}

impl gpui::Global for CaptionCache {}

fn cached_caption(caption: &Caption, cx: &mut gpui::App) -> std::rc::Rc<RichText> {
    let key = (caption.formatted_html.clone(), caption.body.clone());
    let cache = cx.default_global::<CaptionCache>();
    if let Some(rich) = cache.entries.get(&key) {
        return rich.clone();
    }
    let rich = std::rc::Rc::new(match &caption.formatted_html {
        Some(html) => RichText::from_html(html),
        None => RichText::from_plain(&caption.body),
    });
    while cache.entries.len() >= MAX_CACHED_CAPTIONS {
        if let Some(oldest) = cache.order.pop_front() {
            cache.entries.remove(&oldest);
        } else {
            break;
        }
    }
    cache.order.push_back(key.clone());
    cache.entries.insert(key, rich.clone());
    rich
}

fn render_caption<V: EventEmitter<MessageIntent>>(
    caption: &Caption,
    place: CaptionPlace,
    theme: &Theme,
    cx: &mut Context<V>,
) -> AnyElement {
    let rich = cached_caption(caption, cx);
    div()
        .max_w(fs(crate::timeline_model::TEXT_MEASURE))
        .px(px(place.side))
        .child(rich_text_element(
            &rich,
            theme,
            MentionContext::default(),
            on_mention(MentionContext::default(), cx),
            place.end,
        ))
        .into_any_element()
}

/// A picture in a box of its final size: blurhash while loading, the picture
/// when it has arrived, and an upload bar for a local echo.
fn render_picture<V: EventEmitter<OpenViewer> + 'static>(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    lift: Option<&Lift>,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (width, height) = fit_within(inline_box(media), (max_width, f32::MAX));
    let hidden = media.spoiler.is_some() && !media_cache::is_revealed(key, cx);
    let held = held_back(key, media, cx);
    // A spoiler is not even downloaded until it is clicked open, nor is a
    // picture while "Don’t Load Media Automatically" holds it back.
    let shown = media.preview.as_ref().filter(|_| !hidden && !held);
    // One that is painted under the messages is still on screen here.
    if let Some(Moves::Film(reel, _)) = lift.map(Lift::moves) {
        let film = media_budget::Key::Film(reel.clone());
        media_budget::draw(&film, Some(cx.entity_id()), cx);
    }
    // A GIF or WebP plays at its own pace (`crate::animations`); one that
    // turns out to have a single frame is shown like any other picture.
    let shown = shown.filter(|_| lift.is_none());
    let moving = shown.filter(|_| media.animated).map(|p| {
        let reel = Reel::Media((p.source.clone(), p.format));
        let side = crate::preview_shrink::side();
        animations::moving(&reel, side, Some(cx.entity_id()), cx)
    });
    let frame = match &moving {
        Some(Moving::Ready(frame)) => Some(frame.clone()),
        _ => None,
    };
    let image = shown
        .filter(|_| moving.is_none())
        .and_then(|p| media_cache::preview(p, Some(cx.entity_id()), cx))
        .map(ImageSource::from)
        .or(frame.map(ImageSource::from));
    let failed = media
        .preview
        .as_ref()
        .is_some_and(|p| media_cache::failed(&p.source, p.format, cx));
    if failed && !hidden {
        // Not a picture we can decode (SVG, a broken file, …): offer it as a file.
        return render_card(key, media, max_width, cx);
    }
    let blur = (image.is_none() && lift.is_none())
        .then(|| {
            media
                .blurhash
                .as_deref()
                .and_then(|hash| media_cache::blurhash_image(hash, (width, height), cx))
        })
        .flatten();
    let uploading = media.upload;
    let owned = media.clone();
    let loading = image.is_none() && blur.is_none() && lift.is_none() && !hidden && !held;
    let reveal_key = key.to_owned();
    let pointed = media.clone();
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "picture-{key}"
        ))))
        .relative()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .rounded(px(PICTURE_RADIUS))
        .overflow_hidden()
        .map(|el| match lift {
            Some(lift) => {
                let corners = Corners::all(px(PICTURE_RADIUS));
                el.child(lift.fill(Depth::Box, theme.list_hover, corners, px(0.)))
                    .child(lift.picture())
            }
            None => el.bg(theme.list_hover),
        })
        .cursor_pointer()
        .when(uploading.is_some(), |el| el.opacity(0.7))
        .when_some(blur, |el, blur| {
            el.child(
                img(ImageSource::from(blur))
                    .rounded(px(PICTURE_RADIUS))
                    .w(px(width))
                    .h(px(height))
                    .object_fit(ObjectFit::Fill),
            )
        })
        .when_some(image, |el, image| {
            el.child(
                img(image)
                    .rounded(px(PICTURE_RADIUS))
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(width))
                    .h(px(height))
                    .object_fit(ObjectFit::Contain),
            )
        })
        .when(loading, |el| {
            el.child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().size(px(20.))),
            )
        })
        .when(theme.cell.is_some(), |el| {
            el.child(thumbnails::note(key, cx.entity_id()))
        })
        .when(hidden, |el| {
            el.child(spoiler_cover(key, media.spoiler.as_ref(), &theme))
        })
        .when(held, |el| el.child(view_cover(&theme)))
        .when_some(uploading, |el, progress| {
            el.child(upload_overlay(progress, &theme))
        })
        // So that the viewer has the original when the click comes.
        .when(!hidden && !held, |el| {
            el.on_hover(move |over, window, cx| {
                originals::hovered(&pointed, *over, originals::side_in(window), cx)
            })
        })
        // A picture that has not loaded yet opens in the viewer too; a
        // spoiler is clicked open first, and a held back picture is loaded.
        .on_click(cx.listener(move |_, _, _, cx| {
            if hidden {
                media_cache::reveal(&reveal_key, cx);
            } else if held {
                media_cache::reveal(&view_key(&reveal_key), cx);
            } else {
                cx.emit(OpenViewer(owned.clone()));
            }
        }))
        .into_any_element()
}

/// Whether "Don’t Load Media Automatically" holds the media under `key` back until
/// its "View" button is clicked.
pub(super) fn held_back(key: &str, media: &MediaContent, cx: &mut gpui::App) -> bool {
    let auto_load = prefs::get(cx).media_auto_load;
    waits_for_view(
        auto_load,
        media_cache::is_revealed(&view_key(key), cx),
        media.spoiler.is_some(),
        media.upload.is_some(),
    )
}

pub(super) fn view_cover(theme: &crate::theme::Theme) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            h_flex()
                .h(fs(32.))
                .px(px(12.))
                .gap(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme.secondary_line)
                .bg(theme.secondary)
                .text_color(theme.foreground)
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(
                    crate::components::icon(crate::icons::Icon::Photo, px(16.))
                        .filled(true)
                        .color(theme.foreground),
                )
                .child(diddy_i18n::t!("View")),
        )
        .into_any_element()
}

/// The "Spoiler" chip in the middle of a hidden picture or video, with the
/// sender's reason as its tooltip.
pub(super) fn spoiler_cover(
    key: &str,
    spoiler: Option<&diddy_core::Spoiler>,
    theme: &crate::theme::Theme,
) -> AnyElement {
    let reason = spoiler.and_then(|s| s.reason.clone());
    let hover = theme.secondary_hover;
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "spoiler-{key}"
                ))))
                .h(fs(32.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(theme.secondary_line)
                .bg(theme.secondary)
                .text_color(theme.foreground)
                .hover(move |el| el.bg(hover))
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .when_some(reason, |el, reason| {
                    el.tooltip(move |_, cx| Tooltip::text(reason.clone(), cx))
                })
                .child(diddy_i18n::t!("Spoiler")),
        )
        .into_any_element()
}

/// A file as a card: what it is, its name and size, and buttons to open and
/// download it.
fn render_card<V: EventEmitter<OpenViewer> + 'static>(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let opens = media.kind == MediaKind::File
        && media.upload.is_none()
        && file_viewer(media.mimetype.as_deref(), &media.filename).is_some();
    let open = opens.then(|| {
        let media = media.clone();
        Rc::new(cx.listener(move |_, _, _, cx| cx.emit(OpenViewer(media.clone())))) as OpenFile
    });
    file_card::shell(&theme)
        .w(px(CARD_WIDTH.min(max_width)))
        .p(px(CARD_PADDING - 2.))
        .child(file_content(key, media, open, cx))
        .into_any_element()
}

type OpenFile = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Why the last Play of a video did not open it.
pub(super) fn play_failure(
    play: Option<&PlayState>,
    theme: &crate::theme::Theme,
) -> Option<AnyElement> {
    let Some(PlayState::Failed(error)) = play else {
        return None;
    };
    Some(
        div()
            .text_xs()
            .text_color(theme.danger)
            .child(diddy_i18n::t!(
                "Could not open the video: {{error}}",
                error = error
            ))
            .into_any_element(),
    )
}

/// Badge, name, size (or what is happening to the file) and the buttons.
fn file_content(
    key: &str,
    media: &MediaContent,
    open: Option<OpenFile>,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let state = media_cache::save_state(&media.source, cx);
    let (status, color) = save_status(media, &state, &theme)
        .unwrap_or_else(|| (detail_line(media), theme.muted_foreground));
    let tip = SharedString::from(match &status {
        status if status.is_empty() => media.filename.clone(),
        status => format!("{}\n{status}", media.filename),
    });
    let label = v_flex()
        .flex_1()
        .min_w_0()
        .child(file_card::name_line(&media.filename))
        .when(!status.is_empty(), |el| {
            el.child(file_card::detail(status, color))
        });
    let about = h_flex()
        .id(ElementId::Name(SharedString::from(format!("file-{key}"))))
        .flex_1()
        .min_w_0()
        .gap(px(12.))
        .child(file_card::badge_tile(file_badge(media), &theme))
        .child(label)
        .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        .when_some(open.clone(), |el, open| {
            el.cursor_pointer()
                .on_click(move |event, window, cx| open(event, window, cx))
        });
    v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            h_flex()
                .gap(px(4.))
                .child(about)
                .children(open.map(|open| {
                    IconButton::new(
                        ElementId::Name(SharedString::from(format!("open-file-{key}"))),
                        Icon::Eye,
                        diddy_i18n::t!("Open File"),
                    )
                    .on_click(move |event, window, cx| open(event, window, cx))
                }))
                .child(save_button(key, media, &state)),
        )
        .children(media.upload.map(|progress| upload_bar(progress, &theme)))
        .into_any_element()
}

/// Downloads the file: cancels while it does, offers another try after a failure, and shows where
/// it went.
pub(super) fn save_button(
    key: &str,
    media: &MediaContent,
    state: &Option<SaveState>,
) -> AnyElement {
    match state {
        Some(SaveState::Choosing | SaveState::Cancelling) => {
            return div()
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new().size(px(16.)))
                .into_any_element();
        }
        Some(SaveState::Saving(_)) => {
            let source = media.source.clone();
            return h_flex()
                .flex_none()
                .children(media_cache::watch_save(state))
                .child(
                    IconButton::new(
                        ElementId::Name(SharedString::from(format!("cancel-download-{key}"))),
                        Icon::Cross,
                        diddy_i18n::t!("Cancel"),
                    )
                    .on_click(move |_, _, cx| media_cache::cancel_save(&source, cx)),
                )
                .into_any_element();
        }
        Some(SaveState::Saved(_) | SaveState::Failed(_)) | None => {}
    }
    let show =
        (matches!(state, Some(SaveState::Saved(_))) && media_cache::OPENS_OTHER_APPS).then(|| {
            let source = media.source.clone();
            IconButton::new(
                ElementId::Name(SharedString::from(format!("show-download-{key}"))),
                Icon::External,
                diddy_i18n::t!("Show in Folder"),
            )
            .on_click(move |_, _, cx| media_cache::show_saved(&source, cx))
        });
    let failed = matches!(state, Some(SaveState::Failed(_)));
    let (glyph, label) = if failed {
        (Icon::Reload, diddy_i18n::t!("Retry Download"))
    } else {
        (Icon::Download, diddy_i18n::t!("Download"))
    };
    let media = media.clone();
    let download = IconButton::new(
        ElementId::Name(SharedString::from(format!("download-{key}"))),
        glyph,
        label,
    )
    .disabled(media.upload.is_some())
    .on_click(move |_, _, cx| media_cache::save(&media, cx));
    h_flex()
        .flex_none()
        .gap(px(4.))
        .children(show)
        .child(download)
        .into_any_element()
}

/// How far the upload of a local echo is.
pub(super) fn upload_bar(
    progress: diddy_core::UploadProgress,
    theme: &crate::theme::Theme,
) -> gpui::Div {
    div()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .bg(theme.foreground.opacity(0.12))
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(theme.primary)
                .w(gpui::relative(upload_fraction(progress).unwrap_or(0.05))),
        )
}

/// The line under a file: the upload, the save in progress, or its outcome.
pub(super) fn save_status(
    media: &MediaContent,
    state: &Option<SaveState>,
    theme: &crate::theme::Theme,
) -> Option<(String, gpui::Hsla)> {
    if let Some(progress) = &media.upload {
        return Some((upload_label(*progress), theme.muted_foreground));
    }
    download_status(state, theme, theme.muted_foreground)
}

pub(super) fn download_status(
    state: &Option<SaveState>,
    theme: &crate::theme::Theme,
    quiet: gpui::Hsla,
) -> Option<(String, gpui::Hsla)> {
    match state {
        Some(SaveState::Saving(percent)) => Some((save_label(*percent), quiet)),
        Some(SaveState::Choosing | SaveState::Cancelling) => Some((save_label(None), quiet)),
        Some(SaveState::Saved(path)) => Some((
            diddy_i18n::t!("Saved to {{path}}", path = path.display()),
            theme.success,
        )),
        Some(SaveState::Failed(error)) => Some((
            diddy_i18n::t!("Could not save: {{error}}", error = error),
            theme.danger,
        )),
        None => None,
    }
}

/// The name, size and download button under a video of `width`.
pub(super) fn file_row(key: &str, media: &MediaContent, width: f32, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let state = media_cache::save_state(&media.source, cx);
    let (status, color) = save_status(media, &state, &theme)
        .unwrap_or_else(|| (detail_line(media), theme.muted_foreground));
    h_flex()
        .w(px(width))
        .max_w_full()
        .gap(px(8.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(file_card::name_line(&media.filename))
                .when(!status.is_empty(), |el| {
                    el.child(file_card::detail(status, color))
                }),
        )
        .child(save_button(key, media, &state))
        .into_any_element()
}

/// A bar at the bottom of a local echo that is still uploading.
pub(super) fn upload_overlay(
    progress: diddy_core::UploadProgress,
    theme: &crate::theme::Theme,
) -> AnyElement {
    let fraction = upload_fraction(progress);
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        // GPUI does not clip to the round corners of the picture.
        .rounded_b(px(PICTURE_RADIUS))
        .p_1p5()
        .bg(gpui::hsla(0., 0., 0., 0.55))
        .text_xs()
        .text_color(gpui::white())
        .child(upload_label(progress))
        .child(
            div()
                .mt_1()
                .h(px(3.))
                .w_full()
                .rounded_full()
                .bg(gpui::hsla(0., 0., 1., 0.25))
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(theme.primary)
                        .w(gpui::relative(fraction.unwrap_or(0.05))),
                ),
        )
        .into_any_element()
}
