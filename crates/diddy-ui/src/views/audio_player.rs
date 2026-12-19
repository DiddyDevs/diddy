//! Players for audio files and voice messages in the timeline: play/pause,
//! position, seeking and the previous client's capsule with a waveform for
//! voice messages (1×, 1.5×, 2×).

use std::time::Duration;

use diddy_core::MediaContent;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, DispatchPhase, ElementId, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, SharedString, canvas, div, px,
};

use super::file_card::{CARD_RADIUS, CARD_WIDTH};
use crate::audio_model::{
    BAR_COUNT, audio_time, progress, rate_label, seek_fraction, voice_time, waveform_bars,
};
use crate::components::{Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_model::audio_badge;
use crate::theme::{ActiveTheme as _, Theme, font_size};
use crate::track_player::{self, Playback, Track};

/// Width of a voice message capsule, where there is room for it.
const VOICE_WIDTH: f32 = 300.;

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
fn scrub_area(track: &Track) -> AnyElement {
    let media = track.clone();
    canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, _| {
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
            h_flex()
                .id(ElementId::Name(SharedString::from(format!("voice-{key}"))))
                .w(px(VOICE_WIDTH.min(max_width)))
                .h(px(48.))
                .flex_none()
                .gap(px(10.))
                .pl(px(6.))
                .pr(px(14.))
                .rounded(px(24.))
                .bg(theme.surface_variant)
                .border_1()
                .border_color(theme.surface_variant_line)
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
                                    theme.surface_variant_line
                                })
                                .when(!played, |el| el.opacity(0.9))
                        }))
                        .when(seekable, |el| el.cursor_pointer().child(scrub_area(&track))),
                )
                .children(time.map(|time| {
                    div()
                        .flex_none()
                        .min_w(px(34.))
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(time))
                }))
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("rate-{key}"))))
                        .flex_none()
                        .min_w(px(34.))
                        .h(px(22.))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(11.))
                        .bg(theme.ghost_hover)
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .child(SharedString::from(rate_label(rate)))
                        .on_click(|_, _, cx| track_player::cycle_rate(cx)),
                ),
        )
        .children(error.map(|error| {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(SharedString::from(format!("Could not play: {error}")))
        }))
        .into_any_element()
}

/// An audio file, like the previous client's attachment card: badge, name
/// and download button, then a "Play" chip with the time and the volume on
/// one line, and the position bar under them.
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
    let header = super::media_message::file_header(key, media, audio_badge(media), cx);
    v_flex()
        .gap_1()
        .child(
            v_flex()
                .id(ElementId::Name(SharedString::from(format!("audio-{key}"))))
                .w(px(CARD_WIDTH.min(max_width)))
                .max_w_full()
                .rounded(px(CARD_RADIUS))
                .bg(theme.list_hover)
                .child(header)
                .child(
                    v_flex()
                        .px_3()
                        .pb_3()
                        .gap_3()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_2()
                                        .child(play_chip(key, &track, &state, &theme))
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(px(font_size::CAPTION))
                                                .child(SharedString::from(audio_time(
                                                    shown, duration,
                                                ))),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "mute-{key}"
                                        ))))
                                        .size(px(28.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .cursor_pointer()
                                        .hover(|el| el.bg(theme.ghost_hover))
                                        .child(icon(
                                            if muted || volume == 0. {
                                                Icon::VolumeMute
                                            } else {
                                                Icon::VolumeHigh
                                            },
                                            px(14.),
                                        ))
                                        .on_click(|_, _, cx| track_player::toggle_mute(cx)),
                                )
                                .child(volume_slider(
                                    key,
                                    slider_bar(px(48.).into(), volume_shown, &theme),
                                )),
                        )
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(16.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .child(slider_bar(gpui::relative(1.).into(), fraction, &theme))
                                .when(error.is_none(), |el| el.child(scrub_area(&track))),
                        ),
                ),
        )
        .children(error.map(|error| {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(SharedString::from(format!("Could not play: {error}")))
        }))
        .into_any_element()
}

/// The previous client's "Play" / "Pause" chip (a spinner while the file
/// loads).
fn play_chip(key: &str, media: &Track, state: &Playback, theme: &Theme) -> AnyElement {
    let playing = matches!(state, Playback::Active { paused: false, .. });
    let busy = matches!(state, Playback::Loading);
    let media = media.clone();
    let hover = theme.secondary_hover;
    h_flex()
        .id(ElementId::Name(SharedString::from(format!("play-{key}"))))
        .flex_none()
        .h(px(24.))
        .pl(px(10.))
        .pr(px(12.))
        .gap(px(6.))
        .rounded(px(8.))
        .bg(theme.secondary)
        .text_size(px(font_size::BODY))
        .font_weight(FontWeight::MEDIUM)
        .when(!busy, |el| {
            el.cursor_pointer().hover(move |style| style.bg(hover))
        })
        .when(busy, |el| el.opacity(0.6))
        .child(if busy {
            Spinner::new()
                .size(px(12.))
                .color(theme.foreground)
                .into_any_element()
        } else {
            icon(if playing { Icon::Pause } else { Icon::Play }, px(12.))
                .filled(true)
                .into_any_element()
        })
        .child(if playing { "Pause" } else { "Play" })
        .on_click(move |_, _, cx| track_player::toggle(&media, cx))
        .into_any_element()
}

/// A bar of the previous client's range inputs: an 8 px track, filled up to
/// `value` (0..1), with a round 14 px thumb there.
fn slider_bar(width: gpui::Length, value: f32, theme: &Theme) -> gpui::Div {
    let value = value.clamp(0., 1.);
    div()
        .relative()
        .w(width)
        .h(px(8.))
        .rounded_full()
        .bg(theme.secondary)
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(theme.foreground)
                .w(gpui::relative(value)),
        )
        .child(
            div()
                .absolute()
                .top(px(-3.))
                .left(gpui::relative(value))
                .ml(px(-7.))
                .size(px(14.))
                .rounded_full()
                .bg(theme.foreground)
                .border_1()
                .border_color(theme.secondary_line),
        )
}

/// The small volume bar; clicks set the volume.
fn volume_slider(key: &str, bar: gpui::Div) -> AnyElement {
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
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && bounds.contains(&event.position)
                        {
                            track_player::set_volume(
                                seek_fraction(
                                    event.position.x.into(),
                                    bounds.left().into(),
                                    bounds.size.width.into(),
                                ),
                                cx,
                            );
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
        .into_any_element()
}
