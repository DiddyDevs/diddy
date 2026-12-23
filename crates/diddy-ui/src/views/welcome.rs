use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, div, px};

use crate::components::{Button, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, fs};
use crate::views::auth::TAGLINE;
use diddy_i18n::t;

/// The project's repository; "Source Code" opens it.
pub(crate) const REPO_URL: &str = "https://github.com/DiddyDevs/diddy";

/// Where the version link of the welcome line points.
pub(crate) fn releases_url() -> String {
    format!("{REPO_URL}/releases")
}

pub(crate) fn welcome_page(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let link = |id: &'static str, label: String, url: String| {
        div()
            .id(id)
            .text_color(theme.link)
            .cursor_pointer()
            .hover(|el| el.underline())
            .on_click(move |_, _, cx| cx.open_url(&url))
            .child(label)
    };
    v_flex()
        .id("welcome-page")
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(16.))
        .pb(px(40.))
        .gap(px(8.))
        .child(crate::theme::img(crate::assets::APP_ICON).size(px(70.)))
        .child(
            div()
                .mt(px(8.))
                .text_size(fs(22.))
                .line_height(fs(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(t!("Welcome to Diddy")),
        )
        .child(
            div()
                .flex()
                .text_size(fs(15.))
                .text_color(theme.foreground)
                .child(div().child(format!("{}\u{a0}", diddy_i18n::text(TAGLINE))))
                .child(link(
                    "welcome-version",
                    format!("v{}", env!("CARGO_PKG_VERSION")),
                    releases_url(),
                )),
        )
        .child(
            v_flex()
                .mt(px(16.))
                .w(px(300.))
                .gap(px(12.))
                .child(
                    Button::new("welcome-source", t!("Source Code"))
                        .primary()
                        .tall()
                        .before(icon(Icon::Code, px(16.)).color(theme.primary_foreground))
                        .on_click(|_, _, cx| cx.open_url(REPO_URL)),
                )
                .child(
                    Button::new("welcome-releases", t!("What's New"))
                        .soft()
                        .tall()
                        .before(icon(Icon::Heart, px(16.)).color(theme.primary_on_container))
                        .on_click(|_, _, cx| cx.open_url(&releases_url())),
                ),
        )
        .into_any_element()
}
