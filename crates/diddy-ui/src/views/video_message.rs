//! A video in the timeline: its poster with a play button, then the video
//! itself with play/pause, the position bar, mute and the full-size view. On a
//! phone a tap plays it in the full-size view.
//! A video that does not play says so in the same place, with what helps: the
//! system's video player for a format Diddy has no decoder for, or another try.

use std::time::Duration;

use diddy_core::MediaContent;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Corners, DispatchPhase, ElementId, EntityId, EventEmitter,
    FontWeight, Hsla, ImageSource, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, SharedString, canvas, div, hsla, px,
};

use super::media_message::{
    OpenViewer, file_row, held_back, play_failure, spoiler_cover, upload_overlay, view_cover,
};
use super::timeline::Lift;
use crate::audio_model::{at_fraction, audio_time, progress, seek_fraction};
use crate::components::{Spinner, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_budget;
use crate::media_cache::{self, PlayState};
use crate::media_model::{
    PICTURE_RADIUS, fit_within, format_duration, has_file_row, video_box, view_key,
};
use crate::messenger_model;
use crate::moving_layer_model::Depth;
use crate::theme::{ActiveTheme as _, font_size, fs, img};
use crate::video_model::{Remedy, VideoFailure, fits_words, play_label};
use crate::video_player::{self, VideoPlayback};
use crate::views::image_viewer::thumbnails;
use crate::watchers::{self, Watched};

/// Text and icons on the dark video.
const ON_VIDEO: Hsla = hsla(0., 0., 1., 0.95);

/// What the player shows, read once per paint.
pub(crate) struct Shown {
    pub active: bool,
    pub paused: bool,
    pub position: Duration,
    pub duration: Duration,
    pub frame: Option<std::sync::Arc<gpui::RenderImage>>,
    pub loading: bool,
    pub error: Option<VideoFailure>,
    /// The bar's position, 0..1, the pointer's while it is dragged.
    pub fraction: f32,
}

pub(crate) fn shown(media: &MediaContent, view: Option<EntityId>, cx: &mut App) -> Shown {
    media_budget::draw(&media_budget::Key::Video(media.source.clone()), view, cx);
    let known = Duration::from_millis(media.duration_ms.unwrap_or(0));
    let mut shown = Shown {
        active: false,
        paused: false,
        position: Duration::ZERO,
        duration: known,
        frame: None,
        loading: false,
        error: None,
        fraction: 0.,
    };
    match video_player::playback(&media.source, cx) {
        VideoPlayback::Idle => {}
        VideoPlayback::Loading => shown.loading = true,
        VideoPlayback::Failed(error) => shown.error = Some(error),
        VideoPlayback::Active {
            position,
            duration,
            paused,
            waiting,
            frame,
        } => {
            shown.active = true;
            shown.paused = paused;
            // Waiting for the download: the spinner, as while opening.
            shown.loading = waiting && !paused;
            shown.position = position;
            shown.duration = duration;
            shown.frame = frame;
        }
    }
    shown.fraction = progress(shown.position, shown.duration);
    if let Some(fraction) = video_player::scrubbing(&media.source, cx) {
        shown.fraction = fraction;
        shown.position = at_fraction(fraction, shown.duration);
    }
    shown
}

/// What a click on the video does: play and pause, or what helps if it failed.
pub(super) fn press(media: &MediaContent, failure: Option<&VideoFailure>, cx: &mut App) {
    match failure.map(|failure| failure.remedy(media_cache::OPENS_OTHER_APPS)) {
        None | Some(Some(Remedy::TryAgain)) => video_player::toggle(media, cx),
        Some(Some(Remedy::OtherPlayer)) => media_cache::play_externally(media, cx),
        Some(None) => {}
    }
}

/// How large the video of a message is drawn, if nothing may be wider than `max_width`.
pub(super) fn drawn_size(media: &MediaContent, max_width: f32, cx: &App) -> (f32, f32) {
    let learned = video_player::learned_size(&media.source, cx);
    let phone = cx.theme().cell.is_some();
    fit_within(video_box(media, learned, phone), (max_width, f32::MAX))
}

/// Whether the file row is below the video.
pub(super) fn shows_file_row(media: &MediaContent, cx: &mut App) -> bool {
    let failed = matches!(
        video_player::playback(&media.source, cx),
        VideoPlayback::Failed(_)
    );
    let messenger = messenger_model::is_on(crate::settings::get(cx).message_layout);
    has_file_row(cx.theme().cell.is_some(), messenger, failed)
}

/// Whether the controls of the player lie over the lower edge of the video. A phone has them in
/// the full-size view, where a tap on the video leads.
pub(super) fn shows_controls(media: &MediaContent, cx: &mut App) -> bool {
    cx.theme().cell.is_none()
        && matches!(
            video_player::playback(&media.source, cx),
            VideoPlayback::Active { .. }
        )
}

/// How long the video is, in the corner across from the time of the message.
fn length_note(ms: u64) -> AnyElement {
    div()
        .absolute()
        .left(px(6.))
        .bottom(px(6.))
        .px(px(7.))
        .py(px(2.))
        .rounded_full()
        .bg(gpui::black().opacity(0.5))
        .text_size(fs(font_size::CAPTION2))
        .line_height(fs(14.))
        .text_color(gpui::white())
        .child(SharedString::from(format_duration(ms)))
        .into_any_element()
}

/// The video of a message, and the file row where there is one. With a `lift`
/// its frames are painted under the messages.
pub(super) fn render_video<V: EventEmitter<OpenViewer> + 'static>(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    lift: Option<&Lift>,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let phone = theme.cell.is_some();
    let (width, height) = drawn_size(media, max_width, cx);
    let row = shows_file_row(media, cx);
    let hidden = media.spoiler.is_some() && !media_cache::is_revealed(key, cx);
    let held = held_back(key, media, cx);
    let uploading = media.upload.is_some();
    let state = shown(media, Some(cx.entity_id()), cx);
    let poster = media
        .preview
        .as_ref()
        .filter(|_| !hidden && !held && state.frame.is_none())
        .and_then(|p| media_cache::preview(p, Some(cx.entity_id()), cx));
    let blur = (hidden || held)
        .then(|| {
            media
                .blurhash
                .as_deref()
                .and_then(|hash| media_cache::blurhash_image(hash, (width, height), cx))
        })
        .flatten();
    let playable = !hidden && !held && !uploading;
    let reveal_key = key.to_owned();
    let owned = media.clone();
    let stage = div()
        .id(ElementId::Name(SharedString::from(format!("video-{key}"))))
        .relative()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .rounded(px(PICTURE_RADIUS))
        .overflow_hidden()
        .map(|el| {
            let ground = if state.active {
                hsla(0., 0., 0., 1.)
            } else {
                theme.list_hover
            };
            match lift {
                Some(lift) => {
                    let corners = Corners::all(px(PICTURE_RADIUS));
                    el.child(lift.fill(Depth::Box, ground, corners, px(0.)))
                        .child(lift.picture())
                        .child(watchers::watch(Watched::VideoState))
                }
                None => el.bg(ground),
            }
        })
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
        .when(playable, |el| {
            let (media, failure) = (owned.clone(), state.error.clone());
            let idle = !state.active || state.paused;
            el.cursor_pointer()
                .on_click(cx.listener(move |_, _, _, cx| {
                    if phone && failure.is_none() {
                        // It plays where one sees something of it.
                        cx.emit(OpenViewer(media.clone()));
                        if idle {
                            video_player::toggle(&media, cx);
                        }
                    } else {
                        press(&media, failure.as_ref(), cx);
                    }
                }))
        })
        .when_some(blur, |el, blur| {
            el.child(
                img(ImageSource::from(blur))
                    .absolute()
                    .size_full()
                    .rounded(px(PICTURE_RADIUS))
                    .object_fit(ObjectFit::Fill),
            )
        })
        .when_some(poster, |el, poster| {
            el.child(
                img(ImageSource::from(poster))
                    .absolute()
                    .size_full()
                    .rounded(px(PICTURE_RADIUS))
                    .object_fit(ObjectFit::Contain),
            )
        })
        .when_some(
            state.frame.clone().filter(|_| lift.is_none()),
            |el, frame| {
                el.child(
                    img(ImageSource::Render(frame))
                        .absolute()
                        .size_full()
                        .rounded(px(PICTURE_RADIUS))
                        .object_fit(ObjectFit::Contain),
                )
            },
        )
        .when(theme.cell.is_some(), |el| {
            el.child(thumbnails::note(key, cx.entity_id()))
        })
        .when(hidden, |el| {
            el.child(spoiler_cover(key, media.spoiler.as_ref(), &theme))
        })
        .when(held, |el| el.child(view_cover(&theme)))
        .when(
            playable && state.error.is_none() && (!state.active || state.paused || state.loading),
            |el| el.child(big_play_button(state.loading)),
        )
        .when_some(state.error.as_ref().filter(|_| playable), |el, failure| {
            el.child(failure_cover(key, media, failure, (width, height), cx))
        })
        .when(playable && state.active, |el| {
            el.when(!phone, |el| el.child(controls(key, media, &state, cx)))
                .when(lift.is_none(), |el| el.child(paint_hook(media)))
        })
        .when_some(
            media.duration_ms.filter(|_| {
                !uploading && (!state.active || phone) && state.error.is_none() && width >= 120.
            }),
            |el, ms| el.child(length_note(ms)),
        )
        .when_some(media.upload, |el, progress| {
            el.child(upload_overlay(progress, &theme))
        });
    let external = media_cache::play_state(&media.source, cx);
    v_flex()
        .gap(px(4.))
        .items_start()
        .child(stage)
        .children(play_failure(external.as_ref(), &theme))
        .when(row, |el| {
            el.child(file_row(key, media, width.max(240.).min(max_width), cx))
        })
        .into_any_element()
}

