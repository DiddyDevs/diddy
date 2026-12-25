use std::time::Duration;

use diddy_core::MediaContent;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, DispatchPhase, ElementId, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, TouchPhase, Window, canvas, div, px,
};

use super::file_card::{self, CARD_PADDING, CARD_WIDTH};
use super::media_message::{save_button, save_status, upload_bar};
use crate::audio_model::{
    BAR_COUNT, audio_time, progress, rate_label, seek_fraction, voice_time, waveform_bars,
};
use crate::components::finger::follow_finger;
use crate::components::{IconButton, IconButtonSize, Spinner, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_cache;
use crate::media_model::audio_badge;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs};
use crate::track_player::{self, Playback, Track};
use crate::watchers::{self, Watched};

/// Width of a voice message, where there is room for it.
const VOICE_WIDTH: f32 = 320.;

/// How long the track is as far as the message says; the decoded length wins
/// once the track plays.
fn known_duration(media: &MediaContent) -> Duration {
    Duration::from_millis(media.duration_ms.unwrap_or(0))
}

/// What the position bar shows: while it is dragged the pointer, else the track.
fn shown_fraction(track: &Track, state: &Playback, cx: &mut App) -> f32 {
    if let Some(fraction) = track_player::scrubbing(&track.key, cx) {
        return fraction;
    }
    match state {
        Playback::Active {
            position, duration, ..
        } => progress(*position, *duration),
        _ => 0.,
    }
}

/// The area over a bar that takes clicks and drags and turns them into
/// seeking. The drag state lives in [`track_player`], so it survives the
/// redraws that moving the pointer causes.
/// Without `fingers` a finger only taps it: one that moves scrolls the messages.
fn scrub_area(track: &Track, fingers: bool) -> AnyElement {
    let media = track.clone();
    canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, cx| {
            watchers::note(Watched::Track, window, cx);
            let touched = media.clone();
            let key = format!("scrub {:?}", media.key);
            let drag = move |phase, position: Point<Pixels>, _: &mut Window, cx: &mut App| {
                let fraction = seek_fraction(
                    position.x.into(),
                    bounds.left().into(),
                    bounds.size.width.into(),
                );
                match phase {
                    TouchPhase::Started => track_player::begin_scrub(&touched.key, fraction, cx),
                    TouchPhase::Moved => track_player::move_scrub(&touched.key, fraction, cx),
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        track_player::end_scrub(&touched, fraction, cx)
                    }
                }
            };
            if fingers {
                follow_finger(key, bounds, window, drag);
            }
            let down = media.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && bounds.contains(&event.position)
                {
                    let fraction = seek_fraction(
                        event.position.x.into(),
                        bounds.left().into(),
                        bounds.size.width.into(),
                    );
                    track_player::begin_scrub(&down.key, fraction, cx);
                }
            });
            let moved = media.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    let fraction = seek_fraction(
                        event.position.x.into(),
                        bounds.left().into(),
                        bounds.size.width.into(),
                    );
                    track_player::move_scrub(&moved.key, fraction, cx);
                }
            });
            let up = media.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    let fraction = seek_fraction(
                        event.position.x.into(),
                        bounds.left().into(),
                        bounds.size.width.into(),
                    );
                    track_player::end_scrub(&up, fraction, cx);
                }
            });
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// The round play/pause button (or a spinner while the file loads).
fn play_button(key: &str, media: &Track, state: &Playback, size: f32, theme: &Theme) -> AnyElement {
    let playing = matches!(state, Playback::Active { paused: false, .. });
    let busy = matches!(state, Playback::Loading);
    let media = media.clone();
    div()
        .id(ElementId::Name(SharedString::from(format!("play-{key}"))))
        .size(px(size))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.primary)
        .text_color(theme.primary_foreground)
        .when(!busy, |el| {
            let hover = theme.primary_hover;
            el.cursor_pointer().hover(move |style| style.bg(hover))
        })
        .when(busy, |el| el.opacity(0.6))
        .tooltip(move |_, cx| {
            Tooltip::text(
                if playing {
                    diddy_i18n::t!("Pause")
                } else {
                    diddy_i18n::t!("Play")
                },
                cx,
            )
        })
        .child(if busy {
            Spinner::new()
                .size(px(16.))
                .color(theme.primary_foreground)
                .into_any_element()
        } else {
            icon(if playing { Icon::Pause } else { Icon::Play }, px(16.))
                .filled(true)
                .into_any_element()
        })
        .on_click(move |_, _, cx| track_player::toggle(&media, cx))
        .into_any_element()
}

