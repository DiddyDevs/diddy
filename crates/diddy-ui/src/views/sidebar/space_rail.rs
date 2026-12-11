//! The space rail's tiles: Home, Inbox, the spaces, Explore, "+" and the
//! unverified shield, with the previous client's tooltips beside them, the
//! accent pill on hover, the right-click menus and the "+" popover
//! (`app/components/sidebar/`, `app/pages/client/sidebar/`).

use std::cell::Cell;
use std::rc::Rc;

use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    Anchor, AnchoredPositionMode, AnyElement, Bounds, ClickEvent, Context, ElementId, FontWeight,
    MouseButton, Pixels, SharedString, Window, anchored, canvas, deferred, div, point, px, size,
};

use super::Sidebar;
use super::membership::Menu;
use crate::components::{self, Avatar, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::{self, RailSelection};
use crate::rail_tiles::{self, AddEntry};
use crate::state::Page;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};
use crate::views::settings::OpenDevicesSettings;

/// Rail buttons and the avatars inside them.
const TILE: f32 = 42.;
/// Gap between a tile and the menu or popover it opens (folds `PopOut`'s
/// default `offset={10}`).
const POP_OUT_GAP: f32 = 10.;
/// Height of the accent pill under the pointer: the selection pill scaled to
/// 36 % (`Sidebar.css.ts`).
const HOVER_PILL: f32 = 10.;
const SELECTED_PILL: f32 = 28.;

/// What is open on the rail.
#[derive(Default)]
pub(super) struct RailTiles {
    /// The "+" popover is open.
    add_open: bool,
    /// It was open when the "+" was pressed: the click closes it.
    add_was_open: bool,
}

/// What a tile shows.
struct Tile {
    id: ElementId,
    tooltip: SharedString,
    selected: bool,
    badge: Option<AnyElement>,
    body: AnyElement,
    /// Opened by a right click, beside the tile.
    menu: Option<Menu>,
}

impl Sidebar {
    pub(super) fn render_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let exploring = state.page == Some(Page::Explore);
        // Explore takes the highlight from whatever the list next to it shows.
        let selection = (!exploring).then(|| state.rail.clone());
        let rooms = state.rooms.clone();
        let spaces = state.spaces.clone();
        let inbox_badge = rail::inbox_badge(state.invites.len(), &rooms);
        // Other sessions are counted once the device list (#75) is in.
        let shield = rail::unverified_shield(&state.encryption, 0);

