//! The spaces on the rail in the order the account stores (`in.cinny.spaces`,
//! shared with the previous client), their folders, and dragging tiles to
//! reorder them or to group them into folders (`SpaceTabs.tsx`). The rules
//! are in [`crate::space_order`].

use std::collections::{HashMap, HashSet};

use diddy_core::SpaceSummary;
use diddy_core::space_order::{RailItem, SpaceFolder, new_folder_id};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, DragMoveEvent, ElementId, Hsla, Pixels, Point, Stateful, Window, div, px,
};

use super::Sidebar;
use super::membership::Menu;
use super::space_rail::{TILE, Tile, rail_badge};
use crate::components::{Avatar, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::{RailSelection, Unread};
use crate::rail_tiles::{self, SpaceTile};
use crate::space_order::{self, Dragged, DropTarget, Zone};
use crate::theme::{ActiveTheme as _, Theme};

/// A space's tile inside an open folder (folds `SidebarAvatar size="300"`).
const FOLDER_TILE: f32 = 34.;
/// At most this many spaces show on a closed folder, two by two.
const FOLDER_PREVIEW: usize = 4;
/// Thickness of the drop line and of the outline around a drop target.
const DROP_LINE: f32 = 2.;

impl Sidebar {
    /// The space tiles and folders, in the stored order.
    pub(super) fn render_rail_items(
        &self,
        selection: Option<&RailSelection>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let state = self.state.read(cx);
        let spaces = state.spaces.clone();
        let items = space_order::rail_items(&state.space_order, &spaces);
        let toggled = state.toggled_categories(cx);
        let tiles = rail_tiles::space_tiles(&state.rooms, &state.spaces);
        items
            .iter()
            .filter_map(|item| match item {
                RailItem::Space(id) => {
                    let space = spaces.iter().find(|space| &space.id == id)?;
                    Some(self.render_space_tile(space, None, &tiles, selection, theme, cx))
                }
                RailItem::Folder(folder) => {
                    let open = toggled.contains(&space_order::folder_category(&folder.id));
                    Some(if open {
                        self.render_open_folder(folder, &spaces, &tiles, selection, theme, cx)
                    } else {
                        self.render_closed_folder(folder, &spaces, &tiles, selection, theme, cx)
                    })
                }
            })
            .collect()
    }

    /// A space's tile, `folder` the open folder it is shown in.
    fn render_space_tile(
        &self,
        space: &SpaceSummary,
        folder: Option<&SpaceFolder>,
        tiles: &HashMap<String, SpaceTile>,
        selection: Option<&RailSelection>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = RailSelection::Space(space.id.clone());
        let SpaceTile { unread, tooltip } = tiles.get(&space.id).cloned().unwrap_or_default();
        let size = if folder.is_some() { FOLDER_TILE } else { TILE };
        let folder_id = folder.map(|folder| folder.id.clone());
        let for_click = target.clone();
        self.rail_tile(
            Tile {
                id: ElementId::Name(format!("rail-{}", space.id).into()),
                tooltip: tooltip.into(),
                selected: selection == Some(&target),
                badge: rail_badge(unread, theme),
                body: Avatar::new(space.name.clone())
                    .seed(space.id.clone())
                    .image(space.avatar_url.clone())
                    .tinted()
                    .letters(2)
                    .radius(px(if folder.is_some() { 10. } else { 12. }))
                    .size(px(size))
                    .into_any_element(),
                menu: Some(Menu::RailSpace(space.id.clone())),
                size,
                drag: Some((
                    Dragged::Space {
                        id: space.id.clone(),
                        folder: folder_id.clone(),
                    },
                    DropTarget::Space {
                        id: space.id.clone(),
                        folder: folder_id,
                    },
                )),
            },
            theme,
            cx,
            cx.listener(move |this, _, _, cx| {
                let target = for_click.clone();
                this.state
                    .update(cx, |state, cx| state.open_rail(target, cx));
            }),
        )
    }

    /// A closed folder: up to four small avatars of its spaces, two by two;
    /// a click opens it in place.
    fn render_closed_folder(
        &self,
        folder: &SpaceFolder,
        spaces: &[SpaceSummary],
        tiles: &HashMap<String, SpaceTile>,
        selection: Option<&RailSelection>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut unread = Unread::default();
        for of_space in folder.content.iter().filter_map(|id| tiles.get(id)) {
            let of_space = of_space.unread;
            unread.notifications = unread.notifications.saturating_add(of_space.notifications);
            unread.highlights = unread.highlights.saturating_add(of_space.highlights);
        }
        let members = folder_spaces(folder, spaces);
        let body = folder_preview(members, theme);
        let category = space_order::folder_category(&folder.id);
        self.rail_tile(
            Tile {
                id: ElementId::Name(format!("rail-folder-{}", folder.id).into()),
                tooltip: space_order::folder_tooltip(folder, spaces).into(),
                selected: space_order::folder_selected(folder, selection),
                badge: rail_badge(unread, theme),
                body,
                menu: None,
                size: TILE,
                drag: Some((
                    Dragged::Folder(folder.id.clone()),
                    DropTarget::Folder(folder.id.clone()),
                )),
            },
            theme,
            cx,
            cx.listener(move |this, _, _, cx| this.toggle_category(&category, cx)),
        )
    }

    /// An open folder: a column with a chevron that closes it, then its
    /// spaces' tiles. Dropping on its top or bottom edge puts a tile in
    /// front of it or after it.
    fn render_open_folder(
        &self,
        folder: &SpaceFolder,
        spaces: &[SpaceSummary],
        tiles: &HashMap<String, SpaceTile>,
        selection: Option<&RailSelection>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let category = space_order::folder_category(&folder.id);
        let hover = theme.list_hover;
        let elements: Vec<_> = folder_spaces(folder, spaces)
            .into_iter()
            .map(|space| self.render_space_tile(space, Some(folder), tiles, selection, theme, cx))
            .collect();
        let close = div()
            .id(ElementId::Name(
                format!("rail-folder-close-{}", folder.id).into(),
            ))
            .size(px(FOLDER_TILE))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(10.))
            .cursor_pointer()
            .hover(move |el| el.bg(hover))
            .child(icon(Icon::ChevronTop, px(24.)).filled(true))
            .tooltip(|_, cx| Tooltip::text("Close folder", cx))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_category(&category, cx)));
        let edge = |bottom: bool, cx: &mut Context<Self>| {
            let target = DropTarget::FolderEdge {
                folder: folder.id.clone(),
                bottom,
            };
            let strip = div()
                .id(ElementId::Name(
                    format!("rail-folder-edge-{}-{bottom}", folder.id).into(),
                ))
                .absolute()
                .left_0()
                .w_full()
                .h(px(8.))
                .map(|el| {
                    if bottom {
                        el.bottom(px(-4.))
                    } else {
                        el.top(px(-4.))
                    }
                });
            self.drop_target(strip, target, theme, cx)
        };
        let top = edge(false, cx);
        let bottom = edge(true, cx);
        v_flex()
            .relative()
            .w(px(TILE))
            .flex_none()
            .items_center()
            .py(px(4.))
            .gap(px(8.))
            .rounded(px(14.))
            .bg(folder_fill(theme))
            .border_1()
            .border_color(folder_line(theme))
            .child(close)
            .children(elements)
            .child(top)
            .child(bottom)
            .into_any_element()
    }

    /// Lets `tile` be dragged as `dragged` and take drops as `target`.
    pub(super) fn drag_and_drop(
        &self,
        tile: Stateful<gpui::Div>,
        dragged: Dragged,
        target: DropTarget,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let state = self.state.read(cx);
        let ghost: Vec<GhostSpace> = match &dragged {
            Dragged::Space { id, .. } => state
                .spaces
                .iter()
                .filter(|space| &space.id == id)
                .map(GhostSpace::of)
                .collect(),
            Dragged::Folder(id) => space_order::rail_items(&state.space_order, &state.spaces)
                .iter()
                .find_map(|item| match item {
                    RailItem::Folder(folder) if &folder.id == id => Some(
                        folder_spaces(folder, &state.spaces)
                            .into_iter()
                            .map(GhostSpace::of)
                            .collect(),
                    ),
                    _ => None,
                })
                .unwrap_or_default(),
        };
        let tile = tile.on_drag(
            dragged,
            move |_, _: Point<Pixels>, _: &mut Window, cx: &mut gpui::App| {
                let spaces = ghost.clone();
                cx.new(|_| DragGhost { spaces })
            },
        );
        self.drop_target(tile, target, theme, cx)
    }

    /// Lets `element` take a dragged tile as `target`, showing where it
    /// would land: a line above or below it, or an outline around it.
    fn drop_target(
        &self,
        element: Stateful<gpui::Div>,
        target: DropTarget,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let hint = self
            .rail_tiles
            .drop_hint
            .as_ref()
            .filter(|(on, _)| *on == target && cx.has_active_drag())
            .map(|(_, zone)| *zone);
        // A folder's edge strips reach 4 px out of it already; a tile's line
        // sits in the middle of the 8 px gap.
        let gap = if matches!(target, DropTarget::FolderEdge { .. }) {
            px(-4.)
        } else {
            px(-(8. + DROP_LINE) / 2.)
        };
        let for_move = target.clone();
        element
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<Dragged>, _, cx| {
                    let target = &for_move;
                    let bounds = event.bounds;
                    let inside = bounds.contains(&event.event.position);
                    let next = event
                        .dragged_item()
                        .downcast_ref::<Dragged>()
                        .filter(|dragged| inside && space_order::can_drop(dragged, target))
                        .map(|_| {
                            let y = f32::from(event.event.position.y - bounds.top());
                            let zone =
                                space_order::zone_at(target, y, f32::from(bounds.size.height));
                            (target.clone(), zone)
                        });
                    let hint = &mut this.rail_tiles.drop_hint;
                    let mine = hint.as_ref().is_some_and(|(on, _)| on == target);
                    if (inside || mine) && *hint != next {
                        *hint = next;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(move |this, dragged: &Dragged, _, cx| {
                let hint = this.rail_tiles.drop_hint.take();
                cx.notify();
                if let Some((on, zone)) = hint.filter(|(on, _)| *on == target) {
                    this.drop_on_rail(dragged, &on, zone, cx);
                }
            }))
            .children(hint.map(|zone| drop_marker(zone, gap, theme.success)))
    }

    /// Stores the rail with `dragged` dropped on `target`.
    fn drop_on_rail(
        &mut self,
        dragged: &Dragged,
        target: &DropTarget,
        zone: Zone,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.read(cx);
        let items = space_order::rail_items(&state.space_order, &state.spaces);
        let Some(next) = space_order::apply_drop(&items, dragged, target, zone, &new_folder_id())
        else {
            return;
        };
        self.state
            .update(cx, |state, cx| state.save_space_order(next, cx));
    }

    /// "Unpin": takes a pinned sub-space off the rail.
    pub(super) fn unpin_space(&mut self, space_id: &str, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if !space_order::offers_unpin(space_id, &state.spaces) {
            return;
        }
        let items = space_order::rail_items(&state.space_order, &state.spaces);
        let next = space_order::unpin(&items, space_id);
        self.state
            .update(cx, |state, cx| state.save_space_order(next, cx));
    }
}

