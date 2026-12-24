//! What a phone needs beyond the narrow layout (see [`crate::phone_model`]): a way back, and a
//! long press for what the right mouse button does.

use gpui::prelude::*;
use gpui::{
    Action as _, AnyElement, App, BoxShadow, DispatchPhase, Div, ElementId, Entity, FontWeight,
    LongPressEvent, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
    TouchPhase, Window, actions, canvas, div, point, px,
};

use diddy_core::SpaceSummary;

use crate::components::{Avatar, IconButton, IconButtonSize, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::{self, RailSelection};
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, Theme, fs};
use crate::views::quick_search::ToggleQuickSearch;
use crate::views::room_dialogs::RoomDialogs;
use crate::views::settings::{OpenSettings, kit};

actions!(
    diddy,
    [
        /// Closes what lies topmost over the lists of a phone.
        GoBack
    ]
);

/// The button at the start of a room's or page's header that goes back to what was there before.
/// `None` where the lists are on screen anyway.
pub fn back_button(cx: &App) -> Option<IconButton> {
    let state = AppState::global(cx);
    state.read(cx).phone.then(|| {
        IconButton::new("phone-back", Icon::ChevronLeft, diddy_i18n::t!("Back"))
            .size(IconButtonSize::Large)
            .on_click(|_, window, cx| window.dispatch_action(GoBack.boxed_clone(), cx))
    })
}

/// A surface that floats over what scrolls under it. GPUI cannot blur what is behind, so it
/// lets only a little of that through.
pub fn glass(el: Div, theme: &Theme) -> Div {
    el.bg(theme.menu.opacity(0.94))
        .border(px(0.5))
        .border_color(theme.foreground.opacity(0.12))
        .shadow(vec![BoxShadow {
            color: gpui::black().opacity(if theme.dark { 0.5 } else { 0.12 }),
            offset: point(px(0.), px(6.)),
            blur_radius: px(24.),
            spread_radius: px(0.),
            inset: false,
        }])
}

/// The places of the tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Chats,
    Spaces,
    Inbox,
    Settings,
}

impl Tab {
    const ALL: [Self; 4] = [Self::Chats, Self::Spaces, Self::Inbox, Self::Settings];

    fn look(self) -> (&'static str, Icon, &'static str) {
        match self {
            Self::Chats => ("tab-chats", Icon::Message, diddy_i18n::t!("Chats")),
            Self::Spaces => ("tab-spaces", Icon::Category, diddy_i18n::t!("Spaces")),
            Self::Inbox => ("tab-inbox", Icon::Inbox, diddy_i18n::t!("Inbox")),
            Self::Settings => ("tab-settings", Icon::Setting, diddy_i18n::t!("Settings")),
        }
    }

    /// The tab the lists belong to.
    fn shown(state: &AppState) -> Self {
        match state.rail {
            _ if state.spaces_overview => Self::Spaces,
            RailSelection::Home => Self::Chats,
            RailSelection::Space(_) => Self::Spaces,
            RailSelection::Inbox => Self::Inbox,
        }
    }

    fn open(self, window: &mut Window, cx: &mut App) {
        let state = AppState::global(cx);
        match self {
            Self::Chats => state.update(cx, |state, cx| state.open_rail(RailSelection::Home, cx)),
            Self::Spaces => state.update(cx, |state, cx| state.show_spaces(cx)),
            Self::Inbox => state.update(cx, |state, cx| state.open_rail(RailSelection::Inbox, cx)),
            Self::Settings => window.dispatch_action(OpenSettings.boxed_clone(), cx),
        }
    }
}

const TAB_BAR: f32 = 60.;
/// What the lists leave free at their end for the bar that floats over them.
pub const TAB_BAR_ROOM: f32 = TAB_BAR + 24.;

