//! The quick switcher (Ctrl/⌘+K): rooms, people and spaces by name, and the
//! actions one would otherwise look for. The rules are in
//! [`crate::search_model`].

use std::cell::OnceCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Action as _, AnyElement, App, ElementId, Entity, EventEmitter, Focusable, FontWeight,
    HighlightStyle, ScrollHandle, SharedString, StyledText, Window, actions, div, hsla, px,
};

use super::message_search::PendingSearch;
use super::phone;
use super::room_dialogs::RoomDialogs;
use super::settings::OpenSettings;
use super::settings::kit;
use crate::components::motion;
use crate::components::press::press_mark;
use crate::components::{Avatar, InputEvent, TextInput, h_flex, icon, kbd, unread_badge, v_flex};
use crate::explore_model::ExploreTarget;
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::phone_model::let_go::Way;
use crate::search_model::{
    ActionContext, QuickAction, QuickEntry, QuickList, SearchScope, SwitchItem, SwitchKind,
    Visited, entry_row, keep_selected, match_ranges, quick_list, shortcut_label, step_selection,
    switch_subtitle, unread_room_ids,
};
use crate::state::{AppState, Page, StateChange};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

actions!(
    diddy,
    [
        /// Opens the quick switcher, or closes it if it is open.
        ToggleQuickSearch,
        /// Opens the message search for what is on screen.
        FindMessages
    ]
);

/// The switcher is done: something was opened or the user went away. The
/// action, if one was picked, is run by [`run`].
pub struct QuickSearchClosed(pub Option<QuickAction>);

pub struct QuickSearch {
    state: Entity<AppState>,
    input: Entity<TextInput>,
    /// The entry Enter opens, an index into the current entries.
    selected: usize,
    list: OnceCell<Rc<QuickList>>,
    rooms_spaces_revision: u64,
    scroll: ScrollHandle,
}

impl EventEmitter<QuickSearchClosed> for QuickSearch {}