/// The spaces of `folder` that are joined, in its order.
fn folder_spaces<'a>(folder: &SpaceFolder, spaces: &'a [SpaceSummary]) -> Vec<&'a SpaceSummary> {
    let mut seen = HashSet::new();
    folder
        .content
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .filter_map(|id| spaces.iter().find(|space| &space.id == id))
        .collect()
}

/// A folder's fill: folds `SurfaceVariant.Container` at 72 %.
fn folder_fill(theme: &Theme) -> Hsla {
    theme.surface_variant.opacity(0.72)
}

/// A folder's edge: the previous client's `--diddy-border`, the card line at
/// 55 %.
fn folder_line(theme: &Theme) -> Hsla {
    theme.card_line.opacity(0.55)
}

/// A closed folder's face: small avatars of its first spaces, two by two
/// (folds `SidebarAvatar size="200"`, 16 px with 6 px corners).
fn folder_preview<'a>(
    spaces: impl IntoIterator<Item = &'a SpaceSummary>,
    theme: &Theme,
) -> AnyElement {
    h_flex()
        .size(px(TILE))
        .p(px(4.))
        .flex_wrap()
        .items_start()
        .content_start()
        .gap(px(2.))
        .rounded(px(12.))
        .bg(folder_fill(theme))
        .border_1()
        .border_color(folder_line(theme))
        .children(spaces.into_iter().take(FOLDER_PREVIEW).map(|space| {
            Avatar::new(space.name.clone())
                .seed(space.id.clone())
                .image(space.avatar_url.clone())
                .tinted()
                .letters(2)
                .radius(px(6.))
                .size(px(16.))
        }))
        .into_any_element()
}

