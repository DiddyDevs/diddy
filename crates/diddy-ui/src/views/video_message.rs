//! A video in the timeline: its poster with a play button, then the video
//! itself with play/pause, the position bar, mute and the full-size view.
//! Videos Diddy cannot play itself (another codec or container) say so and
//! offer the system's video player instead.

use std::time::Duration;

use diddy_core::MediaContent;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, DispatchPhase, ElementId, EntityId, EventEmitter, Hsla, ImageSource,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, SharedString, canvas,
    div, hsla, px,
};

use super::media_message::{
    OpenViewer, file_row, held_back, play_failure, spoiler_cover, upload_overlay, view_cover,
};
use crate::audio_model::{at_fraction, audio_time, progress, seek_fraction};
use crate::components::{Button, Spinner, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_budget;
use crate::media_cache::{self, PlayState};
use crate::media_model::{PICTURE_RADIUS, fit_within, inline_box, view_key};
use crate::theme::{ActiveTheme as _, fs, img};
use crate::video_model::play_label;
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
    pub error: Option<String>,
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

/// The video of a message, its error if it could not play, and the file row.
pub(super) fn render_video<V: EventEmitter<OpenViewer> + 'static>(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (width, height) = fit_within(inline_box(media), (max_width, f32::MAX));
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
        .bg(if state.active {
            hsla(0., 0., 0., 1.)
        } else {
            theme.list_hover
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
            let media = owned.clone();
            el.cursor_pointer()
                .on_click(move |_, _, cx| video_player::toggle(&media, cx))
        })
        .when_some(blur, |el, blur| {
            el.child(
                img(ImageSource::from(blur))
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        })
        .when_some(poster, |el, poster| {
            el.child(
                img(ImageSource::from(poster))
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
        })
        .when_some(state.frame.clone(), |el, frame| {
            el.child(
                img(ImageSource::Render(frame))
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
        })
        .when(theme.cell.is_some(), |el| {
            el.child(thumbnails::note(key, cx.entity_id()))
        })
        .when(hidden, |el| {
            el.child(spoiler_cover(key, media.spoiler.as_ref(), &theme))
        })
        .when(held, |el| el.child(view_cover(&theme)))
        .when(
            playable && (!state.active || state.paused || state.loading),
            |el| el.child(big_play_button(state.loading)),
        )
        .when(playable && state.active, |el| {
            el.child(controls(key, media, &state, cx))
                .child(paint_hook(media))
        })
        .when_some(media.upload, |el, progress| {
            el.child(upload_overlay(progress, &theme))
        });
    let external = media_cache::play_state(&media.source, cx);
    let opening = matches!(external, Some(PlayState::Opening));
    v_flex()
        .gap(px(4.))
        .items_start()
        .child(stage)
        .when_some(state.error.clone(), |el, error| {
            let media = media.clone();
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(SharedString::from(diddy_i18n::t!(
                        "Could not play: {{error}}",
                        error = error
                    ))),
            )
            .child(
                Button::new(
                    ElementId::Name(SharedString::from(format!("play-outside-{key}"))),
                    if opening {
                        diddy_i18n::t!("Opening…")
                    } else {
                        diddy_i18n::t!("Play in your video player")
                    },
                )
                .disabled(opening)
                .on_click(move |_, _, cx| media_cache::play_externally(&media, cx)),
            )
        })
        .children(play_failure(external.as_ref(), &theme))
        .child(file_row(key, media, width.max(240.).min(max_width), cx))
        .into_any_element()
}

/// The round play button in the middle of a video that is not playing (a
/// spinner while it loads). Clicks go to the video under it.
pub(super) fn big_play_button(loading: bool) -> AnyElement {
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
    playback_controls(key, media, state, Some(fullscreen.into_any_element()), cx)
}

pub(super) fn playback_controls(
    key: &str,
    media: &MediaContent,
    state: &Shown,
    fullscreen: Option<AnyElement>,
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
            watchers::note(Watched::Video, window, cx);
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