/// Covers a video that does not play: what is wrong and what helps, or only a
/// round button on a small one. Clicks go to the video under it ([`press`]).
pub(super) fn failure_cover(
    key: &str,
    media: &MediaContent,
    failure: &VideoFailure,
    size: (f32, f32),
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let opening = matches!(
        media_cache::play_state(&media.source, cx),
        Some(PlayState::Opening)
    );
    let remedy = failure.remedy(media_cache::OPENS_OTHER_APPS);
    let words = fits_words(size);
    let sign = |size: f32, color: Hsla| {
        if opening {
            return Spinner::new()
                .size(px(size))
                .color(color)
                .into_any_element();
        }
        let glyph = match remedy {
            Some(Remedy::OtherPlayer) => Icon::External,
            Some(Remedy::TryAgain) => Icon::Reload,
            None => Icon::Warning,
        };
        icon(glyph, px(size)).color(color).into_any_element()
    };
    let (title, detail) = (
        failure.title(media_cache::OPENS_OTHER_APPS),
        failure.detail(),
    );
    let cover = v_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "video-failed-{key}"
        ))))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .p(px(12.))
        .gap(px(10.))
        .items_center()
        .justify_center()
        .bg(hsla(0., 0., 0., 0.6))
        .tooltip(move |_, cx| Tooltip::explained(title, detail.clone(), cx));
    if !words {
        return cover
            .child(
                h_flex()
                    .size(px(44.))
                    .flex_none()
                    .justify_center()
                    .rounded_full()
                    .bg(hsla(0., 0., 0., 0.55))
                    .child(sign(20., gpui::white())),
            )
            .into_any_element();
    }
    cover
        .child(
            div()
                .max_w_full()
                .text_center()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(ON_VIDEO)
                .child(title),
        )
        .children(remedy.map(|remedy| {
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
                .child(sign(16., theme.foreground))
                .child(if opening {
                    diddy_i18n::t!("Opening…")
                } else {
                    remedy.label()
                })
        }))
        .into_any_element()
}

