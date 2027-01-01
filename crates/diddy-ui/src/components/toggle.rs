use gpui::{
    AnimationExt as _, App, ClickEvent, ElementId, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, SpringAnimation, Styled, Toggled, Window, div, prelude::*, px,
};

use super::{focus, motion};

use crate::native::{Haptic, haptic};
use crate::theme::ActiveTheme;

type ChangeHandler = Box<dyn Fn(bool, &mut Window, &mut App) + 'static>;

/// An on/off switch. The handler receives the new state; the owner stores it.
#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    /// What it switches, for a screen reader: nothing of it is drawn.
    label: SharedString,
    description: Option<SharedString>,
    checked: bool,
    disabled: bool,
    on_change: Option<ChangeHandler>,
}

impl Toggle {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            checked,
            disabled: false,
            on_change: None,
        }
    }

    /// What a screen reader adds after the name, such as the note under a row's title.
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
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
#[derive(Clone, Copy)]
struct Shape {
    track: (f32, f32),
    knob: f32,
}

const DESKTOP: Shape = Shape {
    track: (40., 24.),
    knob: 18.,
};
/// A compact track inside the phone touch target.
const PHONE: Shape = Shape {
    track: (44., 26.),
    knob: 22.,
};

impl Shape {
    fn margin(self) -> f32 {
        (self.track.1 - self.knob) / 2.
    }

    /// How far the knob is from the left edge of the track.
    fn knob_left(self, checked: bool) -> f32 {
        if checked {
            self.track.0 - self.knob - self.margin()
        } else {
            self.margin()
        }
    }
}

impl RenderOnce for Toggle {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let phone = crate::state::on_phone(cx);
        let shape = if phone { PHONE } else { DESKTOP };
        let theme = cx.theme();
        let checked = self.checked;
        let (track, track_hover, knob) = if checked {
            (
                if phone { theme.success } else { theme.primary },
                theme.primary_hover,
                if phone {
                    gpui::white()
                } else {
                    theme.primary_foreground
                },
            )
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
        let track = div()
            .relative()
            .flex_none()
            .w(px(shape.track.0))
            .h(px(shape.track.1))
            .rounded_full()
            .bg(track)
            .when(!phone && !self.disabled, |el| {
                el.hover(move |el| el.bg(track_hover))
            })
            .child(
                div()
                    .absolute()
                    .top(px(shape.margin()))
                    .size(px(shape.knob))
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
                        SpringAnimation::new(motion::SNAP).to(px(shape.knob_left(checked))),
                        |el, left| el.left(left),
                    ),
            );
        let control = div()
            .id(self.id)
            .role(Role::Switch)
            .aria_label(self.label)
            .aria_toggled(Toggled::from(checked))
            .when_some(self.description, |el, description| {
                el.aria_description(description)
            })
            .flex()
            .items_center()
            .flex_none()
            .w(px(shape.track.0))
            .when(phone, |el| el.min_h(px(crate::phone_model::TOUCH_TARGET)))
            .child(track);
        if self.disabled {
            return control.opacity(0.5);
        }
        focus::control(control, theme)
            .cursor_pointer()
            .when_some(self.on_change, |el, handler| {
                el.on_click(move |_: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    haptic(Haptic::Selection, cx);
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
        for shape in [DESKTOP, PHONE] {
            let right = shape.track.0 - shape.knob_left(true) - shape.knob;
            assert_eq!(shape.knob_left(false), right);
            assert!(shape.knob_left(true) > shape.knob_left(false));
        }
    }
}
