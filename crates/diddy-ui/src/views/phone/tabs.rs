//! The bar at the bottom of a phone, and the row of spaces over the channels of one.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, BoxShadow, Context, Entity, FontWeight, Hsla, Pixels, Window, div, point, px,
};

use super::{insets, on_root};
use crate::components::press::{press_mark, rounded_press_mark};
use crate::components::{Avatar, Button, EmptyState, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_theme::faint;
use crate::rail::{self, RailSelection};
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, Theme};
use crate::views::room_dialogs::RoomDialogs;
use crate::views::sidebar::{Sidebar, own_display_name};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Chats,
    Spaces,
    Activity,
    You,
}

impl Tab {
    const ALL: [Self; 4] = [Self::Chats, Self::Spaces, Self::Activity, Self::You];

    fn label(self) -> &'static str {
        match self {
            Self::Chats => diddy_i18n::t!("Chats"),
            Self::Spaces => diddy_i18n::t!("Spaces"),
            Self::Activity => diddy_i18n::t!("Activity"),
            Self::You => diddy_i18n::t!("You"),
        }
    }

    /// The tab on screen.
    pub fn shown(state: &AppState) -> Self {
        match state.rail {
            _ if state.you_tab => Self::You,
            RailSelection::Home => Self::Chats,
            RailSelection::Space(_) => Self::Spaces,
            RailSelection::Inbox => Self::Activity,
        }
    }

    fn open(self, window: &mut Window, cx: &mut App) {
        on_root(window, cx, move |_, _, cx| {
            let state = AppState::global(cx);
            if Self::shown(state.read(cx)) == self {
                return;
            }
            haptic(Haptic::Selection, cx);
            state.update(cx, |state, cx| match self {
                Self::Chats => state.open_rail(RailSelection::Home, cx),
                Self::Spaces => state.show_spaces(cx),
                Self::Activity => state.open_rail(RailSelection::Inbox, cx),
                Self::You => state.show_you(cx),
            });
        });
    }

    /// How much of it waits for the user.
    fn badge(self, state: &AppState) -> usize {
        match self {
            Self::Chats => {
                let home = rail::unread_rooms(&RailSelection::Home, &state.rooms, &state.spaces);
                home + state.invites.len()
            }
            Self::Spaces => state
                .rooms
                .iter()
                .filter(|room| !room.is_direct && !room.parent_space_ids.is_empty())
                .map(|room| room.unread_highlights as usize)
                .sum(),
            Self::Activity => state
                .rooms
                .iter()
                .filter(|room| room.unread_highlights > 0)
                .count(),
            Self::You => 0,
        }
    }
}

/// The bar floats: a capsule clear of the edges, over the end of the lists.
const TAB_BAR: f32 = 60.;
const SIDE: f32 = 20.;
const GLYPH: f32 = 26.;
/// About as high as the bar of a call is with its margin.
const CALL_BAR: f32 = 68.;

/// How far the bar is from the edge of the screen: close over the home indicator, or a margin
/// where there is none.
fn under_bar(home_indicator: f32) -> f32 {
    (home_indicator - 10.).max(12.)
}

/// What a list leaves free at its end, so that its last row scrolls out from under the bar and
/// the call over it.
pub fn tab_bar_room(cx: &App) -> Pixels {
    let calls = &AppState::global(cx).read(cx).calls;
    let call = if calls.active_room().is_some() {
        CALL_BAR
    } else {
        0.
    };
    px(TAB_BAR + under_bar(insets().bottom.into()) + 12. + call)
}

/// Lays what floats over the lists at the bottom of the screen, on a veil that lets the rows
/// fade out under it.
pub fn floating(above: Vec<AnyElement>, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let veil = div()
        .absolute()
        .bottom_0()
        .left_0()
        .w_full()
        .h(tab_bar_room(cx))
        .bg(gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(theme.window.opacity(0.), 0.),
            gpui::linear_color_stop(theme.window.opacity(0.92), 1.),
        ));
    v_flex()
        .absolute()
        .bottom_0()
        .left_0()
        .w_full()
        .child(veil)
        .children(above)
        .child(tab_bar(cx))
}

