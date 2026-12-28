use std::cell::Cell;
use std::rc::Rc;

use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, ClickEvent, Context, ElementId, Entity, FontWeight, Hsla, MouseButton,
    Pixels, Point, SharedString, StyleRefinement, Window, canvas, div, point, px,
};

use super::Sidebar;
use super::membership::Menu;
use crate::components::{self, Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::{self, RailSelection};
use crate::rail_tiles::{self, SpaceTile};
use crate::space_order::{Dragged, DropTarget, Zone};
use crate::state::{AppState, Page, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::views::VerifySession;
use crate::views::settings::OpenDevicesSettings;
use crate::views::titlebar;

/// Rail buttons and the avatars inside them.
pub(super) const TILE: f32 = 42.;
/// Gap between a tile and the menu or popover it opens (folds `PopOut`'s
/// default `offset={10}`).
pub(super) const POP_OUT_GAP: f32 = 10.;
/// Height of the accent pill under the pointer: the selection pill scaled to
/// 36 % (`Sidebar.css.ts`).
const HOVER_PILL: f32 = 10.;
const SELECTED_PILL: f32 = 28.;

/// What is open on the rail.
#[derive(Clone, Default, PartialEq)]
pub(super) struct RailTiles {
    /// The menu of the "+" is open.
    pub(super) add_open: bool,
    /// Where a dragged tile would land, while one is dragged.
    pub(super) drop_hint: Option<(DropTarget, Zone)>,
}

/// What a tile shows.
pub(super) struct Tile {
    pub(super) id: ElementId,
    pub(super) tooltip: SharedString,
    pub(super) selected: bool,
    pub(super) badge: Option<AnyElement>,
    pub(super) body: AnyElement,
    /// Opened by a right click, beside the tile.
    pub(super) menu: Option<Menu>,
    /// Its side: 42 px, 34 px inside an open folder.
    pub(super) size: f32,
    /// What dragging it moves, and what dropping onto it means.
    pub(super) drag: Option<(Dragged, DropTarget, Vec<Rc<SpaceTile>>)>,
}

impl Sidebar {
    pub(super) fn render_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let exploring = state.page == Some(Page::Explore);
        // Explore takes the highlight from whatever the list next to it shows.
        let selection = (!exploring).then(|| state.rail.clone());
        let home_unread = rail::unread_for(&RailSelection::Home, &state.rooms, &state.spaces);
        // Other sessions are counted once the device list (#75) is in.
        let shield = rail::unverified_shield(&state.encryption, 0);

        let at_home = selection == Some(RailSelection::Home);
        let home = self.rail_tile(
            Tile {
                id: "rail-home".into(),
                tooltip: diddy_i18n::text(rail_tiles::HOME_TOOLTIP).into(),
                selected: at_home,
                badge: rail_badge(home_unread, &theme),
                body: icon(Icon::Home, px(24.)).filled(at_home).into_any_element(),
                menu: Some(Menu::RailHome),
                size: TILE,
                drag: None,
            },
            &theme,
            cx,
            cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.open_rail(RailSelection::Home, cx));
            }),
        );
        let tiles = self.render_rail_items(selection.as_ref(), &theme, cx);
        let explore = self.rail_tile(
            Tile {
                id: "rail-explore".into(),
                tooltip: diddy_i18n::text(rail_tiles::EXPLORE_TOOLTIP).into(),
                selected: exploring,
                badge: None,
                body: icon(Icon::Explore, px(24.))
                    .filled(exploring)
                    .into_any_element(),
                menu: None,
                size: TILE,
                drag: None,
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
            .child(group().child(home))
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
            .child(divider())
            .children(shield.map(|shield| group().child(shield)))
            .into_any_element()
    }

    /// Red while this session is unverified, amber with a count for other
    /// sessions. Opens the choice of how to verify this session, or Settings
    /// on the device list for the others.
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
                    .top(px(-6.))
                    .right(px(-7.))
                    .min_w(fs(18.))
                    .h(fs(18.))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.warning)
                    .text_color(gpui::black())
                    .text_size(fs(font_size::CAPTION2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(rail::badge_label(count as u64))
            }));
        self.rail_tile(
            Tile {
                id: "rail-unverified".into(),
                tooltip: shield.tooltip().into(),
                selected: false,
                badge: None,
                body: body.into_any_element(),
                menu: None,
                size: TILE,
                drag: None,
            },
            theme,
            cx,
            cx.listener(move |_, _, window, cx| match shield {
                rail::UnverifiedShield::ThisDevice => {
                    window.dispatch_action(VerifySession.boxed_clone(), cx);
                }
                rail::UnverifiedShield::OtherDevices(_) => {
                    window.dispatch_action(OpenDevicesSettings.boxed_clone(), cx);
                }
            }),
        )
        .into_any_element()
    }

    /// "+": a quiet glyph that turns accent on hover and while its menu with
    /// "Create Space" and "Join with Address" is open.
    fn render_add_tile(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let open = self.rail_tiles.add_open;
        let (hover, accent) = (theme.list_hover, theme.primary);
        let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
        let for_menu = bounds.clone();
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
            // A press outside closes the menu before the "+" hears of it, so
            // the "+" remembers whether it was open: a second click closes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| this.membership.menu_was_open = open),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if std::mem::take(&mut this.membership.menu_was_open) {
                    return this.close_menu(cx);
                }
                if let Some(at) = beside(for_menu.get()) {
                    this.open_menu(at, Menu::RailAdd, cx);
                }
            }));
        rail_tile_frame(
            tile,
            bounds,
            diddy_i18n::text(rail_tiles::ADD_TOOLTIP).into(),
            false,
            TILE,
            theme,
        )
    }

    /// One 42 px tile of the space rail. A right click opens `menu` beside
    /// it, its top left corner level with the tile's top, like folds
    /// `PopOut position="Right" align="Start"`.
    pub(super) fn rail_tile<F: Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static>(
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
            size,
            drag,
        } = tile;
        let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
        let for_menu = bounds.clone();
        let inner = div()
            .id(id)
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(size))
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
            .children(badge.map(|badge| div().absolute().top(px(-6.)).right(px(-7.)).child(badge)))
            .on_click(on_click)
            .when_some(menu, |el, menu| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                        let at = beside(for_menu.get()).unwrap_or(event.position);
                        this.open_menu(at, menu.clone(), cx)
                    }),
                )
            });
        let inner = match drag {
            Some((dragged, target, preview)) => {
                self.drag_and_drop(inner, dragged, target, preview, theme, cx)
            }
            None => inner,
        };
        rail_tile_frame(inner, bounds, tooltip, selected, size, theme)
    }
}

