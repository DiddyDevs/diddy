//! Images, stickers, videos, audio clips and files in the timeline.
//!
//! Pictures load through [`crate::media_cache`]; the row already has its final
//! height from the sender's dimensions (or a fixed fallback), so a loading
//! picture never makes the list jump. Videos and audio are shown as cards you
//! can save: playback is not part of Diddy yet.

use diddy_core::{Caption, EventItem, MediaContent, MediaKind};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, EventEmitter, FontWeight, ImageSource, MouseButton, ObjectFit,
    SharedString, div, img, px,
};

use super::thread_panel::ThreadPanel;
use super::timeline::TimelineView;
use crate::components::{Button, Spinner, Tooltip, h_flex, v_flex};
use crate::media_cache::{self, SaveState};
use crate::media_model::{
    detail_line, file_badge, fit_within, inline_box, upload_fraction, upload_label,
};
use crate::rich_text::{RichText, rich_text_element};
use crate::theme::ActiveTheme as _;

/// Asks the workspace to open the full-size viewer for a picture.
#[derive(Clone, Debug)]
pub struct OpenViewer(pub MediaContent);

impl EventEmitter<OpenViewer> for TimelineView {}
impl EventEmitter<OpenViewer> for ThreadPanel {}

/// Width of a file card, where there is room for it.
const CARD_WIDTH: f32 = 340.;

/// The body of a media message: picture or card, then the caption. Nothing is
/// drawn wider than `max_width`. Used by the room timeline and thread panel.
pub(super) fn render_media<V: EventEmitter<OpenViewer> + 'static>(
    event: &EventItem,
    media: &MediaContent,
    max_width: f32,
    cx: &mut Context<V>,
) -> AnyElement {
    let key = format!(
        "{}:{}",
        event
            .event_id
            .as_deref()
            .or(event.transaction_id.as_deref())
            .unwrap_or("local"),
        media.source.uri()
    );
    let body = match media.kind {
        MediaKind::Image | MediaKind::Sticker => render_picture(&key, media, max_width, cx),
        MediaKind::Video if media.preview.is_some() => render_poster(&key, media, max_width, cx),
        MediaKind::Video | MediaKind::Audio | MediaKind::File => {
            render_card(&key, media, max_width, cx)
        }
    };
    v_flex()
        .gap_1()
        .items_start()
        .child(body)
        .children(media.caption.as_ref().map(|c| render_caption(c, cx)))
        .into_any_element()
}

fn render_caption<V: 'static>(caption: &Caption, cx: &mut Context<V>) -> AnyElement {
    let theme = cx.theme().clone();
    let rich = match &caption.formatted_html {
        Some(html) => RichText::from_html(html),
        None => RichText::from_plain(&caption.body),
    };
    div()
        .child(rich_text_element(&rich, &theme, |_, _, _| {}))
        .into_any_element()
}

/// A picture in a box of its final size: blurhash while loading, the picture
/// when it has arrived, and an upload bar for a local echo.
fn render_picture<V: EventEmitter<OpenViewer> + 'static>(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (width, height) = fit_within(inline_box(media), (max_width, f32::MAX));
    let hidden = media.spoiler.is_some() && !media_cache::is_revealed(key, cx);
    // A spoiler is not even downloaded until it is clicked open.
    let image = media
        .preview
        .as_ref()
        .filter(|_| !hidden)
        .and_then(|p| media_cache::image(&p.source, p.format, cx));
    let failed = media
        .preview
        .as_ref()
        .is_some_and(|p| media_cache::failed(&p.source, p.format, cx));
    if failed && !hidden {
        // Not a picture we can decode (SVG, HEIC, …): offer it as a file.
        return render_card(key, media, max_width, cx);
    }
    let blur = (image.is_none())
        .then(|| {
            media
                .blurhash
                .as_deref()
                .and_then(|hash| media_cache::blurhash_image(hash, (width, height), cx))
        })
        .flatten();
    let uploading = media.upload;
    let owned = media.clone();
    let loading = image.is_none() && blur.is_none() && !hidden;
    let reveal_key = key.to_owned();
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "picture-{key}"
        ))))
        .relative()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .rounded_md()
        .overflow_hidden()
        .bg(theme.list_hover)
        .cursor_pointer()
        .when(uploading.is_some(), |el| el.opacity(0.7))
        .when_some(blur, |el, blur| {
            el.child(
                img(ImageSource::from(blur))
                    .w(px(width))
                    .h(px(height))
                    .object_fit(ObjectFit::Fill),
            )
        })
        .when_some(image, |el, image| {
            el.child(
                img(ImageSource::from(image))
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(width))
                    .h(px(height))
                    .object_fit(ObjectFit::Contain)
                    // GPUI only animates a GIF or WebP that has an id.
                    .id("frames"),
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
        .when(hidden, |el| {
            el.child(spoiler_cover(key, media.spoiler.as_ref(), &theme))
        })
        .when_some(uploading, |el, progress| {
            el.child(upload_overlay(progress, &theme))
        })
        // A picture that has not loaded yet opens in the viewer too; a
        // spoiler is clicked open first.
        .on_click(cx.listener(move |_, _, _, cx| {
            if hidden {
                media_cache::reveal(&reveal_key, cx);
            } else {
                cx.emit(OpenViewer(owned.clone()));
            }
        }))
        .into_any_element()
}

/// The "Spoiler" chip in the middle of a hidden picture or video, with the
/// sender's reason as its tooltip.
fn spoiler_cover(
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
                .h(px(32.))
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
                .child("Spoiler"),
        )
        .into_any_element()
}

