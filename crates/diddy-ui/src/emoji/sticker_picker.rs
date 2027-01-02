//! The sticker board, built like the emoji picker: search, a button for each
//! pack, one virtualized list of all packs and the name under the pointer.

use std::path::PathBuf;
use std::rc::Rc;

use crate::native::FieldKind;
use crate::theme::img;
use diddy_core::{StickerPack, StickerRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, ImageSource, KeyDownEvent,
    ListAlignment, ListOffset, ListState, Render, SharedString, WeakEntity, Window, div, list, px,
};

use super::grid::{self, Direction, Row};
use super::{loaded_recents, prepare_recents, record_recent, ui};
use crate::components::{
    Button, EmptyState, IconButton, IconButtonSize, InputDown, InputEvent, InputLeft, InputRight,
    InputUp, TextInput, h_flex, skeleton, v_flex,
};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

const COLUMNS: usize = 3;
const CELL: f32 = 110.;
const PICTURE: f32 = 92.;
const TITLE: f32 = 28.;
/// Under the search field and the pack buttons, as high as the emoji list.
const LIST: f32 = 300.;
/// "Recent" is this many stickers at most: two full rows.
const RECENT_LIMIT: usize = 2 * COLUMNS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StickerPickerEvent {
    /// `more`: chosen with Shift, so the board stays.
    Picked { sticker: StickerRef, more: bool },
}

/// The packs the sticker board shows: those with at least one sticker (the
/// core also lists packs that only hold custom emoji).
pub fn sticker_board_packs(packs: Vec<StickerPack>) -> Vec<StickerPack> {
    packs
        .into_iter()
        .filter(|pack| !pack.stickers.is_empty())
        .collect()
}

/// The stickers of each pack whose name or shortcode holds `query`, as
/// indices into the pack. A pack whose name matches keeps them all.
fn matching(packs: &[StickerPack], query: &str) -> Vec<Vec<usize>> {
    let query = query.trim().to_lowercase();
    let holds = |text: &str| text.to_lowercase().contains(&query);
    packs
        .iter()
        .map(|pack| {
            let whole = holds(pack.label());
            (0..pack.stickers.len())
                .filter(|index| {
                    let sticker = &pack.stickers[*index];
                    whole || holds(&sticker.body) || holds(&sticker.shortcode)
                })
                .collect()
        })
        .collect()
}

/// The stickers of the history `keys` that one of `packs` has, as pack and
/// sticker.
fn recent_stickers(packs: &[StickerPack], keys: &[String]) -> Vec<(usize, usize)> {
    keys.iter()
        .filter_map(|key| {
            packs.iter().enumerate().find_map(|(pack, known)| {
                let at = known
                    .stickers
                    .iter()
                    .position(|sticker| sticker.mxc_uri == *key)?;
                Some((pack, at))
            })
        })
        .take(RECENT_LIMIT)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Recent,
    Pack(usize),
}

#[derive(Default)]
struct Grid {
    sections: Vec<Kind>,
    /// Pack and sticker.
    cells: Vec<(usize, usize)>,
    rows: Vec<Row>,
}

impl Grid {
    /// "Recent" from the history `recents`, if not searching, then the packs.
    fn build(packs: &[StickerPack], query: &str, recents: &[String]) -> Self {
        let mut sections = Vec::new();
        if query.trim().is_empty() {
            let recent = recent_stickers(packs, recents);
            if !recent.is_empty() {
                sections.push((Kind::Recent, recent));
            }
        }
        sections.extend(
            matching(packs, query)
                .into_iter()
                .enumerate()
                .map(|(pack, stickers)| {
                    let cells: Vec<_> = stickers.into_iter().map(|at| (pack, at)).collect();
                    (Kind::Pack(pack), cells)
                }),
        );
        let lens: Vec<usize> = sections.iter().map(|(_, cells)| cells.len()).collect();
        let mut grid = Grid {
            rows: grid::rows(&lens, COLUMNS, true),
            ..Grid::default()
        };
        for (kind, cells) in sections {
            grid.sections.push(kind);
            grid.cells.extend(cells);
        }
        grid
    }

    fn section_of(&self, kind: Kind) -> Option<(usize, usize)> {
        let section = self.sections.iter().position(|other| *other == kind)?;
        Some((section, grid::title_row(&self.rows, section)?))
    }
}

