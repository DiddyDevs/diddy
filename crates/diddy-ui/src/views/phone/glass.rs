//! The system's glass on a phone: under something Diddy draws, or as a button of its own that
//! gives way to the finger. What asks for it needs another look for where there is none.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Global, Hsla, NativeView, SharedString, Window, div, px};

use super::system_bar::glyph;
use crate::icons::Icon;
use crate::native::{Glass, GlassButton, native};
use crate::phone_model::TOUCH_TARGET;
use crate::theme::ActiveTheme as _;

type Press = Rc<dyn Fn(&mut Window, &mut App)>;

/// What the buttons do, by their names.
#[derive(Default)]
struct Presses(HashMap<&'static str, Press>);

impl Global for Presses {}

/// Glass to lay under something. `id` names the place on the screen, `None` for `radius` is as
/// round as it is high.
pub fn pane(
    id: &'static str,
    radius: Option<f32>,
    window: &mut Window,
    cx: &mut App,
) -> Option<NativeView> {
    let glass = Glass {
        radius,
        dark: cx.theme().dark,
        button: None,
    };
    (native(cx)?.glass)(id, &glass, window, cx)
}

/// A round button of glass, as large as a finger needs it.
pub struct Button {
    pub id: &'static str,
    pub icon: Icon,
    pub label: SharedString,
    pub tint: Option<Hsla>,
    pub enabled: bool,
    pub opacity: f32,
    pub dark: Option<bool>,
}

impl Button {
    pub fn new(id: &'static str, icon: Icon, label: impl Into<SharedString>) -> Self {
        Self {
            id,
            icon,
            label: label.into(),
            tint: None,
            enabled: true,
            opacity: 1.,
            dark: None,
        }
    }

    /// `None` where the system has no glass.
    pub fn render(
        self,
        window: &mut Window,
        cx: &mut App,
        press: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Option<AnyElement> {
        let show = native(cx)?.glass;
        let scale = window.scale_factor();
        let theme = cx.theme();
        let (dark, tint) = (
            self.dark.unwrap_or(theme.dark),
            self.tint.unwrap_or(theme.foreground),
        );
        let glass = Glass {
            radius: None,
            dark,
            button: Some(GlassButton {
                label: self.label,
                picture: glyph(self.icon.path(), 21., scale, cx)?,
                scale,
                tint,
                enabled: self.enabled,
                opacity: self.opacity,
            }),
        };
        let view = show(self.id, &glass, window, cx)?;
        let presses = cx.default_global::<Presses>();
        presses.0.insert(self.id, Rc::new(press));
        let button = div().flex_none().size(px(TOUCH_TARGET)).child(view);
        Some(button.into_any_element())
    }
}

/// A finger pressed the button with this name.
pub fn pressed(id: &'static str, cx: &mut App) {
    let press = cx
        .try_global::<Presses>()
        .and_then(|presses| presses.0.get(id).cloned());
    if let (Some(press), Some(window)) = (press, crate::main_window(cx)) {
        let _ = window.update(cx, |_, window, cx| {
            // Not while the root is being changed: what the button does may reach for it.
            window.defer(cx, move |window, cx| press(window, cx));
        });
    }
}