        let at_home = selection == Some(RailSelection::Home);
        let home = self.rail_tile(
            Tile {
                id: "rail-home".into(),
                tooltip: rail_tiles::HOME_TOOLTIP.into(),
                selected: at_home,
                badge: rail_badge(
                    rail::unread_for(&RailSelection::Home, &rooms, &spaces),
                    &theme,
                ),
                body: icon(Icon::Home, px(24.)).filled(at_home).into_any_element(),
                menu: Some(Menu::RailHome),
            },
            &theme,
            cx,
            cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.open_rail(RailSelection::Home, cx));
            }),
        );
        // Always there, right under Home, like the previous client's Inbox
        // (`app/pages/client/sidebar/InboxTab.tsx`).
        let in_inbox = selection == Some(RailSelection::Inbox);
        let inbox = self.rail_tile(
            Tile {
                id: "rail-inbox".into(),
                tooltip: rail_tiles::INBOX_TOOLTIP.into(),
                selected: in_inbox,
                badge: match inbox_badge {
                    rail::InboxBadge::None => None,
                    rail::InboxBadge::Invites(count) => Some(
                        components::unread_badge(Some(count.to_string().into()), true, &theme)
                            .into_any_element(),
                    ),
                    rail::InboxBadge::MentionDot => {
                        Some(components::unread_badge(None, true, &theme).into_any_element())
                    }
                },
                body: icon(Icon::Inbox, px(24.))
                    .filled(in_inbox)
                    .into_any_element(),
                menu: None,
            },
            &theme,
            cx,
            cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.open_inbox(None, cx));
            }),
        );
        let tiles: Vec<_> = rail::top_level_spaces(&spaces)
            .into_iter()
            .map(|space| {
                let target = RailSelection::Space(space.id.clone());
                let for_click = target.clone();
                self.rail_tile(
                    Tile {
                        id: ElementId::Name(format!("rail-{}", space.id).into()),
                        tooltip: rail_tiles::space_tooltip(&space.id, &rooms, &spaces).into(),
                        selected: selection.as_ref() == Some(&target),
                        badge: rail_badge(rail::unread_for(&target, &rooms, &spaces), &theme),
                        body: Avatar::new(space.name.clone())
                            .seed(space.id.clone())
                            .image(space.avatar_url.clone())
                            .tinted()
                            .letters(2)
                            .radius(radius::ROW)
                            .size(px(TILE))
                            .into_any_element(),
                        menu: Some(Menu::RailSpace(space.id.clone())),
                    },
                    &theme,
                    cx,
                    cx.listener(move |this, _, _, cx| {
                        let target = for_click.clone();
                        this.state
                            .update(cx, |state, cx| state.open_rail(target, cx));
                    }),
                )
            })
            .collect();
        let explore = self.rail_tile(
            Tile {
                id: "rail-explore".into(),
                tooltip: rail_tiles::EXPLORE_TOOLTIP.into(),
                selected: exploring,
                badge: None,
                body: icon(Icon::Explore, px(24.))
                    .filled(exploring)
                    .into_any_element(),
                menu: None,
            },
            &theme,
            cx,
            cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.open_page(Page::Explore, cx));
            }),
        );
        let create = self.render_add_tile(&theme, cx);
        let shield = shield.map(|shield| self.render_shield(shield, &theme, cx));
        let divider = || {
            h_flex()
                .h(px(9.))
                .w_full()
                .justify_center()
                .child(div().w(px(28.)).h(px(1.)).bg(theme.border))
        };
        let group = || {
            v_flex()
                .w_full()
                .flex_none()
                .items_center()
                .py(px(8.))
                .gap(px(8.))
        };

        v_flex()
            .w(px(super::RAIL_WIDTH))
            .h_full()
            .flex_none()
            .child(group().child(home).child(inbox))
            .child(divider())
            .child(
                v_flex()
                    .id("space-rail")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(group().children(tiles)),
            )
            .child(divider())
            .child(group().child(explore).child(create))
            // The previous client's sticky part: a separator, then the shield.
            .child(divider())
            .children(shield.map(|shield| group().child(shield)))
            .into_any_element()
    }

    /// Red while this session is unverified, amber with a count for other
    /// sessions; opens Settings on the device list.
    fn render_shield(
        &self,
        shield: rail::UnverifiedShield,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (container, line, glyph) = match shield {
            rail::UnverifiedShield::ThisDevice => {
                (theme.critical_container, theme.critical_line, theme.danger)
            }
            rail::UnverifiedShield::OtherDevices(_) => {
                (theme.warning_container, theme.warning_line, theme.warning)
            }
        };
        let count = match shield {
            rail::UnverifiedShield::OtherDevices(count) => Some(count),
            rail::UnverifiedShield::ThisDevice => None,
        };
        let body = div()
            .relative()
            .size(px(TILE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::ROW)
            .bg(container)
            .border_1()
            .border_color(line)
            .text_color(glyph)
            .child(icon(Icon::ShieldUser, px(24.)))
            .children(count.map(|count| {
                div()
                    .absolute()
                    .top(px(-5.))
                    .right(px(-5.))
                    .min_w(px(18.))
                    .h(px(18.))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.warning)
                    .text_color(gpui::black())
                    .text_size(px(font_size::CAPTION2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(count.to_string())
            }));
        self.rail_tile(
            Tile {
                id: "rail-unverified".into(),
                tooltip: shield.tooltip().into(),
                selected: false,
                badge: None,
                body: body.into_any_element(),
                menu: None,
            },
            theme,
            cx,
            cx.listener(|_, _, window, cx| {
                window.dispatch_action(OpenDevicesSettings.boxed_clone(), cx);
            }),
        )
        .into_any_element()
    }

    /// "+": a quiet glyph that turns accent on hover and while its popover
    /// with "Create Space" and "Join with Address" is open
    /// (`CreateTab.tsx`, `SidebarAddAvatar`).
    fn render_add_tile(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let open = self.rail_tiles.add_open;
        let (hover, accent) = (theme.list_hover, theme.primary);
        let popover = open.then(|| self.render_add_popover(theme, cx));
        let tile = div()
            .id("rail-create")
            .relative()
            .size(px(TILE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::ROW)
            .cursor_pointer()
            .text_color(if open {
                accent
            } else {
                theme.foreground.opacity(0.8)
            })
            .when(open, |el| el.bg(hover))
            .hover(move |el| el.bg(hover).text_color(accent))
            .child(icon(Icon::Plus, px(24.)))
            // A press outside closes the popover before the "+" hears of
            // it, so the "+" remembers whether it was open: a second click
            // closes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| this.rail_tiles.add_was_open = open),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !std::mem::take(&mut this.rail_tiles.add_was_open) {
                    this.rail_tiles.add_open = true;
                    cx.notify();
                }
            }))
            .children(popover);
        rail_tile_frame(
            tile,
            Rc::default(),
            rail_tiles::ADD_TOOLTIP.into(),
            false,
            theme,
        )
    }

    /// The two cards of the "+" popover, beside the tile and centred on it,
    /// like folds `PopOut position="Right" align="Center"`.
    fn render_add_popover(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hover = theme.list_hover;
        let muted = theme.foreground.opacity(0.65);
        let cards: Vec<_> = AddEntry::ALL
            .into_iter()
            .map(|entry| {
                let dialogs = self.membership.dialogs();
                h_flex()
                    .id(match entry {
                        AddEntry::CreateSpace => "rail-add-create-space",
                        AddEntry::JoinWithAddress => "rail-add-join",
                    })
                    .w_full()
                    .p(px(12.))
                    .gap(px(12.))
                    .cursor_pointer()
                    .hover(move |el| el.bg(hover))
                    .child(icon(entry.icon(), px(24.)))
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(font_size::CALLOUT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(entry.title()),
                            )
                            .child(
                                div()
                                    .text_size(px(font_size::BODY))
                                    .text_color(muted)
                                    .child(entry.description()),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.rail_tiles.add_open = false;
                        cx.notify();
                        dialogs.update(cx, |dialogs, cx| match entry {
                            AddEntry::CreateSpace => dialogs.open_create_space(window, cx),
                            AddEntry::JoinWithAddress => dialogs.open_join(window, cx),
                        });
                    }))
            })
            .collect();
        let tile = Bounds::new(point(px(0.), px(0.)), size(px(TILE), px(TILE)));
        deferred(
            anchored()
                .position_mode(AnchoredPositionMode::Local)
                .attach(tile, Anchor::RightCenter)
                .anchor(Anchor::LeftCenter)
                .offset(point(px(POP_OUT_GAP), px(0.)))
                .snap_to_window_with_margin(px(8.))
                .child(
                    v_flex()
                        .id("rail-add-popover")
                        .occlude()
                        .overflow_hidden()
                        .rounded(radius::ROW)
                        .border_1()
                        .border_color(theme.rim)
                        .bg(theme.menu)
                        .text_color(theme.foreground)
                        .shadow(theme.shadow_2())
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.rail_tiles.add_open = false;
                            cx.notify();
                        }))
                        .children(cards),
                ),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// One 42 px tile of the space rail. A right click opens `menu` beside
    /// it, its top left corner level with the tile's top, like folds
    /// `PopOut position="Right" align="Start"`.
    fn rail_tile<F: Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static>(
        &self,
        tile: Tile,
        theme: &Theme,
        cx: &mut Context<Self>,
        on_click: F,
    ) -> AnyElement {
        let hover = theme.list_hover;
        let selected_bg = theme.foreground.opacity(0.11);
        let Tile {
            id,
            tooltip,
            selected,
            badge,
            body,
            menu,
        } = tile;
        let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
        let for_menu = bounds.clone();
        let inner = div()
            .id(id)
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(TILE))
            .rounded(radius::ROW)
            .cursor_pointer()
            .text_color(if selected {
                theme.foreground
            } else {
                theme.foreground.opacity(0.78)
            })
            .when(selected, |el| el.bg(selected_bg))
            .hover(move |el| el.bg(hover))
            .child(body)
            .children(badge.map(|badge| div().absolute().top(px(-5.)).right(px(-5.)).child(badge)))
            .on_click(on_click)
            .when_some(menu, |el, menu| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                        let at = for_menu.get().map_or(event.position, |tile| {
                            point(tile.right() + px(POP_OUT_GAP), tile.top())
                        });
                        this.open_menu(at, menu.clone(), cx)
                    }),
                )
            });
        rail_tile_frame(inner, bounds, tooltip, selected, theme)
    }
}