pub struct StickerPicker {
    packs: Rc<Vec<StickerPack>>,
    search_input: Entity<TextInput>,
    query: String,
    recents_path: PathBuf,
    /// The history as it was when first read, kept while the board is open:
    /// a pick must not move the list under the pointer.
    recents: Option<Vec<String>>,
    /// Whether "Recent" has anything in it.
    has_recent: bool,
    grid: Option<Rc<Grid>>,
    list: ListState,
    selected: Option<usize>,
    hovered: Option<usize>,
    jumped: Option<usize>,
    /// The packs are still being fetched.
    loading: bool,
    /// Draws its own border and background; off inside the emoji board.
    framed: bool,
}

impl EventEmitter<StickerPickerEvent> for StickerPicker {}

impl StickerPicker {
    /// A board whose packs arrive later, see [`StickerPicker::set_packs`].
    pub fn loading(
        recents: impl Into<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Search stickers"))
                .bare(true)
        });
        cx.subscribe(
            &search_input,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.query = this.search_input.read(cx).value().to_owned();
                    this.rebuild(cx);
                }
                InputEvent::PressEnter { shift, .. } => this.pick_selected(*shift, cx),
                _ => {}
            },
        )
        .detach();
        let recents_path = recents.into();
        prepare_recents(recents_path.clone(), cx);
        Self {
            packs: Rc::default(),
            search_input,
            query: String::new(),
            recents_path,
            recents: None,
            has_recent: false,
            grid: None,
            list: ListState::new(0, ListAlignment::Top, px(110.)),
            selected: None,
            hovered: None,
            jumped: None,
            loading: true,
            framed: true,
        }
    }

    /// Leaves the border and background to the owner, like the emoji board.
    pub fn unframed(mut self) -> Self {
        self.framed = false;
        self
    }

    /// Puts the search field in focus.
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::Focusable as _;
        crate::components::focus::offer(&self.search_input.focus_handle(cx), window, cx);
    }

    pub fn set_packs(&mut self, packs: Vec<StickerPack>, cx: &mut Context<Self>) {
        self.packs = Rc::new(sticker_board_packs(packs));
        self.loading = false;
        self.rebuild(cx);
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.grid = None;
        self.selected = None;
        self.hovered = None;
        self.jumped = None;
        cx.notify();
    }

    fn grid(&mut self, cx: &mut Context<Self>) -> Rc<Grid> {
        if self.recents.is_none()
            && let Some(recents) = loaded_recents(self.recents_path.clone(), cx)
        {
            self.recents = Some(recents);
            // A search has no "Recent", and keeps its selection.
            if self.query.trim().is_empty() {
                self.rebuild(cx);
            }
        }
        if let Some(grid) = &self.grid {
            return grid.clone();
        }
        let recents = self.recents.as_deref().unwrap_or_default();
        let grid = Rc::new(Grid::build(&self.packs, &self.query, recents));
        if self.query.trim().is_empty() {
            self.has_recent = grid.sections.first() == Some(&Kind::Recent);
        }
        // Enter picks the first hit of a search.
        self.selected = (!self.query.trim().is_empty() && !grid.cells.is_empty()).then_some(0);
        self.list.reset(grid.rows.len());
        self.grid = Some(grid.clone());
        grid
    }

    fn pick(&mut self, cell: usize, more: bool, cx: &mut Context<Self>) {
        let sticker = self
            .grid
            .as_ref()
            .and_then(|grid| grid.cells.get(cell))
            .and_then(|(pack, at)| self.packs.get(*pack)?.stickers.get(*at))
            .cloned();
        if let Some(sticker) = sticker {
            record_recent(self.recents_path.clone(), &sticker.mxc_uri, cx);
            cx.emit(StickerPickerEvent::Picked { sticker, more });
        }
    }

    fn pick_selected(&mut self, more: bool, cx: &mut Context<Self>) {
        if let Some(cell) = self.selected {
            self.pick(cell, more, cx);
        }
    }

    fn step(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let grid = self.grid(cx);
        if grid.cells.is_empty() {
            return;
        }
        let cell = self.selected.map_or_else(
            || grid::first_visible(&grid.rows, self.list.logical_scroll_top().item_ix),
            |cell| grid::step(&grid.rows, cell, direction),
        );
        self.selected = Some(cell);
        self.hovered = None;
        if let Some(row) = grid::row_of(&grid.rows, cell) {
            if row > 0 && matches!(grid.rows[row - 1], Row::Title(_)) {
                self.list.scroll_to_reveal_item(row - 1);
            }
            self.list.scroll_to_reveal_item(row);
        }
        cx.notify();
    }

    fn jump(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        // The results of a search have no "Recent".
        if kind == Kind::Recent && !self.query.is_empty() {
            self.clear_search(window, cx);
        }
        let grid = self.grid(cx);
        let Some((section, row)) = grid.section_of(kind) else {
            return;
        };
        self.list.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: px(0.),
        });
        self.selected = None;
        self.hovered = None;
        self.jumped = Some(section);
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.query.clear();
        self.rebuild(cx);
        self.focus_search(window, cx);
    }

    /// Keys that no field took.
    fn handle_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let direction = match event.keystroke.key.as_str() {
            "left" => Direction::Left,
            "right" => Direction::Right,
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => return,
        };
        cx.stop_propagation();
        self.step(direction, cx);
    }

    fn pack_row(&self, grid: &Grid, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = Some(cx.entity_id());
        let at_end = grid
            .rows
            .len()
            .checked_sub(1)
            .is_some_and(|last| self.list.item_is_below_viewport(last) == Some(false));
        let shown = grid::shown_section(
            &grid.rows,
            self.list.logical_scroll_top().item_ix,
            at_end,
            self.jumped,
        )
        .and_then(|section| grid.sections.get(section).copied());
        let mut buttons = Vec::new();
        if self.has_recent {
            buttons.push(
                IconButton::new(
                    "sticker-recent",
                    Icon::RecentClock,
                    diddy_i18n::t!("Recent"),
                )
                .active(shown == Some(Kind::Recent))
                .on_click({
                    let this = cx.weak_entity();
                    move |_, window, cx| {
                        this.update(cx, |this, cx| this.jump(Kind::Recent, window, cx))
                            .ok();
                    }
                })
                .into_any_element(),
            );
        }
        for (index, pack) in self.packs.iter().enumerate() {
            let kind = Kind::Pack(index);
            let picture = pack
                .avatar_for_stickers()
                .and_then(|uri| crate::images::thumbnail(uri, 20, view, cx));
            buttons.push(ui::picture_button(
                ("sticker-pack", index),
                picture,
                Icon::Sticker,
                pack.label().to_owned(),
                shown == Some(kind),
                cx.theme(),
                cx.listener(move |this, _, window, cx| this.jump(kind, window, cx)),
            ));
        }
        ui::button_row("sticker-packs", buttons, cx.theme())
    }

    fn rows(&self, grid: Rc<Grid>, height: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let packs = self.packs.clone();
        let selected = self.selected;
        let view = cx.entity_id();
        list(self.list.clone(), move |index, _window, cx| {
            match grid.rows.get(index) {
                Some(Row::Title(section)) => {
                    let title: SharedString = match grid.sections[*section] {
                        Kind::Recent => diddy_i18n::t!("Recent").into(),
                        Kind::Pack(pack) => packs[pack].label().to_owned().into(),
                    };
                    ui::section_title(title, fs(TITLE), cx.theme())
                }
                Some(Row::Cells(cells)) => {
                    let mut row = h_flex().h(px(CELL)).w_full().px(px(8.));
                    for at in cells.clone() {
                        let (pack, sticker) = grid.cells[at];
                        row = row.child(cell(
                            at,
                            &packs[pack].stickers[sticker],
                            selected == Some(at),
                            this.clone(),
                            view,
                            cx,
                        ));
                    }
                    for _ in cells.len()..COLUMNS {
                        row = row.child(div().flex_1().min_w_0());
                    }
                    row.into_any_element()
                }
                None => div().into_any_element(),
            }
        })
        .w_full()
        .h(height)
        .into_any_element()
    }

    fn footer(&self, grid: &Grid, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let preview = self
            .hovered
            .or(self.selected)
            .and_then(|at| grid.cells.get(at))
            .and_then(|(pack, at)| {
                let pack = self.packs.get(*pack)?;
                Some((
                    pack.stickers.get(*at)?.body.clone(),
                    pack.label().to_owned(),
                ))
            });
        v_flex()
            .flex_none()
            .h(fs(48.))
            .px(px(12.))
            .justify_center()
            .border_t_1()
            .border_color(theme.border)
            .map(|el| match preview {
                Some((name, pack)) => el
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::BODY))
                            .line_height(fs(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::CAPTION2))
                            .line_height(fs(15.))
                            .text_color(theme.muted_foreground)
                            .child(pack),
                    ),
                None => el.child(
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!(
                            "Pick a sticker to send it. Shift+click for several."
                        )),
                ),
            })
    }
}