/// A voice message: round play button, waveform to click or drag, time, speed.
pub(super) fn render_voice(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let track = Track::media(media);
    let state = track_player::playback(&track.key, cx);
    let rate = track_player::rate(cx);
    let waveform = media
        .voice
        .as_ref()
        .map(|voice| voice.waveform.as_slice())
        .unwrap_or_default();
    let bars = waveform_bars(waveform, BAR_COUNT);
    let fraction = shown_fraction(&track, &state, cx);
    let duration = match &state {
        Playback::Active { duration, .. } => *duration,
        _ => known_duration(media),
    };
    let (position, started) = match &state {
        Playback::Active { position, .. } => (*position, true),
        _ => (Duration::ZERO, false),
    };
    let time = match &state {
        Playback::Failed(_) => None,
        _ => Some(voice_time(position, duration, started)),
    };
    let failed = matches!(state, Playback::Failed(_));
    let error = match &state {
        Playback::Failed(error) => Some(error.clone()),
        _ => None,
    };
    let seekable = !failed;
    let height = 28.;
    v_flex()
        .gap_1()
        .child(
            file_card::shell(&theme)
                .id(ElementId::Name(SharedString::from(format!("voice-{key}"))))
                .flex_row()
                .items_center()
                .w(px(VOICE_WIDTH.min(max_width)))
                .flex_none()
                .gap(px(10.))
                .py(px(8.))
                .px(px(CARD_PADDING - 2.))
                .child(play_button(key, &track, &state, 36., &theme))
                .child(
                    h_flex()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(px(height))
                        .justify_between()
                        .gap(px(2.))
                        .children(bars.iter().enumerate().map(|(index, bar)| {
                            let played = (index as f32 + 0.5) / bars.len() as f32 <= fraction;
                            div()
                                .flex_1()
                                .max_w(px(2.))
                                .min_w(px(1.))
                                .h(px((height * bar).max(3.)))
                                .rounded_full()
                                .bg(if played {
                                    theme.primary
                                } else {
                                    theme.foreground.opacity(0.28)
                                })
                        }))
                        .when(seekable, |el| {
                            el.cursor_pointer().child(scrub_area(&track, false))
                        }),
                )
                .children(time.map(|time| {
                    div()
                        .flex_none()
                        .min_w(fs(34.))
                        .text_size(fs(13.))
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(time))
                }))
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("rate-{key}"))))
                        .flex_none()
                        .min_w(fs(36.))
                        .h(fs(24.))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(theme.foreground.opacity(0.08))
                        .text_size(fs(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|el| el.bg(theme.foreground.opacity(0.14)))
                        .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Playback speed"), cx))
                        .child(SharedString::from(rate_label(rate)))
                        .on_click(|_, _, cx| track_player::cycle_rate(cx)),
                ),
        )
        .children(error.map(|error| {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(SharedString::from(diddy_i18n::t!(
                    "Could not play: {{error}}",
                    error = error
                )))
        }))
        .into_any_element()
}

