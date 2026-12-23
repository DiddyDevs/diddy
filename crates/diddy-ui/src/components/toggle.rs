use gpui::{
    AnimationExt as _, App, ClickEvent, ElementId, IntoElement, ParentElement, RenderOnce,
    SpringAnimation, Styled, Window, div, prelude::*, px,
};

use super::{focus, motion};

use crate::theme::ActiveTheme;

type ChangeHandler = Box<dyn Fn(bool, &mut Window, &mut App) + 'static>;

/// An on/off switch. The handler receives the new state; the owner stores it.
#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    checked: bool,
    disabled: bool,
    on_change: Option<ChangeHandler>,
}

impl Toggle {
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            disabled: false,
            on_change: None,
        }
    }

    /// Dimmed and ignores clicks.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Box::new(handler));
        self
    }
}

/// The switch: a track with a knob that slides to the side it stands on.
const TRACK: (f32, f32) = (40., 24.);
const KNOB: f32 = 18.;

/// How far the knob is from the left edge of the track.
fn knob_left(checked: bool) -> f32 {
    let margin = (TRACK.1 - KNOB) / 2.;
    if checked {
        TRACK.0 - KNOB - margin
    } else {
        margin
    }
}

impl RenderOnce for Toggle {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let checked = self.checked;
        let (track, track_hover, knob) = if checked {
            (theme.primary, theme.primary_hover, theme.primary_foreground)
        } else {
            (
                theme.foreground.opacity(0.22),
                theme.foreground.opacity(0.30),
                if theme.dark {
                    theme.foreground
                } else {
                    gpui::white()
                },
            )
        };
        let control = div()
            .id(self.id)
            .relative()
            .flex_none()
            .w(px(TRACK.0))
            .h(px(TRACK.1))
            .rounded_full()
            .bg(track)
            .child(
                div()
                    .absolute()
                    .top(px((TRACK.1 - KNOB) / 2.))
                    .size(px(KNOB))
                    .rounded_full()
                    .bg(knob)
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::black().opacity(0.2),
                        offset: gpui::point(px(0.), px(1.)),
                        blur_radius: px(2.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .with_spring(
                        "knob",
                        SpringAnimation::new(motion::SNAP).to(px(knob_left(checked))),
                        |el, left| el.left(left),
                    ),
            );
        if self.disabled {
            return control.opacity(0.5);
        }
        focus::control(control, theme)
            .cursor_pointer()
            .hover(move |el| el.bg(track_hover))
            .when_some(self.on_change, |el, handler| {
                el.on_click(move |_: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    handler(!checked, window, cx)
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_knob_keeps_the_same_margin_on_both_sides() {
        let right = TRACK.0 - knob_left(true) - KNOB;
        assert_eq!(knob_left(false), right);
        assert!(knob_left(true) > knob_left(false));
    }
}