fn cell(
    at: usize,
    sticker: &StickerRef,
    selected: bool,
    picker: WeakEntity<StickerPicker>,
    view: gpui::EntityId,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme();
    let (hover, pressed, chosen) = (theme.ghost_hover, theme.ghost_active, theme.list_active);
    let picture = crate::images::emoticon(&sticker.mxc_uri, PICTURE as u32, Some(view), cx);
    let hover_picker = picker.clone();
    div()
        .id(("sticker", at))
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .when(selected, |el| el.bg(chosen))
        .hover(move |el| el.bg(hover))
        .active(move |el| el.bg(pressed))
        .children(picture.map(|image| img(ImageSource::from(image)).size(px(PICTURE))))
        .on_hover(move |hovered, _, cx| {
            hover_picker
                .update(cx, |this, cx| {
                    let next = if *hovered {
                        Some(at)
                    } else {
                        this.hovered.filter(|other| *other != at)
                    };
                    if next != this.hovered {
                        this.hovered = next;
                        cx.notify();
                    }
                })
                .ok();
        })
        .on_click(move |event, _, cx| {
            let more = event.modifiers().shift;
            picker.update(cx, |this, cx| this.pick(at, more, cx)).ok();
        })
        .into_any_element()
}

impl Render for StickerPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let grid = self.grid(cx);
        let theme = cx.theme().clone();
        let height = px(grid::list_height(
            window.viewport_size().height.into(),
            f32::from(window.rem_size()) / 16.,
            LIST,
        ));
        let search = ui::search_field(
            self.search_input.clone(),
            (!self.query.is_empty()).then(|| {
                IconButton::new(
                    "sticker-search-clear",
                    Icon::Cross,
                    diddy_i18n::t!("Clear search"),
                )
                .size(IconButtonSize::Small)
                .on_click({
                    let this = cx.weak_entity();
                    move |_, window, cx| {
                        this.update(cx, |this, cx| this.clear_search(window, cx))
                            .ok();
                    }
                })
                .into_any_element()
            }),
            &theme,
        );
        let packs = self.pack_row(&grid, cx);
        let body = if self.loading {
            v_flex()
                .h(height)
                .p(px(16.))
                .gap(px(16.))
                .overflow_hidden()
                .children((0..2).map(|_| {
                    h_flex()
                        .gap(px(16.))
                        .children((0..COLUMNS).map(|_| skeleton(px(92.), px(92.), &theme)))
                }))
                .into_any_element()
        } else if self.packs.is_empty() {
            v_flex()
                    .h(height)
                    .justify_center()
                    .child(
                        EmptyState::new(Icon::Sticker, diddy_i18n::t!("No Sticker Packs!"))
                            .text(diddy_i18n::t!("Add sticker packs in your settings, or in the settings of a room or space."))
                            .compact()
                            .action(
                                Button::new("sticker-settings", diddy_i18n::t!("Open Settings"))
                                    .secondary()
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(Box::new(crate::OpenSettings), cx);
                                    }),
                            ),
                    )
                    .into_any_element()
        } else if grid.cells.is_empty() {
            v_flex()
                .h(height)
                .justify_center()
                .child(
                    EmptyState::new(Icon::Search, diddy_i18n::t!("No stickers found"))
                        .compact()
                        .action(
                            Button::new("sticker-no-hits", diddy_i18n::t!("Clear search"))
                                .secondary()
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.clear_search(window, cx)
                                    }),
                                ),
                        ),
                )
                .into_any_element()
        } else {
            self.rows(grid.clone(), height, cx)
        };
        // Without packs there is nothing to jump to or to name.
        let empty = !self.loading && self.packs.is_empty();
        // A finger rests on nothing, so a phone has no preview at the foot.
        let footer = theme.cell.is_none().then(|| self.footer(&grid, cx));
        let board = ui::board(&theme)
            .capture_action(cx.listener(|this, _: &InputLeft, _, cx| {
                cx.stop_propagation();
                this.step(Direction::Left, cx);
            }))
            .capture_action(cx.listener(|this, _: &InputRight, _, cx| {
                cx.stop_propagation();
                this.step(Direction::Right, cx);
            }))
            .capture_action(cx.listener(|this, _: &InputUp, _, cx| {
                cx.stop_propagation();
                this.step(Direction::Up, cx);
            }))
            .capture_action(cx.listener(|this, _: &InputDown, _, cx| {
                cx.stop_propagation();
                this.step(Direction::Down, cx);
            }))
            .on_key_down(cx.listener(Self::handle_key))
            .text_color(theme.foreground)
            .child(search)
            .when(!empty, |el| el.child(packs))
            .child(body)
            .when(!empty, |el| el.children(footer));
        if !self.framed {
            return board.into_any_element();
        }
        ui::frame(board, &theme).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(id: &str, stickers: &[&str], emoticons: usize) -> StickerPack {
        let image = |body: &str| StickerRef {
            mxc_uri: "mxc://s/x".into(),
            body: body.into(),
            ..StickerRef::default()
        };
        StickerPack {
            id: id.into(),
            name: id.into(),
            stickers: stickers.iter().map(|body| image(body)).collect(),
            emoticons: vec![image("e"); emoticons],
            ..StickerPack::default()
        }
    }

    #[test]
    fn board_shows_only_packs_with_stickers() {
        let packs = sticker_board_packs(vec![
            pack("a", &["x"], 0),
            pack("b", &[], 3),
            pack("c", &["y", "z"], 2),
        ]);
        let ids: Vec<_> = packs.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
    }

    #[test]
    fn the_search_looks_at_stickers_and_pack_names() {
        let packs = [
            pack("Cats", &["wave", "Sleep"], 0),
            pack("Dogs", &["sleepy dog", "run"], 0),
        ];
        assert_eq!(matching(&packs, "sleep"), [vec![1], vec![0]]);
        assert_eq!(matching(&packs, "cats"), [vec![0, 1], vec![]]);
        // A search has no "Recent".
        let recents = ["mxc://s/x".to_owned()];
        let grid = Grid::build(&packs, "run", &recents);
        assert_eq!(grid.cells, [(1, 1)]);
        assert_eq!(grid.rows, [Row::Title(1), Row::Cells(0..1)]);
    }

    #[test]
    fn recent_comes_first_and_its_buttons_still_jump_to_their_section() {
        let with = |codes: &[&str]| StickerPack {
            stickers: codes
                .iter()
                .map(|code| StickerRef {
                    mxc_uri: format!("mxc://s/{code}"),
                    ..StickerRef::default()
                })
                .collect(),
            ..StickerPack::default()
        };
        let packs = [with(&["a", "b"]), with(&["c", "d", "e", "f", "g", "h"])];
        let keys: Vec<String> = ["gone", "c", "a", "d", "e", "f", "g", "h"]
            .into_iter()
            .map(|code| format!("mxc://s/{code}"))
            .collect();
        let grid = Grid::build(&packs, "", &keys);
        // Those of no pack here do not count towards the two rows.
        assert_eq!(
            grid.cells[..RECENT_LIMIT],
            [(1, 0), (0, 0), (1, 1), (1, 2), (1, 3), (1, 4)]
        );
        assert_eq!(grid.sections, [Kind::Recent, Kind::Pack(0), Kind::Pack(1)]);
        assert_eq!(grid.section_of(Kind::Recent), Some((0, 0)));
        assert_eq!(grid.section_of(Kind::Pack(0)), Some((1, 3)));
        assert_eq!(grid.section_of(Kind::Pack(1)), Some((2, 5)));
        let grid = Grid::build(&packs, "", &[]);
        assert_eq!(grid.section_of(Kind::Recent), None);
        assert_eq!(grid.section_of(Kind::Pack(0)), Some((0, 0)));
    }
}
