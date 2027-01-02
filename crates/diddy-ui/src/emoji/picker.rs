//! The emoji picker: search, a button for each section, one virtualized list
//! of all sections and a footer that names the emoji under the pointer.

use std::cell::OnceCell;
use std::path::PathBuf;
use std::rc::Rc;

use diddy_core::settings::EmojiTone;
use diddy_core::{Mention, StickerPack};
use emojis::{Emoji, SkinTone};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, ImageSource, KeyDownEvent,
    ListAlignment, ListOffset, ListState, Render, SharedString, WeakEntity, Window, div, list, px,
};

use super::grid::{self, Direction, Row};
use super::{EmojiCategory, group_for_tab, loaded_recents, prepare_recents, record_recent};
use super::{drawn, in_tone, search_with_skin_tone, skin_tone, ui};
use crate::components::{
    Button, EmptyState, IconButton, IconButtonSize, InputDown, InputEvent, InputLeft, InputRight,
    InputUp, TextInput, Tooltip, h_flex, motion, v_flex,
};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

const COLUMNS: usize = 9;
const CELL: f32 = 36.;
const TITLE: f32 = 28.;
const LIST: f32 = 300.;
/// How high the preview under the grid is.
const PREVIEW: f32 = 48.;
const SEARCH_LIMIT: usize = 180;
/// "Recent" is this many emoji at most: three full rows.
const RECENT_LIMIT: usize = 3 * COLUMNS;

const GROUPS: [(EmojiCategory, &str, Icon); 9] = [
    (
        EmojiCategory::Smileys,
        diddy_i18n::t_mark!("Smileys"),
        Icon::Smile,
    ),
    (
        EmojiCategory::People,
        diddy_i18n::t_mark!("People"),
        Icon::User,
    ),
    (
        EmojiCategory::Animals,
        diddy_i18n::t_mark!("Animals"),
        Icon::Leaf,
    ),
    (EmojiCategory::Food, diddy_i18n::t_mark!("Food"), Icon::Cup),
    (
        EmojiCategory::Activities,
        diddy_i18n::t_mark!("Activities"),
        Icon::Ball,
    ),
    (
        EmojiCategory::Travel,
        diddy_i18n::t_mark!("Travel"),
        Icon::Globe,
    ),
    (
        EmojiCategory::Objects,
        diddy_i18n::t_mark!("Objects"),
        Icon::Bulb,
    ),
    (
        EmojiCategory::Symbols,
        diddy_i18n::t_mark!("Symbols"),
        Icon::Peace,
    ),
    (
        EmojiCategory::Flags,
        diddy_i18n::t_mark!("Flags"),
        Icon::Flag,
    ),
];

const TONES: [(EmojiTone, &str); 6] = [
    (EmojiTone::Default, diddy_i18n::t_mark!("Default")),
    (EmojiTone::Light, diddy_i18n::t_mark!("Light")),
    (EmojiTone::MediumLight, diddy_i18n::t_mark!("Medium light")),
    (EmojiTone::Medium, diddy_i18n::t_mark!("Medium")),
    (EmojiTone::MediumDark, diddy_i18n::t_mark!("Medium dark")),
    (EmojiTone::Dark, diddy_i18n::t_mark!("Dark")),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmojiPickerEvent {
    /// `more`: chosen with Shift, so whoever opened the picker keeps it open.
    Picked {
        emoji: PickedEmoji,
        more: bool,
    },
    Dismissed,
}

/// A custom emoji of one of the packs given to [`EmojiPicker::set_packs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomEmojiPicked {
    /// Without the colons.
    pub shortcode: String,
    pub mxc_uri: String,
}

/// What was chosen in a picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickedEmoji {
    Standard(String),
    Custom(CustomEmojiPicked),
}

impl PickedEmoji {
    /// The key of a reaction with it, and the name that goes along with the
    /// picture of a custom emoji.
    pub fn reaction(&self) -> (String, Option<String>) {
        match self {
            Self::Standard(emoji) => (emoji.clone(), None),
            Self::Custom(custom) => (custom.mxc_uri.clone(), Some(custom.shortcode.clone())),
        }
    }