impl QuickSearch {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let rooms_spaces_revision = state.read(cx).rooms_spaces_revision;
        cx.observe(&state, |this, _, cx| this.rooms_changed(cx))
            .detach();
        cx.subscribe(&state, |this, _, change: &StateChange, cx| {
            if *change == StateChange::RoomActivity {
                this.rooms_changed(cx);
            }
        })
        .detach();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Where would you like to go?"))
                .bare(true)
                .text_size(17.);
            // Down arrives as an event instead of moving the cursor.
            input.set_intercept(true);
            input
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.list.take();
                    this.selected = 0;
                    this.scroll.scroll_to_item(0);
                    cx.notify();
                }
                InputEvent::PressDown | InputEvent::PressTab => this.step(1, cx),
                InputEvent::PressUp => this.step(-1, cx),
                InputEvent::PressEnter { .. } => this.open_selected(cx),
                InputEvent::PressEscape => cx.emit(QuickSearchClosed(None)),
                _ => {}
            },
        )
        .detach();
        input.focus_handle(cx).focus(window, cx);
        Self {
            state,
            input,
            selected: 0,
            list: OnceCell::new(),
            rooms_spaces_revision,
            scroll: ScrollHandle::new(),
        }
    }

    /// Searches again if the rooms or spaces are others than those searched.
    fn rooms_changed(&mut self, cx: &mut Context<Self>) {
        let revision = self.state.read(cx).rooms_spaces_revision;
        if std::mem::replace(&mut self.rooms_spaces_revision, revision) != revision {
            if let Some(old) = self.list.take() {
                // A new message can reorder the rooms under the highlight.
                let new = self.list(cx);
                self.selected = keep_selected(&old.entries, &new.entries, self.selected);
            }
            cx.notify();
        }
    }

    fn list(&self, cx: &Context<Self>) -> Rc<QuickList> {
        self.list
            .get_or_init(|| {
                let state = self.state.read(cx);
                let context = ActionContext {
                    invites: state.invites.len(),
                    has_unread_rooms: unread_room_ids(&state.rooms).next().is_some(),
                };
                let visits = Visited {
                    // Under a page it is not on screen.
                    open: state
                        .selected_room
                        .as_deref()
                        .filter(|_| state.page.is_none()),
                    recent: state.recent_rooms(),
                };
                Rc::new(quick_list(
                    &state.rooms,
                    &state.spaces,
                    self.input.read(cx).value(),
                    context,
                    visits,
                ))
            })
            .clone()
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let list = self.list(cx);
        self.selected = step_selection(self.selected, delta, list.entries.len());
        // At the first entry its heading comes into view too.
        let row = if self.selected == 0 {
            0
        } else {
            entry_row(&list.headings, self.selected) + usize::from(shows_no_match(&list))
        };
        self.scroll.scroll_to_item(row);
        cx.notify();
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let list = self.list(cx);
        if let Some(entry) = list.entries.get(self.selected) {
            self.choose(entry.clone(), cx);
        }
    }

    fn choose(&mut self, entry: QuickEntry, cx: &mut Context<Self>) {
        match entry {
            QuickEntry::Open(item) => {
                // Moves the rail to where the room is listed; a space opens
                // its list.
                self.state
                    .update(cx, |state, cx| state.reveal_room(item.id, cx));
                cx.emit(QuickSearchClosed(None));
            }
            QuickEntry::Do(action) => cx.emit(QuickSearchClosed(Some(action))),
        }
    }

    /// The picture or glyph at the start of a row.
    fn leading(&self, item: &SwitchItem, theme: &Theme, cx: &App) -> AnyElement {
        let state = self.state.read(cx);
        // A person's own picture, which the room may not carry.
        let avatar_url = item.avatar_url.clone().or_else(|| {
            let room = state.rooms.iter().find(|room| room.id == item.id)?;
            let profile = room.dm_user_id.as_deref().and_then(|id| state.profile(id));
            room.partner_avatar(profile).map(str::to_owned)
        });
        // A phone has room for pictures, and every room has one there.
        let phone = theme.cell.is_some();
        if !phone && item.kind == SwitchKind::Room && avatar_url.is_none() {
            let glyph = match (item.is_encrypted, item.is_public) {
                (_, true) => Icon::HashGlobe,
                (true, false) => Icon::HashLock,
                _ => Icon::Hash,
            };
            return tile(glyph, false, theme);
        }
        let avatar = Avatar::new(item.name.clone())
            .seed(item.avatar_seed.clone())
            .place_on_phone(crate::avatar_motion_model::AvatarPlace::Chat)
            .image(avatar_url)
            .size(px(if phone { PHONE_PICTURE } else { 24. }));
        let avatar = if phone { avatar } else { avatar.tinted() };
        match item.kind {
            _ if phone => avatar.into_any_element(),
            SwitchKind::Direct => avatar.into_any_element(),
            _ => avatar.radius(radius::SMALL).into_any_element(),
        }
    }

    fn render_entry(
        &self,
        index: usize,
        entry: &QuickEntry,
        needle: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Only the arrow keys select an entry, and a phone has none.
        let phone = theme.cell.is_some();
        let selected = index == self.selected && !phone;
        let mark = HighlightStyle {
            color: Some(theme.primary),
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let marked = |text: String| {
            let ranges = match_ranges(&text, [needle]);
            StyledText::new(text).with_highlights(ranges.into_iter().map(|range| (range, mark)))
        };
        let (leading, label, subtitle, badge): (AnyElement, String, Option<String>, _) = match entry
        {
            QuickEntry::Open(item) => (
                self.leading(item, theme, cx),
                item.name.clone(),
                switch_subtitle(item),
                (item.unread.notifications > 0).then(|| {
                    unread_badge(
                        Some(crate::rail::badge_label(item.unread.notifications).into()),
                        item.unread.highlights > 0,
                        theme,
                    )
                }),
            ),
            QuickEntry::Do(action) => (
                tile(action_icon(action), phone, theme),
                action.label(),
                None,
                None,
            ),
        };
        let hover = theme.list_hover;
        let entry = entry.clone();
        h_flex()
            .id(ElementId::NamedInteger("quick-entry".into(), index as u64))
            .flex_none()
            .w_full()
            .h(if phone { fs(58.) } else { fs(40.) })
            .px(px(8.))
            .gap(px(12.))
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .when(selected, |el| el.bg(theme.primary.opacity(0.16)))
            .when(!selected, |el| el.hover(move |el| el.bg(hover)))
            .when(phone, |el| el.relative().child(press_mark(theme)))
            .child(leading)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .map(|el| {
                        if phone {
                            el.flex_col()
                        } else {
                            el.items_center().gap(px(8.))
                        }
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(if phone { 16. } else { font_size::CALLOUT }))
                            .child(marked(label)),
                    )
                    .children(subtitle.map(|subtitle| {
                        div()
                            .min_w_0()
                            .flex_shrink_1()
                            .truncate()
                            .text_size(fs(if phone { 13. } else { font_size::CAPTION }))
                            .text_color(theme.muted_foreground)
                            .child(marked(subtitle))
                    })),
            )
            .children(badge)
            .when(selected, |el| el.child(kbd("Enter", theme)))
            .on_click(cx.listener(move |this, _, _, cx| this.choose(entry.clone(), cx)))
            .into_any_element()
    }
}

