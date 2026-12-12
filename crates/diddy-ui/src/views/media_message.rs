//! Images, stickers, videos, audio clips and files in the timeline.
//!
//! Pictures load through [`crate::media_cache`]; the row already has its final
//! height from the sender's dimensions (or a fixed fallback), so a loading
//! picture never makes the list jump. Videos and audio are shown as cards you
//! can save; a video's Play opens it in the system's player, since Diddy
//! cannot play videos itself yet (#211).

use crate::theme::img;
use diddy_core::{Caption, EventItem, MediaContent, MediaKind};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, EventEmitter, FontWeight, ImageSource, MouseButton, ObjectFit,
    SharedString, div, px,
};

use super::audio_player;
use super::file_card::{self, download_label};
use super::thread_panel::ThreadPanel;
use super::timeline::TimelineView;
use crate::animations::{self, Moving};
use crate::components::{Button, Spinner, Tooltip, h_flex, v_flex};
use crate::media_cache::{self, PlayState, SaveState};
use crate::media_model::{
    PICTURE_RADIUS, detail_line, file_badge, fit_within, inline_box, is_readable_text,
    upload_fraction, upload_label, view_key, waits_for_view,
};
use crate::rich_text::{RichText, rich_text_element};
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

/// Asks the workspace to open the full-size viewer for a picture.
#[derive(Clone, Debug)]
pub struct OpenViewer(pub MediaContent);

impl EventEmitter<OpenViewer> for TimelineView {}
impl EventEmitter<OpenViewer> for ThreadPanel {}

/// Width of a file card, where there is room for it.
const CARD_WIDTH: f32 = file_card::CARD_WIDTH;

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
        MediaKind::Audio if media.voice.is_some() => {
            audio_player::render_voice(&key, media, max_width, cx)
        }
        MediaKind::Audio => audio_player::render_audio(&key, media, max_width, cx),
        MediaKind::Video | MediaKind::File => render_card(&key, media, max_width, cx),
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
    let held = held_back(key, media, cx);
    // A spoiler is not even downloaded until it is clicked open, nor is a
    // picture while "Disable Media Auto Load" holds it back.
    let shown = media.preview.as_ref().filter(|_| !hidden && !held);
    // A GIF or WebP plays at its own pace (`crate::animations`); one that
    // turns out to have a single frame is shown like any other picture.
    let moving = shown
        .filter(|_| media.animated)
        .map(|p| animations::moving(&p.source, p.format, Some(cx.entity_id()), cx));
    let frame = match &moving {
        Some(Moving::Ready(animation)) => Some(animations::current_frame(animation, cx)),
        _ => None,
    };
    let image = shown
        .filter(|_| matches!(moving, None | Some(Moving::Still)))
        .and_then(|p| media_cache::preview(&p.source, p.format, Some(cx.entity_id()), cx))
        .map(ImageSource::from)
        .or(frame.map(ImageSource::from));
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
    let loading = image.is_none() && blur.is_none() && !hidden && !held;
    let reveal_key = key.to_owned();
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
        .bg(theme.list_hover)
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
        .when(hidden, |el| {
            el.child(spoiler_cover(key, media.spoiler.as_ref(), &theme))
        })
        .when(held, |el| el.child(view_cover(&theme)))
        .when_some(uploading, |el, progress| {
            el.child(upload_overlay(progress, &theme))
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

/// Whether "Disable Media Auto Load" holds the media under `key` back until
/// its "View" button is clicked.
fn held_back(key: &str, media: &MediaContent, cx: &mut gpui::App) -> bool {
    let auto_load = prefs::current(cx).media_auto_load;
    waits_for_view(
        auto_load,
        media_cache::is_revealed(&view_key(key), cx),
        media.spoiler.is_some(),
        media.upload.is_some(),
    )
}

/// The previous client's "View" button in the middle of a picture that is not
/// loaded by itself; a click anywhere on the picture loads it.
fn view_cover(theme: &crate::theme::Theme) -> AnyElement {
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
                .h(px(32.))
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
                .child("View"),
        )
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

/// A video with a poster frame: the picture, a play glyph that opens the video
/// in the system's player, and the save button underneath.
fn render_poster<V: 'static>(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (width, height) = fit_within(inline_box(media), (max_width, f32::MAX));
    let hidden = media.spoiler.is_some() && !media_cache::is_revealed(key, cx);
    let held = held_back(key, media, cx);
    let image = media
        .preview
        .as_ref()
        .filter(|_| !hidden && !held)
        .and_then(|p| media_cache::preview(&p.source, p.format, Some(cx.entity_id()), cx));
    let blur = (hidden || held)
        .then(|| {
            media
                .blurhash
                .as_deref()
                .and_then(|hash| media_cache::blurhash_image(hash, (width, height), cx))
        })
        .flatten();
    let reveal_key = key.to_owned();
    let play = media_cache::play_state(&media.source, cx);
    let opening = matches!(play, Some(PlayState::Opening));
    let owned = media.clone();
    v_flex()
        .gap_1()
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!("poster-{key}"))))
                .when(hidden || held, |el| {
                    el.cursor_pointer().on_click(move |_, _, cx| {
                        let key = if hidden {
                            reveal_key.clone()
                        } else {
                            view_key(&reveal_key)
                        };
                        media_cache::reveal(&key, cx)
                    })
                })
                .when(!hidden && !held && media.upload.is_none(), |el| {
                    el.cursor_pointer()
                        .tooltip(|_, cx| Tooltip::text("Play in your video player", cx))
                        .on_click(move |_, _, cx| media_cache::play_externally(&owned, cx))
                })
                .when_some(blur, |el, blur| {
                    el.child(
                        img(ImageSource::from(blur))
                            .rounded(px(PICTURE_RADIUS))
                            .w(px(width))
                            .h(px(height))
                            .object_fit(ObjectFit::Fill),
                    )
                })
                .relative()
                .w(px(width))
                .h(px(height))
                .rounded(px(PICTURE_RADIUS))
                .overflow_hidden()
                .bg(theme.list_hover)
                .when_some(image, |el, image| {
                    el.child(
                        img(ImageSource::from(image))
                            .rounded(px(PICTURE_RADIUS))
                            .w(px(width))
                            .h(px(height))
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .when(hidden, |el| {
                    el.child(spoiler_cover(key, media.spoiler.as_ref(), &theme))
                })
                .when(held, |el| el.child(view_cover(&theme)))
                .when(!hidden && !held, |el| {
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
                                    .map(|el| {
                                        if opening {
                                            el.child(
                                                Spinner::new().size(px(20.)).color(gpui::white()),
                                            )
                                        } else {
                                            el.child("▶")
                                        }
                                    }),
                            ),
                    )
                }),
        )
        .children(play_failure(play.as_ref(), &theme))
        .child(file_row(key, media, cx))
        .into_any_element()
}