/// The bar over the end of the lists, with the search beside it. A room or page covers it.
pub fn tab_bar(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme().clone();
    let state = AppState::global(cx);
    let state = state.read(cx);
    let shown = Tab::shown(state);
    let invites = state.invites.len();
    let tabs = Tab::ALL.map(|tab| {
        let (id, glyph, label) = tab.look();
        let selected = tab == shown;
        let color = if selected {
            theme.primary
        } else {
            theme.foreground
        };
        let badge = (tab == Tab::Inbox && invites > 0).then(|| {
            h_flex()
                .absolute()
                .top(px(-4.))
                .left(px(14.))
                .h(px(18.))
                .min_w(px(18.))
                .px(px(5.))
                .justify_center()
                .rounded_full()
                .bg(theme.danger)
                .text_color(theme.danger_foreground)
                .text_size(px(12.))
                .child(invites.to_string())
        });
        v_flex()
            .id(id)
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .gap(px(1.))
            .rounded_full()
            .when(selected, |el| el.bg(theme.foreground.opacity(0.08)))
            .text_color(color)
            .child(
                div()
                    .relative()
                    .child(icon(glyph, px(24.)).filled(true).color(color))
                    .children(badge),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .line_height(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            )
            .on_click(move |_, window, cx| tab.open(window, cx))
    });
    h_flex()
        .absolute()
        .left(px(20.))
        .right(px(20.))
        .bottom(px(10.))
        .gap(px(10.))
        .child(
            glass(h_flex(), &theme)
                .flex_1()
                .h(px(TAB_BAR))
                .p(px(4.))
                .rounded_full()
                .occlude()
                .children(tabs),
        )
        .child(
            glass(h_flex(), &theme)
                .flex_none()
                .size(px(TAB_BAR))
                .rounded_full()
                .occlude()
                .child(
                    h_flex()
                        .id("tab-search")
                        .size_full()
                        .justify_center()
                        .child(icon(Icon::Search, px(24.)).color(theme.foreground))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(ToggleQuickSearch.boxed_clone(), cx)
                        }),
                ),
        )
}