/// Whether a line above the entries says that no room or person matched.
fn shows_no_match(list: &QuickList) -> bool {
    !list.found && !list.query.text.is_empty()
}

fn action_icon(action: &QuickAction) -> Icon {
    match action {
        QuickAction::SearchMessages(_) => Icon::Search,
        QuickAction::CreateRoom => Icon::Plus,
        QuickAction::NewMessage => Icon::Mention,
        QuickAction::JoinAddress => Icon::Link,
        QuickAction::Explore => Icon::Explore,
        QuickAction::Invites => Icon::Mail,
        QuickAction::Notifications => Icon::Bell,
        QuickAction::Saved => Icon::Bookmark,
        QuickAction::MarkAllRead => Icon::CheckTwice,
        QuickAction::Settings => Icon::Setting,
    }
}

/// How large the pictures of a phone's results are.
const PHONE_PICTURE: f32 = 42.;

/// A square with a glyph, where a row has no picture; a circle as large as the pictures on a
/// phone.
fn tile(glyph: Icon, phone: bool, theme: &Theme) -> AnyElement {
    div()
        .size(px(if phone { PHONE_PICTURE } else { 24. }))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .map(|el| {
            if phone {
                el.rounded_full()
            } else {
                el.rounded(radius::SMALL)
            }
        })
        .bg(theme.foreground.opacity(0.07))
        .child(icon(glyph, px(if phone { 20. } else { 14. })))
        .into_any_element()
}

/// Does what was picked in the switcher.
pub fn run(action: &QuickAction, dialogs: &Entity<RoomDialogs>, window: &mut Window, cx: &mut App) {
    let state = AppState::global(cx);
    match action {
        QuickAction::SearchMessages(term) => {
            PendingSearch::set(term.clone(), cx);
            state.update(cx, |state, cx| {
                state.open_page(Page::MessageSearch(SearchScope::Home), cx)
            });
        }
        QuickAction::CreateRoom => {
            dialogs.update(cx, |dialogs, cx| dialogs.open_create(window, cx));
        }
        QuickAction::NewMessage => {
            state.update(cx, |state, cx| state.open_page(Page::CreateChat, cx));
        }
        QuickAction::JoinAddress => {
            dialogs.update(cx, |dialogs, cx| dialogs.open_join(window, cx));
        }
        QuickAction::Explore => {
            state.update(cx, |state, cx| {
                state.open_explore(ExploreTarget::Featured, cx)
            });
        }
        QuickAction::Invites => {
            state.update(cx, |state, cx| state.open_inbox(Page::Invites, cx));
        }
        QuickAction::Notifications => {
            state.update(cx, |state, cx| state.open_inbox(Page::Notifications, cx));
        }
        QuickAction::Saved => {
            state.update(cx, |state, cx| state.open_inbox(Page::Saved, cx));
        }
        QuickAction::MarkAllRead => {
            let state = state.read(cx);
            let ids = unread_room_ids(&state.rooms).cloned().collect();
            let request = state.core().mark_rooms_read(ids);
            cx.spawn(async move |_| {
                if let Err(err) = request.await {
                    tracing::warn!("marking all rooms as read failed: {err:#}");
                }
            })
            .detach();
        }
        QuickAction::Settings => window.dispatch_action(OpenSettings.boxed_clone(), cx),
    }
}

