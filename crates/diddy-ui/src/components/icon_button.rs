use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, Hsla, IntoElement, ParentElement as _, RenderOnce,
    Role, SharedString, Window, div, prelude::*, px,
};

use super::press::rounded_press_mark;
use super::{Tooltip, focus, icon};
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::theme::{ActiveTheme as _, radius};
use crate::views::phone;

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// How large an [`IconButton`] is: the box one can hit and the icon in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IconButtonSize {
    /// 24 px, inside a row or a chip.
    Small,
    /// 32 px, in headers and bars.
    #[default]
    Medium,
    /// 40 px, for the few main actions of a bar.
    Large,
    /// The way back in the bar of a phone, over all of its height and the margin before it.
    Back,
}

/// Of the way back, from the edge of the screen on.
const BACK_WIDTH: f32 = 50.;

impl IconButtonSize {
    /// Box and icon.
    const fn metrics(self) -> (f32, f32) {
        match self {
            Self::Small => (24., 16.),
            Self::Medium => (32., 20.),
            Self::Large => (40., 24.),
            Self::Back => (BACK_WIDTH, 24.),
        }
    }
}

/// A button that is only an icon. It always says in a tooltip what it does.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    glyph: Icon,
    label: SharedString,
    size: IconButtonSize,
    active: bool,
    disabled: bool,
    danger: bool,
    round: bool,
    tint: Option<Hsla>,
    badge: Option<AnyElement>,
    hover_group: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl IconButton {
    /// `label` is what it does, for the tooltip.
    pub fn new(id: impl Into<ElementId>, glyph: Icon, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            glyph,
            label: label.into(),
            size: IconButtonSize::default(),
            active: false,
            disabled: false,
            danger: false,
            round: false,
            tint: None,
            badge: None,
            hover_group: None,
            on_click: None,
        }
    }

    pub fn size(mut self, size: IconButtonSize) -> Self {
        self.size = size;
        self
    }

    /// What it opens is open: a quiet fill and the filled icon.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Turns red under the pointer, for removing something.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// A circle instead of a rounded square.
    pub fn round(mut self) -> Self {
        self.round = true;
        self
    }

    /// In a colour of its own, and filled: what it stands for goes on.
    pub fn tint(mut self, tint: Option<Hsla>) -> Self {
        self.tint = tint;
        self
    }

    /// Something small at the top right corner, such as an unread badge.
    pub fn badge(mut self, badge: Option<impl IntoElement>) -> Self {
        self.badge = badge.map(IntoElement::into_any_element);
        self
    }

    /// Keep the button in the tab order and reveal it on focus or group hover.
    pub(crate) fn show_on_hover(mut self, group: SharedString) -> Self {
        self.hover_group = Some(group);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let on_phone = crate::state::on_phone(cx);
        let (side, glyph) = match self.size {
            // Small ones sit in rows that have no room for more.
            IconButtonSize::Medium | IconButtonSize::Large if on_phone => (TOUCH_TARGET, 22.),
            size => size.metrics(),
        };
        let rest = theme
            .foreground
            .opacity(if self.active || self.size == IconButtonSize::Back {
                1.
            } else {
                0.72
            });
        let (hover_fill, hover_text) = if self.danger {
            (theme.danger.opacity(0.14), theme.danger)
        } else {
            (theme.ghost_hover, theme.foreground)
        };
        let pressed = theme.ghost_active;
        let back = self.size == IconButtonSize::Back;
        let label = self.label;
        let button = div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(label.clone())
            .relative()
            .flex_none()
            .size(px(side))
            .when(back, |el| {
                el.h(px(phone::BAR))
                    .ml(px(-phone::BAR_MARGIN))
                    .child(phone::back_button_area())
            })
            .flex()
            .items_center()
            .justify_center()
            .map(|el| {
                if self.round || on_phone {
                    el.rounded_full()
                } else {
                    el.rounded(radius::SMALL)
                }
            })
            .text_color(self.tint.unwrap_or(rest))
            .when(self.active, |el| el.bg(theme.list_active))
            // A finger does not hover, and a long press is for menus.
            .when(!on_phone, |el| {
                el.tooltip(move |_, cx| Tooltip::text(label.clone(), cx))
            })
            .when(on_phone && !back, |el| {
                el.child(rounded_press_mark(px(side / 2.), theme.ghost_active))
            })
            .child(icon(self.glyph, px(glyph)).filled(self.active || self.tint.is_some()))
            .children(
                self.badge
                    .map(|badge| div().absolute().top(px(-4.)).right(px(-4.)).child(badge)),
            );
        if self.disabled {
            return button.opacity(0.4);
        }
        focus::control(button, theme)
            .when_some(self.hover_group, |el, group| {
                el.opacity(0.)
                    .group_hover(group, |el| el.opacity(1.))
                    .focus(|el| el.opacity(1.))
            })
            .cursor_pointer()
            .hover(move |el| el.bg(hover_fill).text_color(hover_text))
            .when(!back, |el| el.active(move |el| el.bg(pressed)))
            .when_some(self.on_click, |el, handler| {
                el.on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    handler(event, window, cx)
                })
            })
    }
}
