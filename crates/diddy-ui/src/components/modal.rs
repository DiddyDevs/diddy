//! Dialogs centred over a dimmed backdrop, as the previous client's sheets
//! and alerts (`components/sheet/Sheet.css.ts`).

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, IntoElement, ParentElement, Pixels,
    RenderOnce, SharedString, Stateful, Styled, Window, div, hsla, prelude::*, px, rems,
};

use super::{Button, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme, Theme, font_size, radius};

/// Width of an [`Alert`].
const ALERT_WIDTH: Pixels = px(320.);

type CloseHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A button of a [`Modal`]'s footer, which makes it a pill: a [`Button`] or
/// one of the settings kit.
pub trait FooterButton {
    fn into_pill(self) -> AnyElement;
}

impl FooterButton for Button {
    fn into_pill(self) -> AnyElement {
        self.in_sheet().into_any_element()
    }
}

impl FooterButton for Stateful<Div> {
    fn into_pill(self) -> AnyElement {
        self.rounded_full().into_any_element()
    }
}

/// A sheet: a header with the title and a round close button, the body and a
/// row of pill buttons.
///
/// Fills its parent, which must be the positioned root of the window, so it
/// is meant to be the last child of the view that owns the dialog. The
/// backdrop swallows mouse input; closing is left to the buttons so a stray
/// click cannot dismiss a dialog that shows a one-time secret.
#[derive(IntoElement)]
pub struct Modal {
    id: ElementId,
    title: SharedString,
    width: Pixels,
    body: Vec<AnyElement>,
    footer: Vec<AnyElement>,
    on_close: Option<CloseHandler>,
}

impl Modal {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            width: px(440.),
            body: Vec::new(),
            footer: Vec::new(),
            on_close: None,
        }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    /// Buttons, right-aligned below the body.
    pub fn footer(mut self, button: impl FooterButton) -> Self {
        self.footer.push(button.into_pill());
        self
    }

    /// Shows the round close button in the header. Leave it out for a dialog
    /// that must be answered with one of its buttons.
    pub fn on_close(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Box::new(handler));
        self
    }
}

impl ParentElement for Modal {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements);
    }
}

impl RenderOnce for Modal {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        let header = h_flex()
            .flex_none()
            .min_h(px(52.))
            .pt(px(12.))
            .pb(px(8.))
            .pl(px(20.))
            .pr(px(12.))
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems_of(font_size::HEADLINE))
                    .line_height(rems_of(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title),
            )
            .children(self.on_close.map(|on_close| close_button(&theme, on_close)));
        let footer = (!self.footer.is_empty()).then(|| {
            h_flex()
                .flex_wrap()
                .justify_end()
                .gap(px(8.))
                .pt(px(8.))
                .children(self.footer)
        });
        backdrop(self.id, &theme).child(
            surface(&theme).w(self.width).child(header).child(
                v_flex()
                    .min_w_0()
                    .gap(px(16.))
                    .pt(px(8.))
                    .px(px(20.))
                    .pb(px(20.))
                    .child(v_flex().gap_3().text_sm().children(self.body))
                    .children(footer),
            ),
        )
    }
}

/// A narrow confirmation, as a macOS alert: the app logo, a title, a line of
/// text and full-width buttons below each other.
///
/// Children are extra content between the text and the buttons, such as a
/// warning or an input. Placed like a [`Modal`].
#[derive(IntoElement)]
pub struct Alert {
    id: ElementId,
    title: SharedString,
    text: Option<SharedString>,
    content: Vec<AnyElement>,
    buttons: Vec<Button>,
}

impl Alert {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            text: None,
            content: Vec::new(),
            buttons: Vec::new(),
        }
    }

    /// The centred explanation under the title.
    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Adds a button below the earlier ones, so the main action comes first
    /// and "Cancel" last. Its variant says what it is: [`Button::primary`],
    /// [`Button::danger`] for destroying something, [`Button::secondary`]
    /// for the plain way out.
    pub fn button(mut self, button: Button) -> Self {
        self.buttons.push(button);
        self
    }
}

impl ParentElement for Alert {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.content.extend(elements);
    }
}

impl RenderOnce for Alert {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content = (!self.content.is_empty()).then(|| {
            v_flex()
                .gap_2()
                .text_sm()
                .text_left()
                .children(self.content)
        });
        backdrop(self.id, &theme).child(
            surface(&theme)
                .w(ALERT_WIDTH)
                .gap(px(12.))
                .pt(px(24.))
                .px(px(20.))
                .pb(px(20.))
                .text_center()
                .child(
                    h_flex()
                        .flex_none()
                        .justify_center()
                        .child(crate::theme::img(crate::assets::APP_ICON).size(px(64.))),
                )
                .child(
                    div()
                        .text_size(rems_of(font_size::CALLOUT))
                        .line_height(rems_of(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.title),
                )
                .children(self.text.map(|text| {
                    div()
                        .text_size(rems_of(font_size::BODY))
                        .line_height(rems_of(18.))
                        .text_color(theme.foreground.opacity(0.75))
                        .child(text)
                }))
                .children(content)
                .child(
                    v_flex()
                        .gap(px(8.))
                        .pt(px(8.))
                        .children(self.buttons.into_iter().map(Button::in_sheet)),
                ),
        )
    }
}

/// A size of the previous client's type scale, following the text size
/// setting.
fn rems_of(pixels_at_default: f32) -> gpui::Rems {
    rems(pixels_at_default / 16.)
}

/// The dimmed window behind a dialog. The previous client also blurs it,
/// which GPUI cannot.
fn backdrop(id: ElementId, theme: &Theme) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(hsla(0., 0., 0., if theme.dark { 0.55 } else { 0.3 }))
        .occlude()
}

/// The rounded card of a sheet or alert. Opaque like the menus: the previous
/// client's translucent material needs a blur behind it.
fn surface(theme: &Theme) -> Div {
    v_flex()
        .max_w_full()
        .max_h_full()
        .rounded(radius::SHEET)
        .border_1()
        .border_color(theme.border)
        .bg(theme.menu)
        .text_color(theme.foreground)
        .shadow(theme.shadow_3())
}

fn close_button(theme: &Theme, on_close: CloseHandler) -> impl IntoElement + use<> {
    let hover = theme.foreground.opacity(0.14);
    div()
        .id("sheet-close")
        .flex_none()
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme.list_hover)
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .child(icon(Icon::Cross, px(14.)))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_close(event, window, cx)
        })
}