impl Render for QuickSearch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // In the upper part of the window with a fixed top, so the field does
        // not move while the number of results changes.
        let height = window.viewport_size().height;
        let top = (height * 0.14).min(px(160.));
        let max_height = (height - top - px(32.)).min(px(560.));
        let theme = cx.theme().clone();
        let list = self.list(cx);
        // The list shrinks when a room goes away while it is shown.
        self.selected = self.selected.min(list.entries.len().saturating_sub(1));
        let needle = list.query.text.clone();

        let mut rows: Vec<AnyElement> = Vec::with_capacity(list.entries.len() + 6);
        if shows_no_match(&list) {
            rows.push(
                div()
                    .flex_none()
                    .px(px(8.))
                    .py(px(12.))
                    .text_size(fs(font_size::BODY))
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(diddy_i18n::t!(
                        "Nothing matches “{{query}}”.",
                        query = needle.clone()
                    )))
                    .into_any_element(),
            );
        }
        // A phone has its actions on the tabs and buttons; before anything is typed the search
        // shows where one can go.
        let phone = self.state.read(cx).phone;
        let mut headings = list.headings.iter().peekable();
        for (index, entry) in list.entries.iter().enumerate() {
            if phone && needle.is_empty() && matches!(entry, QuickEntry::Do(_)) {
                continue;
            }
            while let Some((_, section)) = headings.next_if(|(at, _)| *at == index) {
                rows.push(
                    h_flex()
                        .flex_none()
                        .h(fs(if phone { 36. } else { 28. }))
                        .px(px(8.))
                        .items_end()
                        .pb(px(if phone { 6. } else { 4. }))
                        .text_size(fs(if phone { 13. } else { font_size::CAPTION2 }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(section.label())
                        .into_any_element(),
                );
            }
            rows.push(self.render_entry(index, entry, &needle, &theme, cx));
        }

        if self.state.read(cx).phone {
            return self.on_phone(rows, cx).into_any_element();
        }

        let key = |label: &'static str| kbd(label, &theme);
        let hint = |keys: Vec<gpui::Div>, text: &'static str| {
            h_flex().flex_none().gap(px(4.)).children(keys).child(text)
        };
        let footer = h_flex()
            .flex_none()
            .flex_wrap()
            .gap(px(12.))
            .px(px(16.))
            .py(px(8.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(fs(font_size::CAPTION2))
            .text_color(theme.muted_foreground)
            .child(hint(vec![key("↑"), key("↓")], diddy_i18n::t!("Navigate")))
            .child(hint(vec![key("Enter")], diddy_i18n::t!("Open")))
            .child(hint(vec![key("Esc")], diddy_i18n::t!("Close")))
            .child(div().flex_1())
            .child(hint(vec![key("#")], diddy_i18n::t!("Rooms")))
            .child(hint(vec![key("@")], diddy_i18n::t!("People")))
            .child(hint(vec![key("*")], diddy_i18n::t!("Spaces")));

        div()
            .id("quick-search")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(top)
            .px(px(16.))
            .occlude()
            .child(phone::dim(hsla(
                0.,
                0.,
                0.,
                if theme.dark { 0.55 } else { 0.35 },
            )))
            .child(
                v_flex()
                    .w(px(600.))
                    .max_w_full()
                    .max_h(max_height)
                    .overflow_hidden()
                    .rounded(radius::CARD)
                    .border_1()
                    .border_color(theme.rim)
                    .bg(theme.popover)
                    .text_color(theme.foreground)
                    .shadow(theme.shadow_3())
                    .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(QuickSearchClosed(None))))
                    .child(
                        h_flex()
                            .flex_none()
                            .h(fs(56.))
                            .px(px(16.))
                            .gap(px(12.))
                            .border_b_1()
                            .border_color(theme.border)
                            .child(icon(Icon::Search, px(20.)).color(theme.muted_foreground))
                            .child(div().flex_1().min_w_0().child(self.input.clone()))
                            .child(kbd(shortcut_label(cfg!(target_os = "macos")), &theme)),
                    )
                    .child(
                        v_flex()
                            .id("quick-search-list")
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(px(8.))
                            .pb(px(8.))
                            .gap(px(2.))
                            .children(rows),
                    )
                    .child(footer),
            )
            .into_any_element()
    }
}

impl QuickSearch {
    /// A screen of its own: the field where the title was, and what is found under it.
    fn on_phone(&self, rows: Vec<AnyElement>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let field = phone::search_field(&theme)
            .flex_1()
            .min_w_0()
            .pr(px(14.))
            .child(div().flex_1().min_w_0().child(self.input.clone()));
        let cancel = kit::text_button("quick-search-cancel", diddy_i18n::t!("Cancel"), &theme)
            .flex_none()
            .on_click(cx.listener(|_, _, _, cx| cx.emit(QuickSearchClosed(None))));
        let insets = phone::insets();
        let screen = v_flex()
            .size_full()
            .bg(theme.window)
            .text_color(theme.foreground)
            .occlude()
            .pt(insets.top)
            .child(
                h_flex()
                    .flex_none()
                    .h(px(phone::BAR))
                    .pl(px(16.))
                    .pr(px(6.))
                    .gap(px(4.))
                    .child(field)
                    .child(cancel),
            )
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(phone::lets_go_of_keyboard("search-keyboard", Way::Any))
                    .child(
                        v_flex()
                            .id("quick-search-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(px(8.))
                            .pb(px(16.) + insets.bottom)
                            .children(rows),
                    ),
            );
        div()
            .id("quick-search")
            .absolute()
            .inset_0()
            .child(motion::appear(
                screen,
                "quick-search-appears",
                motion::CALM,
                motion::From::Here,
            ))
    }
}
