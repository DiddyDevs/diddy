//! The bar at the bottom of a phone, and the row of spaces over the channels of one.

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, FontWeight, Pixels, Window, div, px};

use super::{insets, on_root};
use crate::components::press::{press_mark, rounded_press_mark};
use crate::components::{Avatar, Button, EmptyState, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_theme::{faint, rail as bar_color};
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

const TAB_BAR: f32 = 53.;

/// How high the bar is with what the home indicator covers.
fn bar_height() -> Pixels {
    px(TAB_BAR) + insets().bottom
}

/// What a screen under the bar leaves free at its end.
pub fn tab_bar_room() -> Pixels {
    px(12.)
}

/// The bar under the lists, from edge to edge. A room or page covers it.
pub fn tab_bar(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme().clone();
    let state = AppState::global(cx);
    let state = state.read(cx);
    let shown = Tab::shown(state);
    let tabs = Tab::ALL.map(|tab| {
        let selected = tab == shown;
        let color = if selected {
            theme.foreground
        } else {
            faint(&theme)
        };
        let glyph = |glyph: Icon| {
            icon(glyph, px(23.))
                .filled(selected)
                .color(color)
                .into_any_element()
        };
        let picture = match tab {
            Tab::Chats => glyph(Icon::Message),
            Tab::Spaces => glyph(Icon::Category),
            Tab::Activity => glyph(Icon::Bell),
            Tab::You => own_picture(state, selected, &theme),
        };
        let count = tab.badge(state);
        v_flex()
            .id(("tab", tab as usize))
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(48.))
            .items_center()
            .justify_center()
            .gap(px(3.))
            .text_color(color)
            .child(
                h_flex()
                    .relative()
                    .h(px(26.))
                    .child(picture)
                    .children((count > 0).then(|| {
                        div()
                            .absolute()
                            .top(px(-4.))
                            .left(px(14.))
                            .child(count_badge(count, bar_color(&theme), &theme))
                    })),
            )
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(px(10.))
                    .line_height(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tab.label()),
            )
            .on_click(move |_, window, cx| tab.open(window, cx))
    });
    h_flex()
        .flex_none()
        .items_start()
        .w_full()
        .h(bar_height())
        .pt(px(4.))
        .px(px(8.))
        .bg(bar_color(&theme))
        .border_t_1()
        .border_color(theme.border)
        .children(tabs)
}

/// The own picture, in a ring while its tab is on screen.
fn own_picture(state: &AppState, selected: bool, theme: &Theme) -> AnyElement {
    let user_id = state.own_user_id().unwrap_or_default().to_owned();
    div()
        .p(px(1.))
        .rounded_full()
        .border(px(1.5))
        .border_color(if selected {
            theme.foreground
        } else {
            gpui::transparent_black()
        })
        .child(
            Avatar::new(own_display_name(state, &user_id))
                .seed(user_id)
                .image(state.own_avatar_url.clone())
                .size(px(22.)),
        )
        .into_any_element()
}

/// A small count in the accent colour: something is for the user. `around` is what it lies on.
pub fn count_badge(count: usize, around: gpui::Hsla, theme: &Theme) -> impl IntoElement + use<> {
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