/// Where a dragged tile would land, in the previous client's success colour:
/// a line `offset` above or below the target (in the gap between two
/// tiles), or an outline around it.
fn drop_marker(zone: Zone, offset: Pixels, color: Hsla) -> AnyElement {
    let marker = div().absolute();
    match zone {
        Zone::Above | Zone::Below => {
            let line = marker.left_0().w_full().h(px(DROP_LINE)).bg(color);
            if zone == Zone::Above {
                line.top(offset)
            } else {
                line.bottom(offset)
            }
        }
        Zone::Into => marker
            .top(px(-3.))
            .left(px(-3.))
            .right(px(-3.))
            .bottom(px(-3.))
            .rounded(px(14.))
            .border(px(DROP_LINE))
            .border_color(color),
    }
    .into_any_element()
}

/// A space as the drag ghost shows it.
#[derive(Clone)]
struct GhostSpace {
    id: String,
    name: String,
    avatar_url: Option<String>,
}

impl GhostSpace {
    fn of(space: &SpaceSummary) -> Self {
        Self {
            id: space.id.clone(),
            name: space.name.clone(),
            avatar_url: space.avatar_url.clone(),
        }
    }
}

/// What follows the pointer while a tile is dragged: the space's avatar, or
/// a closed folder's face.
struct DragGhost {
    spaces: Vec<GhostSpace>,
}

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let face = match self.spaces.as_slice() {
            [space] => Avatar::new(space.name.clone())
                .seed(space.id.clone())
                .image(space.avatar_url.clone())
                .tinted()
                .letters(2)
                .radius(px(12.))
                .size(px(TILE))
                .into_any_element(),
            spaces => {
                let summaries: Vec<SpaceSummary> = spaces
                    .iter()
                    .map(|space| SpaceSummary {
                        id: space.id.clone(),
                        name: space.name.clone(),
                        avatar_url: space.avatar_url.clone(),
                        topic: None,
                        parent_ids: Vec::new(),
                        children: Vec::new(),
                    })
                    .collect();
                folder_preview(&summaries, &theme)
            }
        };
        // GPUI keeps it where the tile was grabbed.
        div().opacity(0.85).child(face)
    }
}