/// The round play button in the middle of a video that is not playing (a
/// spinner while it loads). Clicks go to the video under it.
pub(super) fn big_play_button(loading: bool) -> AnyElement {
    div()
        .absolute()
        // Not where it would come after the picture, which is under the edge.
        .top_0()
        .left_0()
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
                .bg(hsla(0., 0., 0., 0.55))
                .text_color(gpui::white())
                .map(|el| {
                    if loading {
                        el.child(Spinner::new().size(px(20.)).color(gpui::white()))
                    } else {
                        el.child(icon(Icon::Play, px(20.)).filled(true).color(gpui::white()))
                    }
                }),
        )
        .into_any_element()
}

/// Tells the player how big it is painted and lets replaced frames go.
pub(super) fn paint_hook(media: &MediaContent) -> AnyElement {
    let source = media.source.clone();
    canvas(
        move |bounds, window, cx| {
            let scale = window.scale_factor();
            let size = (
                f32::from(bounds.size.width) * scale,
                f32::from(bounds.size.height) * scale,
            );
            video_player::painted(&source, size, window, cx);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// A round button of the controls bar.
fn control_button(id: String, glyph: Icon, tooltip: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Name(SharedString::from(id)))
        .size(px(28.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|el| el.bg(hsla(0., 0., 1., 0.16)))
        .tooltip(move |_, cx| Tooltip::text(tooltip, cx))
        .child(icon(glyph, px(16.)).filled(true).color(ON_VIDEO))
}

/// The bar at the bottom of a playing video: play/pause, the time, the
/// position bar, mute and the full-size view.
fn controls<V: EventEmitter<OpenViewer> + 'static>(
    key: &str,
    media: &MediaContent,
    state: &Shown,
    cx: &mut Context<V>,
) -> AnyElement {
    let open = media.clone();
    let fullscreen = control_button(
        format!("video-full-{key}"),
        Icon::Fullscreen,
        diddy_i18n::t!("Full size"),
    )
    .on_click(cx.listener(move |_, _, _, cx| {
        cx.stop_propagation();
        cx.emit(OpenViewer(open.clone()));
    }));
    playback_controls(
        key,
        media,
        state,
        Some(fullscreen.into_any_element()),
        px(PICTURE_RADIUS),
        cx,
    )
}

/// The bar itself. `corner` is how round the video under it is.
pub(super) fn playback_controls(
    key: &str,
    media: &MediaContent,
    state: &Shown,
    fullscreen: Option<AnyElement>,
    corner: gpui::Pixels,
    cx: &mut App,
) -> AnyElement {
    let muted = video_player::muted(cx);
    let toggle = media.clone();
    h_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "video-controls-{key}"
        ))))
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        // GPUI does not clip to the round corners of the video.
        .rounded_b(corner)
        .px_2()
        .pt_4()
        .pb_1()
        .gap_1()
        .items_center()
        .bg(gpui::linear_gradient(
            0.,
            gpui::linear_color_stop(hsla(0., 0., 0., 0.65), 0.),
            gpui::linear_color_stop(hsla(0., 0., 0., 0.), 1.),
        ))
        .text_color(ON_VIDEO)
        .cursor_default()
        // Clicks on the bar must not pause the video underneath.
        .occlude()
        .child(
            control_button(
                format!("video-play-{key}"),
                if state.paused {
                    Icon::Play
                } else {
                    Icon::Pause
                },
                play_label(true, state.paused),
            )
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                video_player::toggle(&toggle, cx)
            }),
        )
        .child(
            div()
                .flex_none()
                .text_size(fs(12.))
                .child(SharedString::from(audio_time(
                    state.position,
                    state.duration,
                ))),
        )
        .child(position_bar(media, state.fraction))
        .child(
            control_button(
                format!("video-mute-{key}"),
                if muted {
                    Icon::VolumeMute
                } else {
                    Icon::VolumeHigh
                },
                if muted {
                    diddy_i18n::t!("Unmute")
                } else {
                    diddy_i18n::t!("Mute")
                },
            )
            .on_click(|_, _, cx| {
                cx.stop_propagation();
                video_player::toggle_mute(cx)
            }),
        )
        .children(fullscreen)
        .into_any_element()
}