/// The tabs in a capsule of dark glass. A room or page covers it.
fn tab_bar(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme().clone();
    let state = AppState::global(cx);
    let state = state.read(cx);
    let shown = Tab::shown(state);
    let glass = glass(&theme);
    let tabs = Tab::ALL.map(|tab| {
        let selected = tab == shown;
        let glyph = |glyph: Icon| {
            icon(glyph, px(GLYPH))
                .filled(selected)
                .color(theme.foreground)
                .into_any_element()
        };
        let picture = match tab {
            Tab::Chats => glyph(Icon::Message),
            Tab::Spaces => glyph(Icon::Category),
            Tab::Activity => glyph(Icon::Bell),
            Tab::You => own_picture(state, selected, &theme),
        };
        let count = tab.badge(state);
        div()
            .id(("tab", tab as usize))
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .aria_label(tab.label())
            .child(
                div()
                    .relative()
                    .child(picture)
                    .children((count > 0).then(|| {
                        div()
                            .absolute()
                            .top(px(-7.))
                            .left(px(14.))
                            .child(count_badge(count, glass, &theme))
                    })),
            )
            .on_click(move |_, window, cx| tab.open(window, cx))
    });
    h_flex()
        .relative()
        .occlude()
        .flex_none()
        .h(px(TAB_BAR))
        .mx(px(SIDE))
        .mb(px(under_bar(insets().bottom.into())))
        .px(px(10.))
        .rounded_full()
        .bg(glass.opacity(0.9))
        .border_1()
        .border_color(
            theme
                .foreground
                .opacity(if theme.dark { 0.14 } else { 0.08 }),
        )
        .shadow(vec![BoxShadow {
            color: gpui::black().opacity(if theme.dark { 0.45 } else { 0.14 }),
            offset: point(px(0.), px(6.)),
            blur_radius: px(24.),
            spread_radius: px(0.),
            inset: false,
        }])
        .children(tabs)
}

/// What the bar is made of: a little lighter than the lists under it.
fn glass(theme: &Theme) -> Hsla {
    if theme.dark {
        theme.window.blend(theme.foreground.opacity(0.09))
    } else {
        theme.background
    }
}

/// The own picture, in a ring while its tab is on screen.
fn own_picture(state: &AppState, selected: bool, theme: &Theme) -> AnyElement {
    let user_id = state.own_user_id().unwrap_or_default().to_owned();
    div()
        .p(px(1.5))
        .rounded_full()
        .border(px(2.))
        .border_color(if selected {
            theme.foreground
        } else {
            gpui::transparent_black()
        })
        .child(
            Avatar::new(own_display_name(state, &user_id))
                .seed(user_id)
                .image(state.own_avatar_url.clone())
                .size(px(GLYPH)),
        )
        .into_any_element()
}

/// A small count in the accent colour: something is for the user. `around` is what it lies on.
pub fn count_badge(count: usize, around: Hsla, theme: &Theme) -> impl IntoElement + use<> {
    h_flex()
        .h(px(20.))
        .min_w(px(20.))
        .px(px(4.))
        .justify_center()
        .rounded_full()
        .border_2()
        .border_color(around)
        .bg(theme.primary)
        .text_color(theme.primary_foreground)
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight::BOLD)
        .child(if count > 99 {
            "99+".to_owned()
        } else {
            count.to_string()
        })
}

const TILE: f32 = 48.;