pub(super) fn render_audio(
    key: &str,
    media: &MediaContent,
    max_width: f32,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let track = Track::media(media);
    let state = track_player::playback(&track.key, cx);
    let (volume, muted) = track_player::volume(cx);
    let fraction = shown_fraction(&track, &state, cx);
    let duration = match &state {
        Playback::Active { duration, .. } => *duration,
        _ => known_duration(media),
    };
    let position = match &state {
        Playback::Active { position, .. } => *position,
        _ => Duration::ZERO,
    };
    let shown = if let Some(f) = track_player::scrubbing(&track.key, cx) {
        crate::audio_model::at_fraction(f, duration)
    } else {
        position
    };
    let error = match &state {
        Playback::Failed(error) => Some(error.clone()),
        _ => None,
    };
    let volume_shown = if muted { 0. } else { volume };
    let saved = media_cache::save_state(&media.source, cx);
    let (detail, color) = match save_status(media, &saved, &theme) {
        Some(status) => status,
        // The length is beside the bar already.
        None => (
            media.size.map(diddy_core::format_size).unwrap_or_default(),
            theme.muted_foreground,
        ),
    };
    let detail = match detail {
        detail if detail.is_empty() => audio_badge(media),
        detail if media.upload.is_none() && saved.is_none() => {
            format!("{} · {detail}", audio_badge(media))
        }
        detail => detail,
    };
    v_flex()
        .gap_1()
        .child(
            file_card::shell(&theme)
                .id(ElementId::Name(SharedString::from(format!("audio-{key}"))))
                .w(px(CARD_WIDTH.min(max_width)))
                .p(px(CARD_PADDING - 2.))
                .gap(px(8.))
                .child(
                    h_flex()
                        .gap(px(12.))
                        .child(play_button(key, &track, &state, 40., &theme))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(file_card::name_line(&media.filename))
                                .child(file_card::detail(detail, color)),
                        )
                        .child(save_button(key, media, &saved)),
                )
                .children(media.upload.map(|progress| upload_bar(progress, &theme)))
                .child(
                    h_flex()
                        .gap(px(8.))
                        // The knobs stay inside at both ends.
                        .px(px(6.))
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_w_0()
                                .h(px(16.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .child(slider_bar(gpui::relative(1.).into(), fraction, &theme))
                                .when(error.is_none(), |el| el.child(scrub_area(&track, true))),
                        )
                        .child(
                            div()
                                .flex_none()
                                .pl(px(4.))
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(SharedString::from(audio_time(shown, duration))),
                        )
                        .child(
                            IconButton::new(
                                ElementId::Name(SharedString::from(format!("mute-{key}"))),
                                if muted || volume == 0. {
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
                            .size(IconButtonSize::Small)
                            .on_click(|_, _, cx| track_player::toggle_mute(cx)),
                        )
                        .child(volume_slider(
                            key,
                            slider_bar(px(48.).into(), volume_shown, &theme),
                        )),
                ),
        )
        .children(error.map(|error| {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(SharedString::from(diddy_i18n::t!(
                    "Could not play: {{error}}",
                    error = error
                )))
        }))
        .into_any_element()
}

fn slider_bar(width: gpui::Length, value: f32, theme: &Theme) -> gpui::Div {
    let value = value.clamp(0., 1.);
    div()
        .relative()
        .w(width)
        .h(px(4.))
        .rounded_full()
        .bg(theme.foreground.opacity(0.18))
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(theme.primary)
                .w(gpui::relative(value)),
        )
        .child(
            div()
                .absolute()
                .top(px(-4.))
                .left(gpui::relative(value))
                .ml(px(-6.))
                .size(px(12.))
                .rounded_full()
                .bg(theme.primary),
        )
}

/// The small volume bar; clicks set the volume.
fn volume_slider(key: &str, bar: gpui::Div) -> AnyElement {
    let finger = SharedString::from(format!("volume-{key}"));
    div()
        .id(ElementId::Name(SharedString::from(format!("volume-{key}"))))
        .relative()
        .flex_none()
        .h(px(16.))
        .flex()
        .items_center()
        .cursor_pointer()
        .child(bar)
        .child(
            canvas(
                |bounds, _, _| bounds,
                move |bounds, _, window, _| {
                    let set = move |x: Pixels, cx: &mut App| {
                        let (left, width) = (bounds.left().into(), bounds.size.width.into());
                        track_player::set_volume(seek_fraction(x.into(), left, width), cx);
                    };
                    follow_finger(finger.clone(), bounds, window, move |_, at, _, cx| {
                        set(at.x, cx)
                    });
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && bounds.contains(&event.position)
                        {
                            set(event.position.x, cx);
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
        .into_any_element()
}