/// The first screen of the Spaces tab: a tile for each, two in a row, and below them the ways
/// to more.
pub fn spaces(dialogs: &Entity<RoomDialogs>, cx: &App) -> impl IntoElement + use<> {
    let state = AppState::global(cx);
    let app = state.read(cx);
    let mut tiles = rail::top_level_spaces(&app.spaces)
        .into_iter()
        .map(|space| space_tile(space, app, &state, cx))
        .collect::<Vec<_>>()
        .into_iter();
    let rows = tiles.len().div_ceil(2);
    let grid: Vec<_> = (0..rows)
        .map(|_| {
            let pair: Vec<_> = tiles.by_ref().take(2).collect();
            let alone = pair.len() == 1;
            h_flex()
                .w_full()
                .gap(px(12.))
                .children(pair)
                .when(alone, |row| row.child(div().flex_1()))
        })
        .collect();
    let row = |id: &'static str, glyph: Icon, label: &'static str| {
        kit::nav_row(id, glyph, false, cx)
            .text_size(fs(15.))
            .child(div().flex_1().child(label))
    };
    let (explore, create, join) = (state.clone(), dialogs.clone(), dialogs.clone());
    let more = vec![
        row(
            "spaces-explore",
            Icon::Explore,
            diddy_i18n::t!("Explore Community"),
        )
        .on_click(move |_, _, cx| {
            explore.update(cx, |state, cx| state.open_page(Page::Explore, cx))
        })
        .into_any_element(),
        row("spaces-create", Icon::Plus, diddy_i18n::t!("Create Space"))
            .on_click(move |_, window, cx| {
                create.update(cx, |dialogs, cx| dialogs.open_create_space(window, cx))
            })
            .into_any_element(),
        row(
            "spaces-join",
            Icon::Link,
            diddy_i18n::t!("Join with Address"),
        )
        .on_click(move |_, window, cx| join.update(cx, |dialogs, cx| dialogs.open_join(window, cx)))
        .into_any_element(),
    ];
    v_flex()
        .flex_1()
        .min_h_0()
        .child(kit::large_title(diddy_i18n::t!("Spaces")))
        .child(
            v_flex()
                .id("spaces-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(16.))
                .pt(px(8.))
                .pb(px(TAB_BAR_ROOM))
                .gap(px(24.))
                .child(v_flex().gap(px(12.)).children(grid))
                .child(kit::nav_group(cx, more)),
        )
}

/// One space: its picture, what is unread, its name and how much is in it.
fn space_tile(
    space: &SpaceSummary,
    app: &AppState,
    state: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let target = RailSelection::Space(space.id.clone());
    let unread = rail::unread_for(&target, &app.rooms, &app.spaces);
    let rooms = space.children.len();
    let state = state.clone();
    let count = (!unread.is_empty()).then(|| {
        h_flex()
            .flex_none()
            .h(px(24.))
            .min_w(px(24.))
            .px(px(8.))
            .justify_center()
            .rounded_full()
            .bg(if unread.highlights > 0 {
                theme.danger
            } else {
                theme.primary
            })
            .text_color(theme.primary_foreground)
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(
                unread
                    .notifications
                    .max(unread.highlights)
                    .max(1)
                    .to_string(),
            )
    });
    let picture = Avatar::new(space.name.clone())
        .seed(space.id.clone())
        .image(space.avatar_url.clone())
        .letters(2)
        .radius(px(13.))
        .size(px(52.));
    let label = v_flex()
        .min_w_0()
        .child(
            div()
                .truncate()
                .text_size(px(17.))
                .line_height(px(22.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(space.name.clone()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::tn!("{{count}} room", "{{count}} rooms", rooms)),
        );
    v_flex()
        .id(ElementId::Name(format!("space-{}", space.id).into()))
        .flex_1()
        .min_w_0()
        .h(px(136.))
        .p(px(14.))
        .justify_between()
        .rounded(px(22.))
        .bg(kit::card_fill(theme))
        .cursor_pointer()
        .active(|el| el.opacity(0.7))
        .child(
            h_flex()
                .items_start()
                .justify_between()
                .child(picture)
                .children(count),
        )
        .child(label)
        .on_click(move |_, _, cx| {
            let target = target.clone();
            state.update(cx, |state, cx| state.open_rail(target, cx));
        })
        .into_any_element()
}

/// The first screen of the Inbox tab: its pages, one below the other.
pub fn inbox(cx: &App) -> impl IntoElement + use<> {
    let state = AppState::global(cx);
    let invites = state.read(cx).invites.len();
    let muted = cx.theme().muted_foreground;
    let pages = [
        (Page::Notifications, Icon::Bell),
        (Page::Invites, Icon::Mail),
        (Page::Saved, Icon::Bookmark),
    ];
    let rows = pages
        .into_iter()
        .enumerate()
        .map(|(index, (page, glyph))| {
            let count = (page == Page::Invites && invites > 0).then(|| invites.to_string());
            let state = state.clone();
            kit::nav_row(("inbox-page", index), glyph, false, cx)
                .text_size(fs(15.))
                .child(
                    div()
                        .flex_1()
                        .child(rail::inbox_page_title(&page).unwrap_or_default()),
                )
                .children(count.map(|count| div().mr(px(20.)).text_color(muted).child(count)))
                .on_click(move |_, _, cx| {
                    let page = page.clone();
                    state.update(cx, |state, cx| state.open_page(page, cx));
                })
                .into_any_element()
        })
        .collect();
    v_flex()
        .flex_1()
        .min_h_0()
        .child(kit::large_title(diddy_i18n::t!("Inbox")))
        .child(div().px(px(16.)).pt(px(8.)).child(kit::nav_group(cx, rows)))
}

/// Turns a long press that nothing under the finger wants for itself into a click with the right
/// mouse button, which opens the menus. Has to be the first child of the window: listeners are
/// asked from the last one drawn to the first.
pub fn long_press_menus() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|event: &LongPressEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || event.phase != TouchPhase::Started
                    || window.default_prevented()
                {
                    return;
                }
                // Taken, so that lifting the finger is not a tap on what opened.
                window.prevent_default();
                let position = event.start_position;
                // The window is busy with this event until it returns.
                window.defer(cx, move |window, cx| {
                    let button = MouseButton::Right;
                    let modifiers = Modifiers::default();
                    let down = MouseDownEvent {
                        button,
                        position,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    };
                    let up = MouseUpEvent {
                        button,
                        position,
                        modifiers,
                        click_count: 1,
                    };
                    window.dispatch_event(PlatformInput::MouseDown(down), cx);
                    window.dispatch_event(PlatformInput::MouseUp(up), cx);
                });
            });
        },
    )
    .absolute()
    .size_0()
}