/// The spaces side by side over the channels of the one on screen, and at the end the ways to
/// more of them.
pub fn server_rail(cx: &mut Context<Sidebar>) -> AnyElement {
    let theme = cx.theme().clone();
    let state = AppState::global(cx);
    let app = state.read(cx);
    let tiles: Vec<_> = rail::top_level_spaces(&app.spaces)
        .into_iter()
        .map(|space| {
            let target = RailSelection::Space(space.id.clone());
            let selected = app.rail == target;
            let unread = rail::unread_for(&target, &app.rooms, &app.spaces);
            let mark = if unread.highlights > 0 {
                let count = unread.highlights as usize;
                Some(
                    div()
                        .absolute()
                        .bottom(px(-4.))
                        .right(px(-4.))
                        .child(count_badge(count, theme.window, &theme)),
                )
            } else {
                (!unread.is_empty() && !selected).then(|| {
                    div()
                        .absolute()
                        .top(px(-3.))
                        .right(px(-3.))
                        .size(px(14.))
                        .rounded_full()
                        .border_2()
                        .border_color(theme.window)
                        .bg(theme.foreground)
                })
            };
            let picture = Avatar::new(space.name.clone())
                .seed(space.id.clone())
                .image(space.avatar_url.clone())
                .letters(2)
                .radius(px(if selected { 16. } else { TILE / 2. }))
                .size(px(TILE));
            let state = state.clone();
            div()
                .id(gpui::ElementId::Name(format!("space-{}", space.id).into()))
                .relative()
                .flex_none()
                .p(px(2.))
                .rounded(px(20.))
                .border_2()
                .border_color(if selected {
                    theme.foreground
                } else {
                    gpui::transparent_black()
                })
                .child(div().relative().child(picture).children(mark))
                .on_click(move |_, _, cx| {
                    haptic(Haptic::Selection, cx);
                    let target = target.clone();
                    state.update(cx, |state, cx| state.open_rail(target, cx));
                })
        })
        .collect();
    let round = |id: &'static str, glyph: Icon| {
        div()
            .id(id)
            .relative()
            .flex_none()
            .m(px(4.))
            .size(px(TILE))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme.cell.unwrap_or(theme.surface_variant))
            .child(rounded_press_mark(px(TILE / 2.), theme.ghost_active))
            .child(icon(glyph, px(22.)).color(theme.success))
    };
    h_flex()
        .id("space-rail")
        .flex_none()
        .w_full()
        .h(px(72.))
        .px(px(12.))
        .gap(px(4.))
        .overflow_x_scroll()
        .children(tiles)
        .child(
            round("spaces-add", Icon::Plus)
                .on_click(cx.listener(|this, _, _, cx| this.open_space_menu(cx))),
        )
        .child(
            round("spaces-explore", Icon::Explore).on_click(move |_, _, cx| {
                AppState::global(cx).update(cx, |state, cx| state.open_page(Page::Explore, cx))
            }),
        )
        .into_any_element()
}

/// The Spaces tab before there is one.
pub fn no_spaces(dialogs: &Entity<RoomDialogs>, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (create, join) = (dialogs.clone(), dialogs.clone());
    v_flex()
        .size_full()
        .justify_center()
        .gap(px(8.))
        .px(px(32.))
        .bg(theme.window)
        .child(
            EmptyState::new(Icon::Category, diddy_i18n::t!("No spaces yet")).text(diddy_i18n::t!(
                "A space holds the rooms of a group. Join one, or make your own."
            )),
        )
        .child(
            Button::new("spaces-explore", diddy_i18n::t!("Explore Community"))
                .primary()
                .on_click(|_, _, cx| {
                    AppState::global(cx).update(cx, |state, cx| state.open_page(Page::Explore, cx))
                }),
        )
        .child(
            Button::new("spaces-create", diddy_i18n::t!("Create Space"))
                .secondary()
                .on_click(move |_, window, cx| {
                    create.update(cx, |dialogs, cx| dialogs.open_create_space(window, cx))
                }),
        )
        .child(
            Button::new("spaces-join", diddy_i18n::t!("Join with Address"))
                .secondary()
                .on_click(move |_, window, cx| {
                    join.update(cx, |dialogs, cx| dialogs.open_join(window, cx))
                }),
        )
}

/// A row of an inset group that leads somewhere, as in the "You" tab.
pub fn link_row(
    id: &'static str,
    glyph: Icon,
    label: &str,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .relative()
        .w_full()
        .min_h(px(50.))
        .px(px(16.))
        .gap(px(14.))
        .text_size(px(17.))
        .line_height(px(22.))
        .child(press_mark(theme))
        .child(
            div().w(px(24.)).flex_none().child(
                icon(glyph, px(20.))
                    .filled(true)
                    .color(theme.muted_foreground),
            ),
        )
        .child(div().flex_1().min_w_0().truncate().child(label.to_owned()))
        .child(icon(Icon::ChevronRight, px(16.)).color(faint(theme)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_keeps_clear_of_the_edge_with_and_without_a_home_indicator() {
        assert_eq!(under_bar(34.), 24.);
        assert_eq!(under_bar(0.), 12.);
        assert_eq!(under_bar(20.), 12.);
    }
}
