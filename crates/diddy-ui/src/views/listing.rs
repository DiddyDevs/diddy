//! The rows of a list of rooms one may not be in yet: the room directory and
//! the space browser.

use gpui::prelude::*;
use gpui::{App, Div, FontWeight, Pixels, SharedString, div, px};

use crate::components::{Avatar, h_flex, v_flex};
use crate::theme::{ActiveTheme as _, radius};

/// All rows share it: the lists are virtualised with uniform rows.
pub const ROW_HEIGHT: Pixels = px(72.);

pub struct Listing {
    /// The room ID; colours the avatar like everywhere else.
    pub id: SharedString,
    pub title: SharedString,
    pub avatar_url: Option<String>,
    /// Short markers behind the title.
    pub badges: Vec<&'static str>,
    /// The address, member count and the like.
    pub detail: SharedString,
    pub topic: SharedString,
}

/// Avatar and three lines of text. The caller appends its buttons.
pub fn listing_row(listing: Listing, depth: usize, cx: &App) -> Div {
    let theme = cx.theme().clone();
    h_flex()
        .h(ROW_HEIGHT)
        .w_full()
        .pl(px(16. + depth as f32 * 24.))
        .pr_4()
        .gap_3()
        .child(
            Avatar::new(listing.title.clone())
                .seed(listing.id)
                .image(listing.avatar_url)
                .tinted()
                .radius(radius::ROW)
                .size(px(40.)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(listing.title),
                        )
                        .children(listing.badges.into_iter().map(|badge| {
                            div()
                                .flex_none()
                                .px_1p5()
                                .rounded(radius::CONTROL)
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(badge)
                        })),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(listing.detail),
                )
                .child(div().truncate().text_sm().child(listing.topic)),
        )
}

/// A row of the same height for a spinner, a note or a button.
pub fn note_row() -> Div {
    h_flex()
        .h(ROW_HEIGHT)
        .w_full()
        .px_4()
        .gap_3()
        .justify_center()
}