/// The position bar: a thin track filled up to the position, with a knob;
/// click or drag to seek. Used inline and in the full-size view.
pub(crate) fn position_bar(media: &MediaContent, fraction: f32) -> AnyElement {
    let fraction = fraction.clamp(0., 1.);
    div()
        .relative()
        .flex_1()
        .min_w(px(40.))
        .h(px(16.))
        .flex()
        .items_center()
        .cursor_pointer()
        .child(
            div()
                .relative()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(hsla(0., 0., 1., 0.3))
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(ON_VIDEO)
                        .w(gpui::relative(fraction)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(-4.))
                        .left(gpui::relative(fraction))
                        .ml(px(-6.))
                        .size(px(12.))
                        .rounded_full()
                        .bg(ON_VIDEO),
                ),
        )
        .child(scrub_area(media))
        .into_any_element()
}

/// Turns clicks and drags over the bar into seeking; the drag lives in
/// [`video_player`], so it survives the redraws that moving the pointer
/// causes.
fn scrub_area(media: &MediaContent) -> AnyElement {
    let media = media.clone();
    canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, cx| {
            watchers::note(Watched::VideoState, window, cx);
            let fraction_at = move |x: gpui::Pixels| {
                seek_fraction(x.into(), bounds.left().into(), bounds.size.width.into())
            };
            let down = media.source.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && bounds.contains(&event.position)
                {
                    video_player::begin_scrub(&down, fraction_at(event.position.x), cx);
                }
            });
            let moved = media.source.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    video_player::move_scrub(&moved, fraction_at(event.position.x), cx);
                }
            });
            let up = media.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    video_player::end_scrub(&up, fraction_at(event.position.x), cx);
                }
            });
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}