/// The group of a tile, for its pill to show while the pointer is on it.
const TILE_GROUP: &str = "rail-tile";

/// Puts `tile` in its row of the rail, with the accent pill on the rail's
/// edge (short under the pointer, full height when `selected`) and the
/// tooltip beside it. `bounds` learns where the tile was drawn.
fn rail_tile_frame(
    tile: gpui::Stateful<gpui::Div>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    tooltip: SharedString,
    selected: bool,
    theme: &Theme,
) -> AnyElement {
    let recorded = bounds.clone();
    let pill_height = if selected { SELECTED_PILL } else { HOVER_PILL };
    // The tile is centred in the 66 px rail, so its left edge is 12 px in.
    let edge = (super::RAIL_WIDTH - TILE) / 2.;
    let pill = div()
        .absolute()
        .left(px(-edge))
        .top(px((TILE - pill_height) / 2.))
        .w(px(4.))
        .h(px(pill_height))
        .rounded_r(px(4.))
        .bg(theme.primary)
        .when(!selected, |el| {
            el.opacity(0.).group_hover(TILE_GROUP, |el| el.opacity(1.))
        });
    let tile = tile
        .group(TILE_GROUP)
        .child(pill)
        .child(
            canvas(move |area, _, _| recorded.set(Some(area)), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .tooltip_show_delay(Tooltip::BESIDE_DELAY)
        .tooltip(move |_, cx| Tooltip::beside(tooltip.clone(), bounds.get(), cx));
    h_flex()
        .w_full()
        .h(px(TILE))
        .justify_center()
        .child(tile)
        .into_any_element()
}

/// The badge of a rail tile that sums rooms, if any of them is unread.
fn rail_badge(unread: rail::Unread, theme: &Theme) -> Option<AnyElement> {
    (!unread.is_empty()).then(|| super::room_badge(unread, theme).into_any_element())
}
