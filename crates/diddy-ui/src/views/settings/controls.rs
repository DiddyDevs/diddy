use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AccessibleAction, AnyElement, App, Background, DispatchPhase, Div, ElementId, Hsla,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Role, SharedString,
    Stateful, Window, canvas, div, linear_color_stop, linear_gradient, px, relative, rgb,
};

use super::kit::fs;
use crate::audio_model::seek_fraction;
use crate::components::{focus, h_flex};
use crate::custom_theme_model::{from_hsl, slider_fraction, slider_value};
use crate::theme::ActiveTheme as _;

/// Width of a slider's track.
const SLIDER_WIDTH: f32 = 180.;

/// A slider from `min` to `max` in steps of `step` with its value `label`
/// on the right. `name` says to a screen reader what it sets. `segments`
/// replace the plain track with gradients drawn side by side (the hue strip);
/// `None` draws the track filled up to the value.
#[allow(clippy::too_many_arguments)]
pub fn slider(
    cx: &mut App,
    window: &mut Window,
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    value: f32,
    (min, max, step): (f32, f32, f32),
    label: impl Into<SharedString>,
    segments: Option<Vec<Background>>,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let range = (min, max, step);
    let surface =
        surface(cx, window, id, name, value, range, segments, on_change).w(px(SLIDER_WIDTH));
    h_flex()
        .gap(px(12.))
        .child(surface)
        .child(
            div()
                .min_w(px(40.))
                .text_right()
                .text_size(fs(12.))
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .into_any_element()
}

/// The track and knob of a [`slider`] without its label, as wide as the caller
/// makes it: for places that are not a settings row.
#[allow(clippy::too_many_arguments)]
pub fn surface(
    cx: &mut App,
    window: &mut Window,
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    value: f32,
    (min, max, step): (f32, f32, f32),
    segments: Option<Vec<Background>>,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let dragging = window.use_keyed_state(id.clone(), cx, |_, _| false);
    let theme = cx.theme();
    let fraction = slider_fraction(value, min, max);
    let on_change = Rc::new(on_change);

    let track = match segments {
        Some(segments) => h_flex()
            .size_full()
            .rounded(px(2.))
            .overflow_hidden()
            .children(
                segments
                    .into_iter()
                    .map(|bg| div().h_full().flex_1().bg(bg)),
            )
            .into_any_element(),
        None => div()
            .size_full()
            .rounded(px(2.))
            .bg(theme.border)
            .child(
                div()
                    .h_full()
                    .w(relative(fraction))
                    .rounded(px(2.))
                    .bg(theme.primary),
            )
            .into_any_element(),
    };
    let thumb_size = 14.;
    let surface = div()
        .id(id)
        .relative()
        .h(px(28.))
        .rounded(crate::theme::radius::SMALL)
        .flex()
        .items_center()
        .cursor_pointer();
    let steps = [
        (AccessibleAction::Increment, "right"),
        (AccessibleAction::Decrement, "left"),
    ];
    let surface = steps.into_iter().fold(surface, |surface, (action, key)| {
        let on_change = on_change.clone();
        surface.on_a11y_action(action, move |_, window, cx| {
            if let Some(next) = nudged(key, value, (min, max, step)) {
                on_change(next, window, cx);
            }
        })
    });
    let surface = surface
        .role(Role::Slider)
        .aria_label(name)
        .aria_numeric_value(f64::from(value))
        .aria_min_numeric_value(f64::from(min))
        .aria_max_numeric_value(f64::from(max))
        .aria_numeric_value_step(f64::from(step));
    focus::control(surface, theme)
        .on_key_down({
            let on_change = on_change.clone();
            move |event, window, cx| {
                if let Some(next) = nudged(&event.keystroke.key, value, (min, max, step)) {
                    cx.stop_propagation();
                    on_change(next, window, cx);
                }
            }
        })
        .child(div().w_full().h(px(6.)).child(track))
        .child(
            div()
                .absolute()
                .top(px((28. - thumb_size) / 2.))
                .left(relative(fraction))
                .ml(px(-thumb_size * fraction))
                .size(px(thumb_size))
                .rounded_full()
                .bg(rgb(0xffffff))
                .border_2()
                .border_color(theme.primary),
        )
        .child(
            canvas(
                |bounds, _, _| bounds,
                move |bounds, _, window, _| {
                    let at = {
                        let on_change = on_change.clone();
                        move |x: Pixels, window: &mut Window, cx: &mut App| {
                            let fraction = seek_fraction(
                                x.into(),
                                bounds.left().into(),
                                bounds.size.width.into(),
                            );
                            on_change(slider_value(fraction, min, max, step), window, cx);
                        }
                    };
                    let (down_at, down_state) = (at.clone(), dragging.clone());
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && bounds.contains(&event.position)
                        {
                            down_state.update(cx, |dragging, _| *dragging = true);
                            down_at(event.position.x, window, cx);
                        }
                    });
                    let (move_at, move_state) = (at, dragging.clone());
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        // A drag goes on outside the track.
                        if phase == DispatchPhase::Bubble
                            && event.pressed_button == Some(MouseButton::Left)
                            && *move_state.read(cx)
                        {
                            move_at(event.position.x, window, cx);
                        }
                    });
                    let up_state = dragging;
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && *up_state.read(cx)
                        {
                            up_state.update(cx, |dragging, _| *dragging = false);
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
}

/// The value an arrow key, Home or End moves a slider to.
fn nudged(key: &str, value: f32, (min, max, step): (f32, f32, f32)) -> Option<f32> {
    let next = match key {
        "left" | "down" => value - step,
        "right" | "up" => value + step,
        "home" => min,
        "end" => max,
        _ => return None,
    };
    Some(next.clamp(min, max))
}

/// Gradient segments from `from` to `to` over `count` equal parts of the
/// track, drawn left to right.
pub fn gradient_segments(stops: &[u32]) -> Vec<Background> {
    stops
        .windows(2)
        .map(|pair| {
            linear_gradient(
                90.,
                linear_color_stop(Hsla::from(rgb(pair[0])), 0.),
                linear_color_stop(Hsla::from(rgb(pair[1])), 1.),
            )
        })
        .collect()
}

/// The six corners of the colour wheel, for the hue strip.
pub fn hue_segments() -> Vec<Background> {
    let stops: Vec<u32> = (0..=6).map(|i| from_hsl(i as f32 * 60., 1., 0.5)).collect();
    gradient_segments(&stops)
}

/// A colour well: the colour in hex and a swatch that opens its picker.
pub fn color_well(
    cx: &App,
    id: impl Into<ElementId>,
    color: u32,
    open: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .gap(px(8.))
        .child(
            div()
                .text_size(fs(12.))
                .font_family("monospace")
                .text_color(theme.muted_foreground)
                .child(format!("#{color:06X}")),
        )
        .child({
            let well = div()
                .id(id)
                .w(px(44.))
                .h(px(28.))
                .rounded(crate::theme::radius::SMALL)
                .cursor_pointer()
                .bg(rgb(color))
                .border_2()
                .border_color(if open {
                    theme.primary
                } else {
                    theme.surface_variant_line
                });
            focus::control(well, theme).on_click(move |_, window, cx| on_click(window, cx))
        })
        .into_any_element()
}

/// A labelled slider row of the colour picker.
pub fn picker_row(cx: &App, label: &'static str, slider: AnyElement) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .gap(px(12.))
        .child(
            div()
                .w(px(76.))
                .text_size(fs(12.))
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(slider)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_move_a_slider_within_its_ends() {
        let range = (0., 100., 5.);
        assert_eq!(nudged("left", 50., range), Some(45.));
        assert_eq!(nudged("right", 100., range), Some(100.));
        assert_eq!(nudged("home", 50., range), Some(0.));
        assert_eq!(nudged("end", 50., range), Some(100.));
        assert_eq!(nudged("a", 50., range), None);
    }
}
