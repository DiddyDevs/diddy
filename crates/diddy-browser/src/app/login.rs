//! The pages before the rooms: signing in and the notes about the tab and the
//! session, laid out like the desktop client's sign-in page.

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Div, Entity, Focusable as _, FontWeight, Hsla, MouseButton,
    SharedString, canvas, div, fill, point, px, size, svg,
};

use super::Diddy;
use crate::assets::LOGO_MARK;
use crate::browser;
use crate::components::{Button, FieldFrame, IconButton, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rules::flow::Event;
use crate::rules::login::{Field, Problem};
use crate::theme::{ActiveTheme as _, fs, radius};

const CARD_WIDTH: f32 = 400.;
const DOT_SPACING: f32 = 40.;
const DOT_RADIUS: f32 = 2.;

/// A card on the dotted background, under Diddy's mark.
fn page(cx: &Context<Diddy>, title: &str, content: Div) -> AnyElement {
    let theme = cx.theme();
    let card = v_flex()
        .w(px(CARD_WIDTH))
        .max_w_full()
        .gap(px(20.))
        .p(px(28.))
        .rounded(radius::CARD_AUTH)
        .bg(theme.background)
        .border_1()
        .border_color(theme.card_line)
        .shadow(theme.shadow_2())
        .child(
            v_flex().items_center().gap(px(12.)).child(logo(56.)).child(
                div()
                    .text_size(fs(22.))
                    .line_height(fs(28.))
                    .text_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_owned()),
            ),
        )
        .child(content);
    let footer = h_flex()
        .flex_wrap()
        .justify_center()
        .gap_x(px(12.))
        .text_size(fs(12.))
        .text_color(theme.muted_foreground)
        .child(diddy_i18n::t!("Pure Rust. Blazing Fast. No Rug."))
        .child(format!("v{}", env!("CARGO_PKG_VERSION")))
        .child(diddy_i18n::t!("Powered by Matrix"));
    div()
        .relative()
        .size_full()
        .bg(theme.window)
        .child(dots(theme.window_dot))
        .child(
            v_flex()
                .id("page-scroll")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .flex_none()
                        .my_auto()
                        .w_full()
                        .items_center()
                        .gap(px(12.))
                        .p(px(16.))
                        .child(card)
                        .child(footer),
                ),
        )
        .into_any_element()
}

pub(super) fn logo(diameter: f32) -> Div {
    div()
        .flex_none()
        .size(px(diameter))
        .rounded_full()
        .bg(gpui::rgb(0x00f0_439c))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(LOGO_MARK)
                .size(px(diameter * 0.57))
                .text_color(gpui::rgb(0x00ff_ffff)),
        )
}

fn dots(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let along = |extent: f32| {
                (0_u16..)
                    .map(|ix| DOT_SPACING / 2. + f32::from(ix) * DOT_SPACING)
                    .take_while(move |centre| centre - DOT_RADIUS < extent)
            };
            let side = px(2. * DOT_RADIUS);
            for y in along(f32::from(bounds.size.height)) {
                for x in along(f32::from(bounds.size.width)) {
                    let origin = bounds.origin + point(px(x - DOT_RADIUS), px(y - DOT_RADIUS));
                    window.paint_quad(
                        fill(Bounds::new(origin, size(side, side)), color)
                            .corner_radii(px(DOT_RADIUS)),
                    );
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

pub(super) fn problem_line(cx: &Context<Diddy>, message: impl Into<SharedString>) -> Div {
    let theme = cx.theme();
    h_flex()
        .items_start()
        .gap(px(6.))
        .text_size(fs(13.))
        .line_height(fs(18.))
        .text_color(theme.danger)
        .child(
            h_flex()
                .flex_none()
                .h(fs(18.))
                .child(icon(Icon::Warning, px(14.)).color(theme.danger)),
        )
        .child(div().flex_1().min_w_0().child(message.into()))
}

/// The box around a single-line field.
pub(super) fn input_row(
    cx: &Context<Diddy>,
    input: &Entity<TextInput>,
    trailing: Option<AnyElement>,
    invalid: bool,
) -> FieldFrame {
    let theme = cx.theme();
    let focused = input.clone();
    let mut row = h_flex()
        .min_h(fs(44.))
        .rounded(radius::CONTROL)
        .bg(theme.input_background)
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(12.))
                .cursor_text()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.focus(&focused.focus_handle(cx), cx);
                })
                .child(input.clone()),
        );
    if let Some(trailing) = trailing {
        row = row.child(h_flex().flex_none().pr(px(6.)).child(trailing));
    }
    FieldFrame::new(input.clone(), row).invalid(invalid)
}