/// The space rail, a separate view of the same [`Sidebar`] state: it sits
/// outside the card, on the window background.
pub struct SpaceRail {
    sidebar: Entity<Sidebar>,
}

impl SpaceRail {
    pub fn new(sidebar: Entity<Sidebar>, cx: &mut Context<Self>) -> Self {
        // Not whenever the sidebar redraws: that is for every row the pointer
        // crosses and every frame of a moving picture in it.
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        // The badges.
        redraw_on(&state, cx, |_, change, _| {
            *change == StateChange::RoomActivity
        });
        let mut tiles = sidebar.read(cx).rail_tiles.clone();
        cx.observe(&sidebar, move |_, sidebar, cx| {
            let now = &sidebar.read(cx).rail_tiles;
            if tiles != *now {
                tiles = now.clone();
                cx.notify();
            }
        })
        .detach();
        let mut folded = crate::settings::get(cx).folded_categories.clone();
        cx.observe(&crate::settings::store(cx), move |_, store, cx| {
            let now = &store.read(cx).settings().folded_categories;
            if folded != *now {
                folded = now.clone();
                cx.notify();
            }
        })
        .detach();
        Self { sidebar }
    }
}

/// The rail as a cached view: typing and the cursor blink redraw the
/// workspace but reuse the rail until the room list notifies (#559).
pub fn cached_rail(rail: &Entity<SpaceRail>) -> impl IntoElement {
    rail.clone().cached(
        StyleRefinement::default()
            .w(px(super::RAIL_WIDTH))
            .h_full()
            .flex_none(),
    )
}

impl Render for SpaceRail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let top = titlebar::rail_top(titlebar::OVERLAY, window.is_fullscreen());
        let rail = self
            .sidebar
            .update(cx, |sidebar, cx| sidebar.render_rail(cx));
        v_flex()
            .size_full()
            .pt(px(top))
            .child(div().flex_1().min_h_0().child(rail))
    }
}

/// Where the menu of the tile drawn at `tile` opens: beside it, level with its
/// top.
fn beside(tile: Option<Bounds<Pixels>>) -> Option<Point<Pixels>> {
    tile.map(|tile| point(tile.right() + px(POP_OUT_GAP), tile.top()))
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
    size: f32,
    theme: &Theme,
) -> AnyElement {
    let recorded = bounds.clone();
    let pill_height = if selected { SELECTED_PILL } else { HOVER_PILL };
    // The tile is centred in the rail: in a 66 px rail, a 42 px tile's left edge
    // is 12 px in.
    let edge = (super::RAIL_WIDTH - size) / 2.;
    let pill = div()
        .absolute()
        .left(px(-edge))
        .top(px((size - pill_height) / 2.))
        .w(px(4.))
        .h(px(pill_height))
        .rounded_r(px(4.))
        .bg(theme.primary)
        .when(!selected, |el| {
            el.opacity(0.).group_hover(TILE_GROUP, |el| el.opacity(1.))
        });
    let tile = focus::control(tile, theme)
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
        .h(px(size))
        .justify_center()
        .child(tile)
        .into_any_element()
}

/// The badge of a rail tile that sums rooms, if any of them is unread: set
/// apart from the picture under it by a ring in the window's colour.
pub(super) fn rail_badge(unread: rail::Unread, theme: &Theme) -> Option<AnyElement> {
    picture_badge(unread, theme.window_bg, theme)
}

/// The same for a picture that lies on `surface`.
pub(super) fn picture_badge(
    unread: rail::Unread,
    surface: Hsla,
    theme: &Theme,
) -> Option<AnyElement> {
    (!unread.is_empty()).then(|| {
        let count = rail::badge_label(unread.count());
        components::ringed_badge(count.into(), unread.highlights > 0, surface, theme)
            .into_any_element()
    })
}