/// A video with a poster frame: the picture, a play glyph and the save button
/// underneath. Playing is not supported yet.
fn render_poster<V: 'static>(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (width, height) = fit_within(inline_box(media), (max_width, f32::MAX));
    let hidden = media.spoiler.is_some() && !media_cache::is_revealed(key, cx);
    let image = media
        .preview
        .as_ref()
        .filter(|_| !hidden)
        .and_then(|p| media_cache::image(&p.source, p.format, cx));
    let blur = hidden
        .then(|| {
            media
                .blurhash
                .as_deref()
                .and_then(|hash| media_cache::blurhash_image(hash, (width, height), cx))
        })
        .flatten();
    let reveal_key = key.to_owned();
    v_flex()
        .gap_1()
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!("poster-{key}"))))
                .when(hidden, |el| {
                    el.cursor_pointer()
                        .on_click(move |_, _, cx| media_cache::reveal(&reveal_key, cx))
                })
                .when_some(blur, |el, blur| {
                    el.child(
                        img(ImageSource::from(blur))
                            .w(px(width))
                            .h(px(height))
                            .object_fit(ObjectFit::Fill),
                    )
                })
                .relative()
                .w(px(width))
                .h(px(height))
                .rounded_md()
                .overflow_hidden()
                .bg(theme.list_hover)
                .when_some(image, |el, image| {
                    el.child(
                        img(ImageSource::from(image))
                            .w(px(width))
                            .h(px(height))
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .when(hidden, |el| {
                    el.child(spoiler_cover(key, media.spoiler.as_ref(), &theme))
                })
                .when(!hidden, |el| {
                    el.child(
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(px(44.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(gpui::hsla(0., 0., 0., 0.55))
                                    .text_color(gpui::white())
                                    .text_lg()
                                    .child("▶"),
                            ),
                    )
                }),
        )
        .child(file_row(key, media, cx))
        .into_any_element()
}

/// Icon badge, name, details and the save button.
fn render_card<V: 'static>(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    v_flex()
        .gap_1()
        .child(
            div()
                .w(px(CARD_WIDTH.min(max_width)))
                .max_w_full()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.list_hover)
                .child(file_row(key, media, cx)),
        )
        .when(
            matches!(media.kind, MediaKind::Video | MediaKind::Audio),
            |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Playback is not supported yet. Save the file to open it."),
                )
            },
        )
        .into_any_element()
}

fn file_row<V: 'static>(key: &str, media: &MediaContent, cx: &mut Context<V>) -> AnyElement {
    let theme = cx.theme().clone();
    let state = media_cache::save_state(&media.source, cx);
    let status = match (&media.upload, &state) {
        (Some(progress), _) => Some((upload_label(*progress), theme.muted_foreground)),
        (None, Some(SaveState::Saving)) => Some(("Saving…".to_owned(), theme.muted_foreground)),
        (None, Some(SaveState::Saved(path))) => {
            Some((format!("Saved to {}", path.display()), theme.success))
        }
        (None, Some(SaveState::Failed(error))) => {
            Some((format!("Could not save: {error}"), theme.danger))
        }
        (None, None) => None,
    };
    let saving = matches!(state, Some(SaveState::Saving));
    let uploading = media.upload.is_some();
    let owned = media.clone();
    let detail = detail_line(media);
    h_flex()
        .gap_3()
        .items_center()
        .child(
            div()
                .size(px(40.))
                .flex_none()
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .child(file_badge(media)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(media.filename.clone()),
                )
                .when(!detail.is_empty(), |el| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    )
                })
                .children(status.map(|(text, color)| {
                    div()
                        .text_xs()
                        .text_color(color)
                        .child(SharedString::from(text))
                })),
        )
        .child(
            Button::new(
                ElementId::Name(SharedString::from(format!("save-{key}"))),
                "Save",
            )
            .ghost()
            .disabled(saving || uploading)
            .on_click(move |_, _, cx| media_cache::save(&owned, cx)),
        )
        .into_any_element()
}

/// A bar at the bottom of a local echo that is still uploading.
fn upload_overlay(progress: diddy_core::UploadProgress, theme: &crate::theme::Theme) -> AnyElement {
    let fraction = upload_fraction(progress);
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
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
        .on_mouse_down(MouseButton::Left, |_, _, _| {})
        .into_any_element()
}