/// The file card: an extension badge, the name and a round download button
/// on top, a "Download (size)" button below, as the previous client shows it.
fn render_card<V: EventEmitter<OpenViewer> + 'static>(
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
                .rounded(px(file_card::CARD_RADIUS))
                .overflow_hidden()
                .bg(theme.list_hover)
                .child(file_card_content(key, media, cx)),
        )
        .when(
            matches!(media.kind, MediaKind::Video) && media.upload.is_none(),
            |el| {
                let play = media_cache::play_state(&media.source, cx);
                let opening = matches!(play, Some(PlayState::Opening));
                let owned = media.clone();
                el.child(
                    Button::new(
                        ElementId::Name(SharedString::from(format!("play-{key}"))),
                        if opening {
                            "Opening\u{2026}"
                        } else {
                            "Play in your video player"
                        },
                    )
                    .disabled(opening)
                    .on_click(move |_, _, cx| media_cache::play_externally(&owned, cx)),
                )
                .children(play_failure(play.as_ref(), &theme))
            },
        )
        .into_any_element()
}

/// Why the last Play of a video did not open it.
fn play_failure(play: Option<&PlayState>, theme: &crate::theme::Theme) -> Option<AnyElement> {
    let Some(PlayState::Failed(error)) = play else {
        return None;
    };
    Some(
        div()
            .text_xs()
            .text_color(theme.danger)
            .child(format!("Could not open the video: {error}"))
            .into_any_element(),
    )
}

/// The header, then the download button, then the status of the save or
/// upload. Like the previous client, a plain file has no round button.
fn file_card_content<V: EventEmitter<OpenViewer> + 'static>(
    key: &str,
    media: &MediaContent,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let state = media_cache::save_state(&media.source, cx);
    let status = save_status(media, &state, &theme);
    let saving = matches!(state, Some(SaveState::Saving));
    let failed = matches!(state, Some(SaveState::Failed(_)));
    let uploading = media.upload.is_some();
    let owned = media.clone();
    v_flex()
        .child(file_header(key, media, file_badge(media), cx))
        .when(
            media.kind == MediaKind::File
                && !uploading
                && is_readable_text(media.mimetype.as_deref(), &media.filename),
            |el| {
                let open = owned.clone();
                el.child(
                    div().px_3().pb_2().child(
                        Button::new(
                            ElementId::Name(SharedString::from(format!("open-file-{key}"))),
                            "Open File",
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(OpenViewer(open.clone()));
                        })),
                    ),
                )
            },
        )
        .child(div().px_3().pb_3().child(download_button(
            key, owned, saving, failed, uploading, &theme,
        )))
        .children(status.map(|(text, color)| {
            div()
                .px_3()
                .pb_3()
                .text_xs()
                .text_color(color)
                .child(SharedString::from(text))
        }))
        .into_any_element()
}