    /// What it adds to a text. A custom emoji stands there as `:party:`, and
    /// `mentions` learns the picture for it.
    pub fn write(&self, mentions: &mut Vec<Mention>) -> String {
        match self {
            Self::Standard(emoji) => emoji.clone(),
            Self::Custom(custom) => custom.write(mentions),
        }
    }
}

impl CustomEmojiPicked {
    /// See [`PickedEmoji::write`].
    pub fn write(&self, mentions: &mut Vec<Mention>) -> String {
        let label = format!(":{}:", self.shortcode);
        // One label names one image: the one chosen last.
        mentions.retain(|known| known.label != label);
        let text = format!("{label} ");
        mentions.push(Mention {
            label,
            target: self.mxc_uri.clone(),
        });
        text
    }
}

struct CustomPack {
    name: String,
    picture: Option<String>,
    emoji: Vec<CustomEmojiPicked>,
    // Packs are replaced as a whole. Browsing without searching needs no index.
    lower_shortcodes: OnceCell<Vec<String>>,
}

impl CustomPack {
    fn search_codes(&self) -> &[String] {
        self.lower_shortcodes.get_or_init(|| {
            self.emoji
                .iter()
                .map(|image| image.shortcode.to_lowercase())
                .collect()
        })
    }
}

fn custom_packs(packs: &[StickerPack]) -> Vec<CustomPack> {
    packs
        .iter()
        .filter(|pack| !pack.emoticons.is_empty())
        .map(|pack| CustomPack {
            name: pack.label().to_owned(),
            lower_shortcodes: OnceCell::new(),
            picture: pack
                .avatar_url
                .clone()
                .or_else(|| pack.emoticons.first().map(|image| image.mxc_uri.clone())),
            emoji: pack
                .emoticons
                .iter()
                .map(|image| CustomEmojiPicked {
                    shortcode: image.shortcode.clone(),
                    mxc_uri: image.mxc_uri.clone(),
                })
                .collect(),
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cell {
    Emoji(&'static Emoji),
    Custom { pack: usize, index: usize },
}

/// The cells of "Recent" for the history `keys`: standard emoji in `tone`, and
/// pictures that one of `packs` has.
fn recent_cells(keys: &[String], packs: &[CustomPack], tone: SkinTone) -> Vec<Cell> {
    keys.iter()
        .filter_map(|key| {
            if !key.starts_with("mxc://") {
                return emojis::get(key).map(|emoji| Cell::Emoji(in_tone(emoji, tone)));
            }
            packs.iter().enumerate().find_map(|(pack, custom)| {
                let index = custom
                    .emoji
                    .iter()
                    .position(|image| image.mxc_uri == *key)?;
                Some(Cell::Custom { pack, index })
            })
        })
        .take(RECENT_LIMIT)
        .collect()
}

/// The custom emoji whose shortcode holds `query`, those that start with it
/// first.
fn search_custom(packs: &[CustomPack], query: &str) -> Vec<Cell> {
    let query = query.trim().trim_matches(':').to_lowercase();
    let mut hits: Vec<(bool, Cell)> = Vec::new();
    for (pack, custom) in packs.iter().enumerate() {
        for (index, shortcode) in custom.search_codes().iter().enumerate() {
            if shortcode.contains(&query) {
                hits.push((!shortcode.starts_with(&query), Cell::Custom { pack, index }));
            }
        }
    }
    hits.sort_by_key(|(inside, _)| *inside);
    hits.into_iter().map(|(_, cell)| cell).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Recent,
    Pack(usize),
    Group(EmojiCategory),
    Results,
}

fn rebuild_for_recents(query: &str) -> bool {
    query.trim().is_empty()
}

#[test]
fn recents_do_not_reset_the_selection_in_a_search() {
    assert!(!rebuild_for_recents("frog"));
    assert!(rebuild_for_recents("  "));
}

#[derive(Default)]
struct Grid {
    sections: Vec<(Kind, SharedString)>,
    cells: Vec<Cell>,
    rows: Vec<Row>,
}

impl Grid {
    fn build(sections: Vec<(Kind, SharedString, Vec<Cell>)>) -> Self {
        let lens: Vec<usize> = sections.iter().map(|(_, _, cells)| cells.len()).collect();
        let titles = !matches!(sections.first(), Some((Kind::Results, ..)));
        let mut grid = Grid {
            rows: grid::rows(&lens, COLUMNS, titles),
            ..Grid::default()
        };
        for (kind, title, cells) in sections {
            grid.sections.push((kind, title));
            grid.cells.extend(cells);
        }
        grid
    }

    fn section_of(&self, kind: Kind) -> Option<(usize, usize)> {
        self.sections
            .iter()
            .position(|(other, _)| *other == kind)
            .and_then(|section| grid::title_row(&self.rows, section).map(|row| (section, row)))
    }
}

pub struct EmojiPicker {
    search_input: Entity<TextInput>,
    query: String,
    packs: Rc<Vec<CustomPack>>,
    recents_path: PathBuf,
    /// The history as it was when first read, kept while the picker is open:
    /// a pick must not move the list under the pointer.
    recents: Option<Vec<String>>,
    /// Whether "Recent" has anything in it.
    has_recent: bool,
    /// One emoji is wanted: Shift does not keep the picker open.
    single: bool,
    /// The sections as last built; `None` once the query, tone, recents or
    /// packs changed.
    grid: Option<Rc<Grid>>,
    list: ListState,
    /// The cell the arrow keys are on.
    selected: Option<usize>,
    hovered: Option<usize>,
    /// The section whose button was pressed last.
    jumped: Option<usize>,
    tones_open: bool,
    /// Draws its own border and background; off inside the emoji board.
    framed: bool,
}

impl EventEmitter<EmojiPickerEvent> for EmojiPicker {}

impl EmojiPicker {
    pub fn new(path: impl Into<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        drawn::look_at_fonts(window);
        let search_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Search emoji"))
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
        let recents_path = path.into();
        prepare_recents(recents_path.clone(), cx);
        Self {
            search_input,
            query: String::new(),
            packs: Rc::default(),
            recents_path,
            recents: None,
            has_recent: false,
            single: false,
            grid: None,
            list: ListState::new(0, ListAlignment::Top, px(72.)),
            selected: None,
            hovered: None,
            jumped: None,
            tones_open: false,
            framed: true,
        }
    }

    /// Leaves the border and background to the owner, like the emoji board.
    pub fn unframed(mut self) -> Self {
        self.framed = false;
        self
    }

    /// For a place that takes one emoji: every pick is the only one.
    pub fn set_single(&mut self) {
        self.single = true;
    }

    /// Puts the search field in focus.
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::Focusable as _;
        crate::components::focus::offer(&self.search_input.focus_handle(cx), window, cx);
    }

    /// Shows the custom emoji of `packs`, a section each.
    pub fn set_packs(&mut self, packs: &[StickerPack], cx: &mut Context<Self>) {
        self.packs = Rc::new(custom_packs(packs));
        self.rebuild(cx);
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.grid = None;
        self.selected = None;
        self.hovered = None;
        self.jumped = None;
        cx.notify();
    }

    /// The sections for what is typed, or all of them.
    fn grid(&mut self, cx: &mut Context<Self>) -> Rc<Grid> {
        if self.recents.is_none()
            && let Some(recents) = loaded_recents(self.recents_path.clone(), cx)
        {
            self.recents = Some(recents);
            if rebuild_for_recents(&self.query) {
                self.rebuild(cx);
            }
        }
        if let Some(grid) = &self.grid {
            return grid.clone();
        }
        let tone = super::tone(cx);
        let toned = |emoji: &'static Emoji| Cell::Emoji(in_tone(emoji, tone));
        let mut sections = Vec::new();
        if self.query.trim().is_empty() {
            let recents = self.recents.as_deref().unwrap_or_default();
            let recent = recent_cells(recents, &self.packs, tone);
            self.has_recent = !recent.is_empty();
            sections.push((Kind::Recent, diddy_i18n::t!("Recent").into(), recent));
            for (pack, custom) in self.packs.iter().enumerate() {
                let cells = (0..custom.emoji.len())
                    .map(|index| Cell::Custom { pack, index })
                    .collect();
                sections.push((Kind::Pack(pack), custom.name.clone().into(), cells));
            }
            for (category, label, _) in GROUPS {
                let cells = group_for_tab(category)
                    .into_iter()
                    .flat_map(|group| group.emojis())
                    .filter(|emoji| drawn::is_offered(emoji))
                    .map(toned)
                    .collect();
                let title = diddy_i18n::text(label).into();
                sections.push((Kind::Group(category), title, cells));
            }
        } else {
            let mut cells = search_custom(&self.packs, &self.query);
            cells.extend(
                search_with_skin_tone(&self.query, SEARCH_LIMIT, tone)
                    .into_iter()
                    .map(|hit| Cell::Emoji(hit.emoji)),
            );
            // Enter picks the best hit.
            self.selected = (!cells.is_empty()).then_some(0);
            sections.push((Kind::Results, SharedString::default(), cells));
        }
        let grid = Rc::new(Grid::build(sections));
        self.list.reset(grid.rows.len());
        self.grid = Some(grid.clone());
        grid
    }

    fn pick(&mut self, cell: usize, more: bool, cx: &mut Context<Self>) {
        let Some(cell) = self
            .grid
            .as_ref()
            .and_then(|grid| grid.cells.get(cell).copied())
        else {
            return;
        };
        let (emoji, key) = match cell {
            Cell::Emoji(emoji) => {
                let value = emoji.as_str().to_owned();
                (PickedEmoji::Standard(value.clone()), value)
            }
            Cell::Custom { pack, index } => {
                let Some(image) = self.packs.get(pack).and_then(|pack| pack.emoji.get(index))
                else {
                    return;
                };
                (PickedEmoji::Custom(image.clone()), image.mxc_uri.clone())
            }
        };
        record_recent(self.recents_path.clone(), &key, cx);
        let more = more && !self.single;
        cx.emit(EmojiPickerEvent::Picked { emoji, more });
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
        let cell = match self.selected {
            Some(cell) => grid::step(&grid.rows, cell, direction),
            None => grid::first_visible(&grid.rows, self.list.logical_scroll_top().item_ix),
        };
        self.selected = Some(cell);
        self.hovered = None;
        if let Some(row) = grid::row_of(&grid.rows, cell) {
            // With the title over it, if there is one.
            if row > 0 && matches!(grid.rows[row - 1], Row::Title(_)) {
                self.list.scroll_to_reveal_item(row - 1);
            }
            self.list.scroll_to_reveal_item(row);
        }
        cx.notify();
    }

    fn jump(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query.is_empty() {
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
        self.jumped = Some(section);
        self.selected = None;
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.query.clear();
        self.rebuild(cx);
        self.focus_search(window, cx);
    }

    fn choose_tone(&mut self, tone: EmojiTone, window: &mut Window, cx: &mut Context<Self>) {
        crate::settings::edit(cx, |settings| settings.emoji_skin_tone = tone);
        self.tones_open = false;
        let top = self.list.logical_scroll_top();
        self.rebuild(cx);
        // The rows stay the same, only the tone differs.
        self.grid(cx);
        self.list.scroll_to(top);
        self.focus_search(window, cx);
    }

    /// Escape closes the tone row first, then the picker.
    fn escape(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.tones_open) {
            cx.notify();
        } else {
            cx.emit(EmojiPickerEvent::Dismissed);
        }
    }

    /// Keys that no field took: the arrows while a button has the focus.
    fn handle_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let direction = match event.keystroke.key.as_str() {
            "left" => Direction::Left,
            "right" => Direction::Right,
            "up" => Direction::Up,
            "down" => Direction::Down,
            "escape" => {
                cx.stop_propagation();
                return self.escape(cx);
            }
            _ => return,
        };
        cx.stop_propagation();
        self.step(direction, cx);
    }

    fn category_row(&self, grid: &Grid, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let top = self.list.logical_scroll_top().item_ix;
        // The last row is on screen.
        let at_end = grid
            .rows
            .len()
            .checked_sub(1)
            .is_some_and(|last| self.list.item_is_below_viewport(last) == Some(false));
        let shown = grid::shown_section(&grid.rows, top, at_end, self.jumped)
            .and_then(|section| grid.sections.get(section))
            .map(|(kind, _)| *kind);
        let button = |id: usize, kind: Kind, glyph: Icon, label: &str, cx: &mut Context<Self>| {
            IconButton::new(("emoji-category", id), glyph, label.to_owned())
                .active(shown == Some(kind))
                .disabled(kind == Kind::Recent && !self.has_recent)
                .on_click({
                    let this = cx.weak_entity();
                    move |_, window, cx| {
                        this.update(cx, |this, cx| this.jump(kind, window, cx)).ok();
                    }
                })
                .into_any_element()
        };
        let view = Some(cx.entity_id());
        let mut buttons = vec![button(
            0,
            Kind::Recent,
            Icon::RecentClock,
            diddy_i18n::t!("Recent"),
            cx,
        )];
        for (index, pack) in self.packs.iter().enumerate() {
            let kind = Kind::Pack(index);
            let picture = pack
                .picture
                .as_deref()
                .and_then(|uri| crate::images::thumbnail(uri, 20, view, cx));
            let name = pack.name.clone();
            buttons.push(ui::picture_button(
                ("emoji-pack", index),
                picture,
                Icon::Smile,
                name,
                shown == Some(kind),
                cx.theme(),
                cx.listener(move |this, _, window, cx| this.jump(kind, window, cx)),
            ));
        }
        for (index, (category, label, glyph)) in GROUPS.into_iter().enumerate() {
            buttons.push(button(
                index + 1,
                Kind::Group(category),
                glyph,
                diddy_i18n::text(label),
                cx,
            ));
        }
        ui::button_row("emoji-categories", buttons, cx.theme())
    }

    fn rows(&self, grid: Rc<Grid>, height: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let packs = self.packs.clone();
        let selected = self.selected;
        let view = cx.entity_id();
        list(self.list.clone(), move |index, _window, cx| {
            match grid.rows.get(index) {
                Some(Row::Title(section)) => {
                    ui::section_title(grid.sections[*section].1.clone(), fs(TITLE), cx.theme())
                }
                Some(Row::Cells(cells)) => {
                    let mut row = h_flex().h(fs(CELL)).w_full().px(px(8.));
                    for at in cells.clone() {
                        row = row.child(cell(
                            at,
                            grid.cells[at],
                            &packs,
                            selected == Some(at),
                            this.clone(),
                            view,
                            cx,
                        ));
                    }
                    // A short row keeps the columns of the others.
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
        let theme = cx.theme().clone();
        let view = Some(cx.entity_id());
        let preview = self
            .hovered
            .or(self.selected)
            .and_then(|at| grid.cells.get(at).copied());
        let (picture, name, code) = match preview {
            Some(Cell::Emoji(emoji)) => (
                Some(
                    div()
                        .text_size(fs(24.))
                        .line_height(fs(30.))
                        .child(emoji.as_str())
                        .into_any_element(),
                ),
                super::name(emoji).to_owned(),
                emoji.shortcode().map(|code| format!(":{code}:")),
            ),
            Some(Cell::Custom { pack, index }) => {
                let pack = &self.packs[pack];
                let image = &pack.emoji[index];
                let picture = crate::images::emoticon(&image.mxc_uri, 28, view, cx).map(|image| {
                    crate::theme::img(ImageSource::from(image))
                        .size(px(28.))
                        .into_any_element()
                });
                (
                    picture,
                    format!(":{}:", image.shortcode),
                    Some(pack.name.clone()),
                )
            }
            None => (None, String::new(), None),
        };
        let tones = self.skin_tones(true, cx);
        let hint = preview.is_none();
        let ask = if self.single {
            diddy_i18n::t!("Pick an emoji")
        } else {
            diddy_i18n::t!("Pick an emoji. Shift+click for several.")
        };
        h_flex()
            .relative()
            .flex_none()
            .h(fs(48.))
            .px(px(12.))
            .gap(px(8.))
            .border_t_1()
            .border_color(theme.border)
            .children(picture.map(|picture| div().flex_none().child(picture)))
            .child(v_flex().flex_1().min_w_0().map(|el| {
                if hint {
                    return el.child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(ask),
                    );
                }
                el.child(
                    div()
                        .truncate()
                        .text_size(fs(font_size::BODY))
                        .line_height(fs(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(name),
                )
                .children(code.map(|code| {
                    div()
                        .truncate()
                        .text_size(fs(font_size::CAPTION2))
                        .line_height(fs(15.))
                        .text_color(theme.muted_foreground)
                        .child(code)
                }))
            }))
            .child(tones)
    }

    /// The hand that shows the skin tone, and the row of tones it opens `above` or below it.
    fn skin_tones(&self, above: bool, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme().clone();
        let tone = crate::settings::get(cx).emoji_skin_tone;
        let hand = |tone: EmojiTone| {
            emojis::get("\u{270b}")
                .map(|hand| in_tone(hand, skin_tone(tone)).as_str())
                .unwrap_or("\u{270b}")
        };
        let tone_button = ui::glyph_button("skin-tone", hand(tone), self.tones_open, &theme)
            .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Skin tone"), cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.tones_open = !this.tones_open;
                cx.notify();
            }));
        let tones = self.tones_open.then(|| {
            let choices = TONES
                .into_iter()
                .enumerate()
                .map(|(index, (choice, label))| {
                    ui::glyph_button(("skin-tone", index), hand(choice), choice == tone, &theme)
                        .tooltip(move |_, cx| Tooltip::text(diddy_i18n::text(label), cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_tone(choice, window, cx)
                        }))
                });
            let row = h_flex()
                .p(px(4.))
                .gap(px(2.))
                .rounded(radius::ROW)
                .border_1()
                .border_color(theme.rim)
                .bg(theme.menu)
                .shadow(theme.shadow_2())
                .children(choices);
            div()
                .absolute()
                .map(|el| {
                    if above {
                        el.bottom(gpui::relative(1.)).mb(px(4.))
                    } else {
                        el.top(gpui::relative(1.)).mt(px(4.))
                    }
                })
                .right(px(0.))
                .occlude()
                .child(motion::appear(
                    row,
                    "skin-tones",
                    motion::QUICK,
                    if above {
                        motion::From::Below
                    } else {
                        motion::From::Here
                    },
                ))
        });
        div()
            .relative()
            .flex_none()
            .child(tone_button)
            .children(tones)
    }
}

fn cell(
    at: usize,
    cell: Cell,
    packs: &[CustomPack],
    selected: bool,
    picker: WeakEntity<EmojiPicker>,
    view: gpui::EntityId,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme();
    let (hover, pressed, chosen) = (theme.ghost_hover, theme.ghost_active, theme.list_active);
    let hover_picker = picker.clone();
    let content = match cell {
        Cell::Emoji(emoji) => div()
            .text_size(fs(22.))
            .line_height(fs(28.))
            .child(emoji.as_str())
            .into_any_element(),
        Cell::Custom { pack, index } => {
            let image = &packs[pack].emoji[index];
            match crate::images::emoticon(&image.mxc_uri, 28, Some(view), cx) {
                Some(image) => crate::theme::img(ImageSource::from(image))
                    .size(px(28.))
                    .into_any_element(),
                None => div().size(px(28.)).into_any_element(),
            }
        }
    };
    div()
        .id(("emoji", at))
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::SMALL)
        .cursor_pointer()
        .when(selected, |el| el.bg(chosen))
        .hover(move |el| el.bg(hover))
        .active(move |el| el.bg(pressed))
        .child(content)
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

impl Render for EmojiPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let grid = self.grid(cx);
        let theme = cx.theme().clone();
        let rem = f32::from(window.rem_size());
        // Without a preview at its foot, a phone's grid has that room too.
        let list = if theme.cell.is_some() {
            LIST + PREVIEW
        } else {
            LIST
        };
        let height = px(grid::list_height(
            window.viewport_size().height.into(),
            rem / 16.,
            list,
        ));
        let search = ui::search_field(
            self.search_input.clone(),
            (!self.query.is_empty()).then(|| {
                IconButton::new(
                    "emoji-search-clear",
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
        let categories = self.category_row(&grid, cx);
        let body =
            if grid.cells.is_empty() {
                v_flex()
                    .h(height)
                    .justify_center()
                    .child(
                        EmptyState::new(Icon::Search, diddy_i18n::t!("No emoji found"))
                            .text(diddy_i18n::t!("Try another word, such as “smile”."))
                            .compact()
                            .action(
                                Button::new("emoji-no-hits", diddy_i18n::t!("Clear search"))
                                    .secondary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.clear_search(window, cx)
                                    })),
                            ),
                    )
                    .into_any_element()
            } else {
                self.rows(grid.clone(), height, cx)
            };
        // A finger rests on nothing, so a phone has no preview at the foot; the skin tone
        // stands beside the search.
        let phone = theme.cell.is_some();
        let footer = (!phone).then(|| self.footer(&grid, cx));
        let search = if phone {
            h_flex()
                .flex_none()
                .pr(px(10.))
                .child(div().flex_1().min_w_0().child(search))
                .child(div().pt(px(8.)).child(self.skin_tones(false, cx)))
                .into_any_element()
        } else {
            search.into_any_element()
        };
        let picker = ui::board(&theme)
            .key_context("EmojiPicker")
            // The arrows walk the grid, not the text of the search field.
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
            .child(categories)
            .child(body)
            .children(footer);
        if !self.framed {
            return picker.into_any_element();
        }
        motion::appear(
            ui::frame(picker, &theme),
            "emoji-picker",
            motion::QUICK,
            motion::From::Here,
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::StickerRef;

    fn pack(name: &str, shortcodes: &[&str]) -> StickerPack {
        StickerPack {
            name: name.into(),
            emoticons: shortcodes
                .iter()
                .map(|code| StickerRef {
                    shortcode: (*code).into(),
                    mxc_uri: format!("mxc://s/{code}"),
                    ..StickerRef::default()
                })
                .collect(),
            ..StickerPack::default()
        }
    }

    fn party(mxc: &str) -> CustomEmojiPicked {
        CustomEmojiPicked {
            shortcode: "party".into(),
            mxc_uri: mxc.into(),
        }
    }

    #[test]
    fn recent_has_the_pictures_of_these_packs_only_and_three_rows() {
        let packs = custom_packs(&[pack("A", &["cat"]), pack("B", &["party"])]);
        // Other rooms' pictures are left out before the rows are counted.
        let mut keys: Vec<String> = (0..40).map(|at| format!("mxc://other/{at}")).collect();
        keys.push("mxc://s/party".into());
        keys.push("👋".into());
        keys.extend(
            emojis::iter()
                .take(40)
                .map(|emoji| emoji.as_str().to_owned()),
        );
        let cells = recent_cells(&keys, &packs, SkinTone::Medium);
        assert_eq!(cells.len(), RECENT_LIMIT);
        assert_eq!(cells[0], Cell::Custom { pack: 1, index: 0 });
        assert_eq!(cells[1], Cell::Emoji(emojis::get("👋🏽").unwrap()));
    }

    #[test]
    fn a_reaction_names_the_picture_of_a_custom_emoji() {
        assert_eq!(
            PickedEmoji::Standard("👍".into()).reaction(),
            ("👍".into(), None)
        );
        assert_eq!(
            PickedEmoji::Custom(party("mxc://a/1")).reaction(),
            ("mxc://a/1".into(), Some("party".into()))
        );
    }

    #[test]
    fn a_custom_emoji_brings_its_picture_into_the_text() {
        let mut mentions = Vec::new();
        assert_eq!(
            PickedEmoji::Standard("👍".into()).write(&mut mentions),
            "👍"
        );
        assert!(mentions.is_empty());
        let other = PickedEmoji::Custom(CustomEmojiPicked {
            shortcode: "cat".into(),
            mxc_uri: "mxc://a/9".into(),
        });
        assert_eq!(other.write(&mut mentions), ":cat: ");
        // Another pack has one of the same name: the text can only mean one.
        for mxc in ["mxc://a/1", "mxc://b/2"] {
            assert_eq!(
                PickedEmoji::Custom(party(mxc)).write(&mut mentions),
                ":party: "
            );
        }
        let known: Vec<_> = mentions
            .iter()
            .map(|mention| (mention.label.as_str(), mention.target.as_str()))
            .collect();
        assert_eq!(known, [(":cat:", "mxc://a/9"), (":party:", "mxc://b/2")]);
    }

    #[test]
    fn a_pack_with_custom_emoji_is_a_section_with_a_picture() {
        let packs = custom_packs(&[pack("Stickers only", &[]), pack("Room", &["party"])]);
        assert_eq!(packs.len(), 1);
        assert_eq!(packs[0].name, "Room");
        assert_eq!(packs[0].picture.as_deref(), Some("mxc://s/party"));
    }

    #[test]
    fn custom_search_reuses_unicode_lowercase_without_changing_the_pick() {
        let packs = custom_packs(&[pack("A", &["xİz", "İz", "İZ"])]);
        assert!(packs[0].lower_shortcodes.get().is_none());
        let expected = [
            Cell::Custom { pack: 0, index: 1 },
            Cell::Custom { pack: 0, index: 2 },
            Cell::Custom { pack: 0, index: 0 },
        ];
        assert_eq!(search_custom(&packs, " :İ: "), expected);
        let codes = packs[0].lower_shortcodes.get().unwrap();
        assert_eq!(codes[1], "i\u{307}z");
        assert_eq!(search_custom(&packs, "i\u{307}z"), expected);
        assert!(std::ptr::eq(codes.as_slice(), packs[0].search_codes()));
        assert_eq!(packs[0].emoji[1].shortcode, "İz");
        assert_eq!(packs[0].emoji[1].mxc_uri, "mxc://s/İz");
    }

    #[test]
    fn the_search_finds_custom_emoji_prefixes_first() {
        let packs = custom_packs(&[pack("A", &["sparty", "cat"]), pack("B", &["party"])]);
        assert_eq!(
            search_custom(&packs, ":Par"),
            [
                Cell::Custom { pack: 1, index: 0 },
                Cell::Custom { pack: 0, index: 0 },
            ]
        );
        assert!(search_custom(&packs, "zzz").is_empty());
    }

    #[test]
    fn sections_keep_their_cells_in_order() {
        let hand = emojis::get("\u{270b}")
            .map(Cell::Emoji)
            .into_iter()
            .collect();
        let grid = Grid::build(vec![
            (Kind::Recent, "Recent".into(), Vec::new()),
            (Kind::Pack(0), "Room".into(), hand),
        ]);
        assert_eq!(grid.section_of(Kind::Recent), None);
        assert_eq!(grid.section_of(Kind::Pack(0)), Some((1, 0)));
        assert_eq!(grid.rows, [Row::Title(1), Row::Cells(0..1)]);
        // Search results have no titles.
        let results = Grid::build(vec![(Kind::Results, "".into(), grid.cells.clone())]);
        assert_eq!(results.rows, [Row::Cells(0..1)]);
    }
}