fn note(cx: &Context<Diddy>, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(fs(13.))
        .line_height(fs(19.))
        .text_center()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

impl Diddy {
    pub(super) fn login_page(
        &self,
        notice: Option<String>,
        problem: Option<Problem>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let at = |field: Field| {
            problem
                .as_ref()
                .filter(|problem| problem.field == field)
                .map(|problem| problem.message.clone())
        };
        let field = |cx: &Context<Self>,
                     label: &'static str,
                     input: &Entity<TextInput>,
                     trailing: Option<AnyElement>,
                     wrong: Option<String>| {
            v_flex()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(fs(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(input_row(cx, input, trailing, wrong.is_some()))
                .children(wrong.map(|wrong| problem_line(cx, wrong)))
        };
        let masked = self.inputs.password.read(cx).is_masked();
        let eye = IconButton::new(
            "show-password",
            if masked { Icon::Eye } else { Icon::EyeBlind },
            if masked {
                diddy_i18n::t!("Show password")
            } else {
                diddy_i18n::t!("Hide password")
            },
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.inputs
                .password
                .update(cx, |input, cx| input.toggle_masked(cx));
            cx.notify();
        }));
        let content = v_flex()
            .gap(px(16.))
            .children(notice.map(|notice| note(cx, notice)))
            .child(field(
                cx,
                diddy_i18n::t!("Homeserver"),
                &self.inputs.server,
                None,
                at(Field::Server),
            ))
            .child(field(
                cx,
                diddy_i18n::t!("Username"),
                &self.inputs.username,
                None,
                at(Field::Username),
            ))
            .child(field(
                cx,
                diddy_i18n::t!("Password"),
                &self.inputs.password,
                Some(eye.into_any_element()),
                at(Field::Password),
            ))
            .children(at(Field::Form).map(|wrong| problem_line(cx, wrong)))
            .child(
                Button::new("log-in", diddy_i18n::t!("Log In"))
                    .primary()
                    .large()
                    .on_click(cx.listener(|this, _, window, cx| this.submit_login(window, cx))),
            );
        page(cx, diddy_i18n::t!("Welcome to Diddy"), content)
    }

    pub(super) fn waiting(&self, what: &'static str, cx: &mut Context<Self>) -> AnyElement {
        // A spinner redraws the entire canvas on the same thread that has
        // to process each of the SDK's IndexedDB migrations.
        page(cx, diddy_i18n::t!("Diddy"), note(cx, what).py(px(8.)))
    }

    pub(super) fn blocked(&self, cx: &mut Context<Self>) -> AnyElement {
        let content = v_flex()
            .gap(px(16.))
            .child(note(
                cx,
                diddy_i18n::t!(
                    "Only one tab can use your session at a time. Close the other one, then try \
                     again."
                ),
            ))
            .child(
                Button::new("retry", diddy_i18n::t!("Retry"))
                    .primary()
                    .large()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.event(Event::Retry, window, cx);
                    })),
            );
        page(cx, diddy_i18n::t!("Diddy is open in another tab"), content)
    }

    pub(super) fn broken(&self, why: &str, cx: &mut Context<Self>) -> AnyElement {
        let content = v_flex()
            .gap(px(12.))
            .child(note(cx, why.to_owned()))
            .child(
                Button::new("retry", diddy_i18n::t!("Retry"))
                    .primary()
                    .large()
                    .on_click(|_, _, _| browser::reload()),
            )
            .child(
                Button::new("forget", diddy_i18n::t!("Sign Out"))
                    .secondary()
                    .large()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.event(Event::Forget, window, cx);
                    })),
            );
        page(cx, diddy_i18n::t!("Could not open your session"), content)
    }
}