/// The header of an attachment card, like the previous client's
/// `FileHeader`: the badge, the name and, for video and audio, a round
/// download button.
pub(super) fn file_header(
    key: &str,
    media: &MediaContent,
    badge: String,
    cx: &mut gpui::App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let state = media_cache::save_state(&media.source, cx);
    let saving = matches!(state, Some(SaveState::Saving));
    let failed = matches!(state, Some(SaveState::Failed(_)));
    let uploading = media.upload.is_some();
    let header_button = matches!(media.kind, MediaKind::Video | MediaKind::Audio).then(|| {
        let owned = media.clone();
        let mut button = div()
            .id(ElementId::Name(SharedString::from(format!(
                "download-{key}"
            ))))
            .size(px(28.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .when(!saving && !uploading, |el| {
                el.cursor_pointer()
                    .hover(|el| el.bg(theme.ghost_hover))
                    .on_click(move |_, _, cx| media_cache::save(&owned, cx))
            });
        button = if saving {
            button.child(Spinner::new().size(px(14.)).color(theme.foreground))
        } else {
            button.child(
                crate::components::icon(crate::icons::Icon::Download, px(16.)).color(if failed {
                    theme.danger
                } else {
                    theme.foreground
                }),
            )
        };
        button
    });
    h_flex()
        .gap_2()
        .p_3()
        .items_center()
        .child(
            div()
                .flex_none()
                .max_w(px(100.))
                .truncate()
                .h(px(20.))
                .px(px(6.))
                .flex()
                .items_center()
                .rounded_full()
                .bg(theme.secondary)
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .child(badge),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .child(media.filename.clone()),
        )
        .children(header_button)
        .into_any_element()
}

/// The previous client's "Download (size)" button: filled grey with a
/// download icon, or outlined red with a warning icon after a failed save.
fn download_button(
    key: &str,
    media: MediaContent,
    saving: bool,
    failed: bool,
    uploading: bool,
    theme: &crate::theme::Theme,
) -> impl IntoElement {
    let inert = saving || uploading;
    let (bg, fg) = if failed {
        (theme.danger.opacity(0.1), theme.danger)
    } else {
        (theme.secondary, theme.foreground)
    };
    let glyph = if failed {
        crate::icons::Icon::Warning
    } else {
        crate::icons::Icon::Download
    };
    h_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "download-label-{key}"
        ))))
        .h(px(40.))
        .px_3()
        .gap_2()
        .justify_center()
        .items_center()
        .rounded(crate::theme::radius::CONTROL)
        .bg(bg)
        .when(failed, |el| el.border_1().border_color(theme.danger))
        .text_color(fg)
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .when(uploading, |el| el.opacity(0.5))
        .map(|el| {
            if saving {
                el.child(Spinner::new().size(px(16.)).color(fg))
            } else {
                el.child(
                    crate::components::icon(glyph, px(16.))
                        .filled(true)
                        .color(fg),
                )
            }
        })
        .child(download_label(media.size, failed))
        .when(!inert, |el| {
            el.cursor_pointer()
                .hover(move |el| el.bg(bg.opacity(0.85)))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    media_cache::save(&media, cx)
                })
        })
}

/// The line under a file: the upload, the save in progress, or its outcome.
fn save_status(
    media: &MediaContent,
    state: &Option<SaveState>,
    theme: &crate::theme::Theme,
) -> Option<(String, gpui::Hsla)> {
    match (&media.upload, state) {
        (Some(progress), _) => Some((upload_label(*progress), theme.muted_foreground)),
        (None, Some(SaveState::Saving)) => Some(("Saving…".to_owned(), theme.muted_foreground)),
        (None, Some(SaveState::Saved(path))) => {
            Some((format!("Saved to {}", path.display()), theme.success))
        }
        (None, Some(SaveState::Failed(error))) => {
            Some((format!("Could not save: {error}"), theme.danger))
        }
        (None, None) => None,
    }
}

fn file_row<V: 'static>(key: &str, media: &MediaContent, cx: &mut Context<V>) -> AnyElement {
    let theme = cx.theme().clone();
    let state = media_cache::save_state(&media.source, cx);
    let status = save_status(media, &state, &theme);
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
