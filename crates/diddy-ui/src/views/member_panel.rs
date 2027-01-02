use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use diddy_core::member_moderation::menu_label;
use diddy_core::moderation::ModerationAction;
use diddy_core::slash_commands::Targets;
use diddy_core::{
    Core, CoreEvent, MemberRole, MemberSort, MemberSummary, Membership, RoomMembers, UserRef,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Entity, EventEmitter, Focusable as _, FontWeight, MouseButton,
    MouseDownEvent, Pixels, Point, Rems, SharedString, StyleRefinement, Task,
    UniformListScrollHandle, WeakEntity, Window, div, px, relative, uniform_list,
};

use super::phone;
use super::user_menu::{message_user, user_menu};
use super::workspace::header::count_label as people_label;
use crate::components::bounce::bounce;
use crate::components::{
    Avatar, Button, ContextMenu, EmptyState, IconButton, IconButtonSize, InputEvent, TextInput,
    Tooltip, focus, h_flex, icon, skeleton, skeleton_circle, v_flex,
};
use crate::failed_action::FailedAction;
use crate::icons::Icon;
use crate::members_page_model::count_label;
use crate::membership_model::{
    KnockAnswers, MemberList, MemberRow, MemberSearchIndex, MemberView, ReadMembers, Standing,
    changed_typists, compact_count, filter_title, groups_offline, member_badge,
    member_result_label, member_subtitle, member_tag, moderation_actions, no_members_label,
    reads_at_once, role_note, rows_show, waiting_requests,
};
use crate::native::FieldKind;
use crate::profile_model::shown_presence;
use crate::sender_model::sender_color;
use crate::settings as prefs;
use crate::state::{AppState, StateChange};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

pub(super) const PANEL_WIDTH: Pixels = px(280.);
/// Same as the room header, so the two hairlines line up.
const HEADER_HEIGHT: Pixels = px(54.);
/// Headers and members share it: the list is virtualised with uniform rows.
/// Grows with the text size.
const ROW_HEIGHT: Rems = fs(44.);
const AVATAR_SIZE: Pixels = px(32.);
/// As [`ROW_HEIGHT`], on a phone.
const PHONE_ROW: f32 = 56.;
/// The rows of those who ask to join, with their reason and the answers.
const REQUEST_ROW: Rems = fs(80.);
const PHONE_REQUEST_ROW: f32 = 100.;

pub enum MemberPanelEvent {
    Close,
    Invite,
    /// A member was clicked, or "Profile" chosen in their menu; their profile
    /// card opens.
    MemberClicked(UserRef),
    /// "Kick" or "Ban" in a member's menu.
    Moderate(UserRef, ModerationAction),
}

/// The open menu of the drawer, where it was opened.
enum Menu {
    /// Which memberships to show, and in which order.
    View(Point<Pixels>),
    User(Point<Pixels>, UserRef),
}

/// The panel as a cached view: typing in the composer redraws the workspace
/// but reuses the members until the panel notifies (#559). It notifies on
/// every app state change, and when the presence or the profile of somebody on
/// screen changes.
pub fn cached(panel: &Entity<MemberPanel>, width: Pixels) -> impl IntoElement {
    panel
        .clone()
        .cached(StyleRefinement::default().w(width).h_full().flex_none())
}

pub struct MemberPanel {
    core: Core,
    state: Entity<AppState>,
    room_id: String,
    search: Entity<TextInput>,
    /// `None` while loading.
    members: Option<Arc<RoomMembers>>,
    /// Reads the list that came last, if it is a big one; the one before it
    /// stays until then.
    reading: Option<Task<()>>,
    /// Precomputed lowercase name and user-ID keys for `members`.
    search_index: MemberSearchIndex,
    /// Cached counts from `members`, avoiding a full scan per render.
    joined_count: Option<u64>,
    knocked_count: usize,
    /// The requests to join answered from their rows.
    answers: KnockAnswers,
    /// Whether historic left/kicked/banned members have been requested for
    /// this room yet.
    include_historic: bool,
    /// Waiting for the upgraded historic member list after switching filter.
    loading_historic: bool,
    /// Which memberships the list shows; back to "Joined" for every room.
    filter: Membership,
    /// What the list shows, with section headers.
    list: Rc<MemberList>,
    /// It is without the headers, as a phone shows it.
    one_list: bool,
    /// Who is online, by member, as the list was last grouped; to notice
    /// when somebody comes or goes. Empty in a large room, which has no groups.
    presence: Vec<Standing>,
    presence_generation: u64,
    /// Whose presence is kept current: everybody joined, or in large rooms
    /// (see [`groups_offline`]) the members on screen.
    watched: Rc<[String]>,
    /// The rows `watched` was taken from in a large room.
    watched_rows: Range<usize>,
    /// The rows on screen when the panel was last drawn.
    drawn: Range<usize>,
    /// IDs of the members typing right now.
    typing: Rc<HashSet<String>>,
    /// The member whose profile card is open.
    selected: Option<String>,
    menu: Option<Menu>,
    error: Option<SharedString>,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<MemberPanelEvent> for MemberPanel {}

impl Drop for MemberPanel {
    fn drop(&mut self) {
        self.core.close_members(&self.room_id);
    }
}

impl MemberPanel {
    pub fn new(room_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let core = state.read(cx).core().clone();
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| match event {
            CoreEvent::Members { room_id, result } if *room_id == this.room_id => {
                this.apply(result, cx)
            }
            CoreEvent::Typing {
                room_id, user_ids, ..
            } if *room_id == this.room_id => {
                if let Some(next) = changed_typists(&this.typing, user_ids) {
                    this.typing = Rc::new(next);
                    cx.notify();
                }
            }
            _ => {}
        })
        .detach();
        cx.observe(&state, |this, _, cx| {
            this.regroup(cx);
            cx.notify();
        })
        .detach();
        // Presence moves members between their group and "Offline"; badges
        // and names follow presence and profiles.
        cx.subscribe(&state, |this, _, change: &StateChange, cx| match change {
            StateChange::Presence(user_id) => {
                // For everybody: one ID can stand for several people.
                this.regroup(cx);
                this.redraw_for(user_id, cx);
            }
            StateChange::Profile(user_id) => this.redraw_for(user_id, cx),
            StateChange::RoomTyping
            | StateChange::Toasts
            | StateChange::CallActivity
            | StateChange::RoomActivity
            | StateChange::AccountUnread
            | StateChange::RoomThreads { .. } => {}
        })
        .detach();
        // The sort order is a setting.
        cx.observe(&prefs::store(cx), |this, _, cx| this.rebuild_rows(cx))
            .detach();

        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Search members"))
                .bare(true)
                .text_size(font_size::BODY)
        });
        cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.rebuild_rows(cx);
                    this.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                }
                InputEvent::PressEscape => this.clear_search(window, cx),
                _ => {}
            },
        )
        .detach();

        core.open_members(room_id.clone());
        Self {
            core,
            state,
            room_id,
            search,
            members: None,
            reading: None,
            search_index: MemberSearchIndex::default(),
            joined_count: None,
            knocked_count: 0,
            answers: KnockAnswers::default(),
            include_historic: false,
            loading_historic: false,
            filter: Membership::Joined,
            list: Rc::default(),
            one_list: false,
            presence: Vec::new(),
            presence_generation: 0,
            watched: Rc::from([]),
            watched_rows: 0..0,
            drawn: 0..0,
            typing: Rc::default(),
            selected: None,
            menu: None,
            error: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// Highlights the member whose profile card is open.
    pub fn set_open_profile(&mut self, user_id: Option<String>, cx: &mut Context<Self>) {
        if self.selected != user_id {
            self.selected = user_id;
            cx.notify();
        }
    }

    /// The profile card of `user_id` closed. A later card for somebody else
    /// keeps its highlight.
    pub fn profile_closed(&mut self, user_id: &str, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(user_id) {
            self.set_open_profile(None, cx);
        }
    }

    /// Asks for the member list again after it failed to load.
    fn retry(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        if self.include_historic {
            self.core.open_all_members(self.room_id.clone());
        } else {
            self.core.open_members(self.room_id.clone());
        }
        cx.notify();
    }

    fn apply(&mut self, result: &Result<Arc<RoomMembers>, String>, cx: &mut Context<Self>) {
        cx.notify();
        let list = match result {
            Ok(list) => list.clone(),
            Err(error) => {
                self.loading_historic = false;
                self.error = Some(error.clone().into());
                return;
            }
        };
        self.error = None;
        // If those who left are only asked for from now on, they are not in it.
        let historic = self.loading_historic;
        let view = self.view(cx);
        if reads_at_once(list.members.len()) {
            self.reading = None;
            self.show(ReadMembers::new(list, view), historic, cx);
            return;
        }
        let read = cx.background_spawn(async move { ReadMembers::new(list, view) });
        // Takes the place of an older list that is still being read.
        self.reading = Some(cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| this.show(read, historic, cx))
                .ok();
        }));
    }

    /// Puts `read` in the place of the list there is. `historic` if it ends the
    /// wait for those who left.
    fn show(&mut self, read: ReadMembers, historic: bool, cx: &mut Context<Self>) {
        let ReadMembers {
            list,
            index,
            joined,
            knocked,
            rows,
        } = read;
        self.loading_historic &= !historic;
        self.joined_count = Some(joined as u64);
        self.knocked_count = knocked;
        self.answers.listed(&list.members);
        let old_index = std::mem::replace(&mut self.search_index, index);
        let old = (self.members.replace(list), old_index);
        // Letting go of the names of a big room takes a moment as well.
        cx.background_spawn(async move { drop(old) }).detach();
        self.watch_everybody(cx);
        self.refresh_presence(cx);
        match rows {
            Some((view, rows)) if view == self.view(cx) => self.show_rows(rows, view.one_list, cx),
            // Something else was chosen or typed meanwhile, or the room is small.
            _ => self.rebuild_rows(cx),
        }
    }

    /// Whether the room is small enough to group who is offline.
    fn grouped(&self) -> bool {
        self.joined_count
            .is_some_and(|joined| groups_offline(joined as usize))
    }

    fn watch(&mut self, people: Rc<[String]>, cx: &mut Context<Self>) {
        if self.watched != people {
            self.state
                .update(cx, |state, cx| state.watch_presence(&people, cx));
            self.watched = people;
        }
    }

    /// Keeps the presence of all joined members current, unless the room is
    /// large; then [`Self::watch_rows`] does it for those on screen.
    fn watch_everybody(&mut self, cx: &mut Context<Self>) {
        self.watched_rows = 0..0;
        let (true, Some(list)) = (self.grouped(), &self.members) else {
            return;
        };
        let own = self.state.read(cx).own_user_id();
        let people = list
            .members
            .iter()
            .filter(|member| member.membership == Membership::Joined)
            .map(|member| &member.user_id)
            .filter(|user_id| own != Some(user_id.as_str()))
            .cloned()
            .collect();
        self.watch(people, cx);
    }

    /// The list draws these rows. It also draws a single one to measure it.
    fn watch_rows(&mut self, rows: Range<usize>, cx: &mut Context<Self>) {
        // Those on screen come last.
        self.drawn = rows.clone();
        if self.grouped() || rows.len() < 2 || rows == self.watched_rows {
            return;
        }
        let Some(list) = &self.members else {
            return;
        };
        let own = self.state.read(cx).own_user_id();
        let people = self
            .list
            .rows
            .get(rows.clone())
            .unwrap_or_default()
            .iter()
            .filter_map(|row| match row {
                MemberRow::Member { index, .. } => Some(&list.members.get(*index)?.user_id),
                MemberRow::Header { .. } => None,
            })
            .filter(|user_id| own != Some(user_id.as_str()))
            .cloned()
            .collect();
        self.watched_rows = rows;
        self.watch(people, cx);
    }

    /// Reuse the snapshot and report whether someone moved between groups.
    fn refresh_presence(&mut self, cx: &App) -> bool {
        let state = self.state.read(cx);
        self.presence_generation = state.presence_generation;
        // Without groups nobody moves between them.
        let Some(list) = self.members.as_ref().filter(|_| self.grouped()) else {
            self.presence.clear();
            return false;
        };
        self.presence.resize(list.members.len(), Standing::Unknown);
        let mut changed = false;
        for (previous, member) in self.presence.iter_mut().zip(&list.members) {
            let current = state.standing(&member.user_id);
            changed |= *previous != current;
            *previous = current;
        }
        changed
    }

    /// Moves members between the groups after somebody came or went.
    fn regroup(&mut self, cx: &mut Context<Self>) {
        if self.presence_generation != self.state.read(cx).presence_generation
            && self.refresh_presence(cx)
        {
            self.rebuild_rows(cx);
        }
    }

    /// Redraws the panel if somebody on screen is `user_id`. Rows that changed
    /// since it was drawn have asked for that already.
    fn redraw_for(&self, user_id: &str, cx: &mut Context<Self>) {
        let rows = self.list.rows.get(self.drawn.clone()).unwrap_or_default();
        if let Some(list) = &self.members
            && rows_show(rows, &list.members, user_id)
        {
            cx.notify();
        }
    }

    fn sort(cx: &App) -> MemberSort {
        prefs::store(cx).read(cx).settings().member_sort
    }

    fn view(&self, cx: &App) -> MemberView {
        MemberView {
            filter: self.filter,
            sort: Self::sort(cx),
            search: self.search.read(cx).value().to_owned(),
            one_list: self.state.read(cx).phone,
        }
    }

    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let Some(list) = &self.members else {
            return;
        };
        let view = self.view(cx);
        let state = self.state.read(cx);
        let grouped = self.grouped();
        let standing = |user_id: &str| {
            if grouped {
                state.standing(user_id)
            } else {
                Standing::Unknown
            }
        };
        let rows = view.rows(list, &self.search_index, state.own_user_id(), standing);
        self.show_rows(rows, view.one_list, cx);
    }

    fn show_rows(&mut self, rows: MemberList, one_list: bool, cx: &mut Context<Self>) {
        self.one_list = one_list;
        self.list = Rc::new(rows);
        self.watched_rows = 0..0;
        cx.notify();
    }

    fn set_filter(&mut self, filter: Membership, cx: &mut Context<Self>) {
        self.filter = filter;
        let needs_historic = matches!(
            filter,
            Membership::Left | Membership::Kicked | Membership::Banned
        );
        if needs_historic && !self.include_historic {
            self.include_historic = true;
            self.loading_historic = true;
            self.core.open_all_members(self.room_id.clone());
        }
        self.rebuild_rows(cx);
        self.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
    }

    /// "Let In" or "Turn Down" in the row of somebody who asks to join: no
    /// question, as on their card.
    fn answer_request(
        &mut self,
        user_id: String,
        since: Option<u64>,
        answer: ModerationAction,
        cx: &mut Context<Self>,
    ) {
        if !self.answers.start(&user_id, since, answer) {
            return;
        }
        let targets = Targets {
            users: vec![user_id.clone()],
            servers: Vec::new(),
        };
        let run = self
            .core
            .moderate_users(self.room_id.clone(), answer, targets, None);
        cx.spawn(async move |this, cx| {
            let error = match run.await {
                Ok(report) => report
                    .failed
                    .into_iter()
                    .next()
                    .map(|(_, why)| anyhow::anyhow!(why)),
                Err(err) => Some(err),
            };
            let Some(error) = error else {
                return;
            };
            // The panel may be of another room by now; this is told all the
            // same.
            cx.update(|cx| FailedAction::answering(answer).tell(&error, cx));
            this.update(cx, |this, cx| {
                this.answers.failed(&user_id, since);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn open_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = Some(menu);
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.search.focus_handle(cx).focus(window, cx);
        self.rebuild_rows(cx);
    }

    /// The view or person menu, while one is open.
    fn render_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let view = cx.weak_entity();
        let close = {
            let view = view.clone();
            move |_: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify();
                })
                .ok();
            }
        };
        Some(match self.menu.as_ref()? {
            Menu::View(position) => {
                let current = Self::sort(cx);
                let menu = Membership::ALL.into_iter().fold(
                    ContextMenu::new(*position, close).align_end(),
                    |menu, filter| {
                        let view = view.clone();
                        menu.item(filter.label(), None, false, move |_, _, cx| {
                            view.update(cx, |this, cx| this.set_filter(filter, cx)).ok();
                        })
                        .checked(filter == self.filter)
                    },
                );
                MemberSort::ALL
                    .into_iter()
                    .fold(menu.separator(), |menu, sort| {
                        menu.item(sort.label(), None, false, move |_, _, cx| {
                            prefs::edit(cx, |settings| settings.member_sort = sort);
                        })
                        .checked(sort == current)
                    })
            }
            Menu::User(position, user) => {
                let profile_user = user.clone();
                let actions = self.members.as_deref().map_or_else(Vec::new, |list| {
                    moderation_actions(list, &user.id, self.state.read(cx).own_user_id())
                });
                let profile_view = view.clone();
                let menu = user_menu(
                    *position,
                    user.clone(),
                    None,
                    cx,
                    move |_, cx| {
                        let user = profile_user.clone();
                        profile_view
                            .update(cx, |_, cx| cx.emit(MemberPanelEvent::MemberClicked(user)))
                            .ok();
                    },
                    close,
                );
                actions
                    .into_iter()
                    .enumerate()
                    .fold(menu, |menu, (ix, action)| {
                        let (view, user) = (view.clone(), user.clone());
                        let menu = if ix == 0 { menu.separator() } else { menu };
                        menu.item(menu_label(action), None, false, move |_, _, cx| {
                            let event = MemberPanelEvent::Moderate(user.clone(), action);
                            view.update(cx, |_, cx| cx.emit(event)).ok();
                        })
                        .danger()
                    })
            }
        })
    }

    fn render_list(&self, members: Arc<RoomMembers>, cx: &mut Context<Self>) -> AnyElement {
        let list = self.list.clone();
        let state = self.state.clone();
        let typing = self.typing.clone();
        let selected = self.selected.clone();
        let panel = cx.weak_entity();
        let requests = self.filter == Membership::Knocked;
        let answers = self.answers.clone();
        let rows = uniform_list("member-list", list.rows.len(), move |range, _, cx| {
            panel
                .update(cx, |panel, cx| panel.watch_rows(range.clone(), cx))
                .ok();
            let theme = cx.theme().clone();
            range
                .map(|ix| match &list.rows[ix] {
                    MemberRow::Header { label, count } => h_flex()
                        .h(ROW_HEIGHT)
                        .px(px(8.))
                        .items_end()
                        .pb(px(6.))
                        .text_size(fs(font_size::CAPTION2))
                        .when(theme.cell.is_some(), |el| {
                            el.h(fs(PHONE_ROW)).text_size(fs(13.))
                        })
                        .line_height(fs(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .truncate()
                                .child(MemberRow::header_text(label, *count)),
                        )
                        .into_any_element(),
                    MemberRow::Member { index, offline } => {
                        let member = &members.members[*index];
                        let row = RowData {
                            index: *index,
                            offline: *offline,
                            typing: typing.contains(&member.user_id),
                            selected: selected.as_deref() == Some(member.user_id.as_str()),
                        };
                        let tag = member_tag(member.power_level, &members.power_tags)
                            .label()
                            .into();
                        let note = theme
                            .cell
                            .and_then(|_| role_note(member.power_level, &members.power_tags));
                        let request = requests.then(|| {
                            let standing = member.membership.into();
                            Request {
                                let_in: members.moderator.may_let_in(standing),
                                turn_down: members
                                    .moderator
                                    .may_turn_down(member.power_level, standing),
                                running: answers.running(&member.user_id),
                            }
                        });
                        render_member(member, row, tag, note, request, &state, &panel, &theme, cx)
                    }
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .flex_1()
        .px(px(8.))
        .pb(phone::insets().bottom);
        bounce("member-list-ends", self.scroll.clone(), rows).into_any_element()
    }

    /// Joined members for the header count: the loaded list, or the room's
    /// own count until it arrives.
    fn joined_count(&self, cx: &App) -> u64 {
        match self.joined_count {
            Some(count) => count,
            None => self
                .state
                .read(cx)
                .rooms
                .iter()
                .find(|room| room.id == self.room_id)
                .map_or(0, |room| room.member_count),
        }
    }

    fn render_search(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let typed = !self.search.read(cx).value().is_empty();
        let chip = typed.then(|| {
            let found = self.list.matched;
            let chip = h_flex()
                .id("member-search-clear")
                .flex_none()
                .min_h(fs(22.))
                .pl(px(8.))
                .pr(px(6.))
                .gap(px(4.))
                .rounded_full()
                .bg(theme.foreground.opacity(0.08))
                .text_color(theme.muted_foreground)
                .text_size(fs(font_size::CAPTION2))
                .font_weight(FontWeight::MEDIUM)
                .child(member_result_label(found))
                .child(icon(Icon::Cross, px(12.)));
            focus::control(chip, theme)
                .cursor_pointer()
                .hover(|el| el.opacity(0.8))
                .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)))
        });
        let phone = theme.cell.is_some();
        let field = if phone {
            phone::search_field(theme)
        } else {
            h_flex()
                .h(fs(36.))
                .pl(px(10.))
                .gap(px(8.))
                .rounded(radius::CONTROL)
                .bg(theme.surface_variant)
                .child(icon(Icon::Search, px(14.)).color(theme.muted_foreground))
        }
        .flex_1()
        .min_w_0()
        .pr(px(6.))
        .overflow_hidden()
        .child(div().flex_1().min_w_0().child(self.search.clone()))
        .children(chip);
        let view = cx.weak_entity();
        h_flex()
            .flex_none()
            .px(px(8.))
            .pt(px(8.))
            .when(phone, |el| el.pl(px(16.)).pr(px(10.)).pt(px(6.)).pb(px(8.)))
            .gap(px(4.))
            .child(field)
            .child(
                IconButton::new(
                    "member-view",
                    Icon::Filter,
                    diddy_i18n::t!("Filter and sort"),
                )
                .active(
                    matches!(self.menu, Some(Menu::View(_))) || self.filter != Membership::Joined,
                )
                .on_click(move |event: &ClickEvent, _, cx| {
                    let position = event.position();
                    view.update(cx, |this, cx| this.open_menu(Menu::View(position), cx))
                        .ok();
                }),
            )
    }

    /// Says which members the list shows when it is not the joined ones.
    fn render_filter_chip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        (self.filter != Membership::Joined).then(|| {
            let chip = h_flex()
                .id("member-filter-reset")
                .flex_none()
                .min_h(fs(24.))
                .pl(px(10.))
                .pr(px(8.))
                .gap(px(6.))
                .rounded_full()
                .bg(theme.primary_container)
                .text_color(theme.primary_on_container)
                .text_size(fs(font_size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .child(filter_title(self.filter))
                .child(icon(Icon::Cross, px(12.)));
            let chip = focus::control(chip, theme)
                .cursor_pointer()
                .hover(|el| el.opacity(0.85))
                .on_click(cx.listener(|this, _, _, cx| this.set_filter(Membership::Joined, cx)));
            h_flex()
                .flex_none()
                .px(px(if theme.cell.is_some() { 16. } else { 8. }))
                .pt(px(8.))
                .child(chip)
                .into_any_element()
        })
    }

    /// The line that says people ask to join, and shows them.
    fn render_requests(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let can_invite = self.members.as_ref()?.can_invite;
        let waiting = waiting_requests(self.knocked_count, can_invite, self.filter)?;
        let line = h_flex()
            .id("member-requests")
            .w_full()
            .min_h(fs(36.))
            .px(px(12.))
            .py(px(6.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .bg(theme.success_container)
            .text_color(theme.success_on_container)
            .text_size(fs(font_size::CAPTION))
            .font_weight(FontWeight::MEDIUM)
            .child(icon(Icon::UserPlus, px(16.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(count_label(Membership::Knocked, waiting)),
            )
            .child(icon(Icon::ChevronRight, px(14.)));
        let line = focus::control(line, theme)
            .cursor_pointer()
            .hover(|el| el.opacity(0.85))
            .on_click(cx.listener(|this, _, _, cx| this.set_filter(Membership::Knocked, cx)));
        Some(
            div()
                .flex_none()
                .px(px(if theme.cell.is_some() { 16. } else { 8. }))
                .pt(px(8.))
                .child(line)
                .into_any_element(),
        )
    }

    /// What is there instead of the list.
    fn render_empty(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        if query.is_empty() {
            let empty = EmptyState::new(Icon::User, no_members_label(self.filter)).compact();
            if self.filter == Membership::Joined {
                return empty.into_any_element();
            }
            return empty
                .action(
                    Button::new("member-empty-joined", diddy_i18n::t!("Show Joined"))
                        .secondary()
                        .on_click(
                            cx.listener(|this, _, _, cx| this.set_filter(Membership::Joined, cx)),
                        ),
                )
                .into_any_element();
        }
        EmptyState::new(Icon::Search, diddy_i18n::t!("No Results"))
            .compact()
            .action(
                Button::new("member-empty-clear", diddy_i18n::t!("Clear Search"))
                    .secondary()
                    .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx))),
            )
            .into_any_element()
    }
}

/// Rows in the shape of members while the list loads.
fn loading_rows(theme: &Theme) -> AnyElement {
    let phone = theme.cell.is_some();
    let (row, picture) = if phone {
        (fs(PHONE_ROW), px(42.))
    } else {
        (ROW_HEIGHT, AVATAR_SIZE)
    };
    v_flex()
        .px(px(8.))
        .children([120., 90., 140., 100., 130., 80.].map(|width| {
            h_flex()
                .h(row)
                .px(px(8.))
                .gap(px(if phone { 12. } else { 10. }))
                .child(skeleton_circle(picture, theme))
                .child(skeleton(px(width), px(10.), theme))
        }))
        .into_any_element()
}

struct RowData {
    index: usize,
    offline: bool,
    typing: bool,
    selected: bool,
}

/// What the row of somebody who asks to join offers.
#[derive(Clone, Copy)]
struct Request {
    let_in: bool,
    turn_down: bool,
    /// The answer on its way.
    running: Option<ModerationAction>,
}

/// "Let In" and "Turn Down", as far as allowed.
fn answer_buttons(
    member: &MemberSummary,
    row: usize,
    request: Request,
    panel: &WeakEntity<MemberPanel>,
) -> impl IntoElement + use<> {
    let button = |id: &'static str, label: &'static str, answer: ModerationAction| {
        let panel = panel.clone();
        let user_id = member.user_id.clone();
        let since = member.since;
        Button::new((id, row), label)
            .loading(request.running == Some(answer))
            .disabled(request.running.is_some_and(|running| running != answer))
            .on_click(move |_, _, cx| {
                panel
                    .update(cx, |panel, cx| {
                        panel.answer_request(user_id.clone(), since, answer, cx)
                    })
                    .ok();
            })
    };
    h_flex()
        .id(("member-answers", row))
        .mt(px(4.))
        .gap(px(6.))
        // A press on a button that waits is not one on the row.
        .on_click(|_, _, cx| cx.stop_propagation())
        .children(request.let_in.then(|| {
            button(
                "member-let-in",
                diddy_i18n::t!("Let In"),
                ModerationAction::Invite,
            )
            .primary()
        }))
        .children(request.turn_down.then(|| {
            button(
                "member-turn-down",
                diddy_i18n::t!("Turn Down"),
                ModerationAction::Kick,
            )
            .secondary()
        }))
}

#[allow(clippy::too_many_arguments)]
fn render_member(
    member: &MemberSummary,
    row: RowData,
    tag: SharedString,
    note: Option<String>,
    request: Option<Request>,
    state: &Entity<AppState>,
    panel: &WeakEntity<MemberPanel>,
    theme: &Theme,
    cx: &mut App,
) -> AnyElement {
    state.update(cx, |state, cx| state.ensure_profile(&member.user_id, cx));
    let state = state.read(cx);
    let phone = state.phone;
    let profile = state.profile(&member.user_id);
    let status = profile
        .and_then(|p| p.diddy.as_ref())
        .and_then(|d| d.status);
    let own = state.own_user_id() == Some(member.user_id.as_str());
    let known = state.presences.get(&member.user_id);
    let matrix = if own {
        known.map(|p| p.state).or(Some(state.own_presence.presence))
    } else {
        known.map(|p| p.state)
    };
    let subtitle = match request {
        // Why they ask says more here than how they are.
        Some(_) => member_subtitle(member.reason.as_deref(), false),
        None => member_subtitle(
            if own {
                state.own_presence.status_message.as_deref()
            } else {
                known.and_then(|p| p.status_msg.as_deref())
            },
            member.bot,
        ),
    };
    let asks = request.is_some();
    // The drawer shows the Diddy name style only, not the tag colour.
    let color =
        sender_color(&member.user_id, profile, None, false, theme).unwrap_or(theme.foreground);
    let name_style = super::styled_name::name_style_of(profile, cx);
    let plate = super::profile_decor::nameplate_of(profile, cx);
    let name = member.name().to_owned();
    let avatar = Avatar::new(name.clone())
        .seed(member.user_id.clone())
        .place(crate::avatar_motion_model::AvatarPlace::MemberList)
        .image(member.avatar_url.clone())
        .size(if phone { px(42.) } else { AVATAR_SIZE })
        .presence_ring(theme.solid(theme.side_panel));
    let avatar = match member_badge(shown_presence(matrix, status)) {
        Some(presence) => avatar.presence(presence),
        None => avatar,
    };
    let user = UserRef {
        id: member.user_id.clone(),
        name: name.clone(),
        avatar_url: member.avatar_url.clone(),
    };
    let menu_user = user.clone();
    let more_user = user.clone();
    let (open, menu, more) = (panel.clone(), panel.clone(), panel.clone());
    let (hover, active) = (theme.list_hover, theme.list_active);
    // Offline members step back, but stay readable.
    let dimmed = row.offline && !row.selected;
    let name_color = if dimmed { color.opacity(0.72) } else { color };
    // A phone says it in a word: nobody can point at a sign there to ask what it means.
    let role = match member.role() {
        _ if phone => None,
        MemberRole::Admin => Some((theme.warning, true)),
        MemberRole::Moderator => Some((theme.muted_foreground, false)),
        MemberRole::Member => None,
    };
    let message_id = member.user_id.clone();
    let actions = h_flex()
        .absolute()
        .right(px(6.))
        .top_0()
        // Level with the name where answers stand below it.
        .map(|el| if asks { el.pt(px(6.)) } else { el.bottom_0() })
        .invisible()
        .group_hover("member-row", |el| el.visible())
        .child(
            h_flex()
                .gap(px(2.))
                .p(px(2.))
                .rounded(radius::CONTROL)
                .bg(theme.popover)
                .shadow(theme.shadow_1())
                .when(!own, |el| {
                    el.child(
                        IconButton::new(
                            ("member-message", row.index),
                            Icon::Message,
                            diddy_i18n::t!("Message"),
                        )
                        .size(IconButtonSize::Small)
                        .on_click(move |_, _, cx| message_user(message_id.clone(), cx)),
                    )
                })
                .child(
                    IconButton::new(
                        ("member-more", row.index),
                        Icon::HorizontalDots,
                        diddy_i18n::t!("More options"),
                    )
                    .size(IconButtonSize::Small)
                    .on_click(move |event: &ClickEvent, _, cx| {
                        let user = more_user.clone();
                        let position = event.position();
                        more.update(cx, |this, cx| {
                            this.open_menu(Menu::User(position, user), cx)
                        })
                        .ok();
                    }),
                ),
        );
    let corner = if phone { px(14.) } else { radius::CONTROL };
    let element = h_flex()
        .id(("member", row.index))
        .group("member-row")
        .relative()
        .h(if asks { REQUEST_ROW } else { ROW_HEIGHT })
        .w_full()
        .px(px(8.))
        .gap(px(10.))
        .rounded(corner)
        .when(phone, |el| {
            let height = if asks { PHONE_REQUEST_ROW - 2. } else { 54. };
            el.h(fs(height)).gap(px(12.))
        })
        .when(row.selected && !phone, |el| el.bg(active))
        .when(plate.is_some(), |el| el.overflow_hidden())
        .children(plate.map(|plate| {
            super::profile_decor::nameplate_backdrop(
                &plate,
                theme.sidebar,
                corner,
                panel.entity_id(),
                cx,
            )
        }))
        .child(
            div()
                .flex_none()
                .when(dimmed, |el| el.opacity(0.65))
                .child(avatar),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(fs(if phone { 16. } else { font_size::BODY }))
                        .line_height(fs(if phone { 21. } else { 18. }))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(name_color)
                        .child(super::styled_name::styled_name(
                            name,
                            &name_style,
                            Some(name_color),
                        )),
                )
                .children(subtitle.map(|subtitle| {
                    div()
                        .truncate()
                        .text_size(fs(if phone { 13. } else { font_size::CAPTION2 }))
                        .line_height(fs(if phone { 17. } else { 15. }))
                        .text_color(theme.muted_foreground)
                        .child(subtitle)
                }))
                .children(
                    request
                        .filter(|request| request.let_in || request.turn_down)
                        .map(|request| answer_buttons(member, row.index, request, panel)),
                ),
        )
        .when(row.typing, |el| el.child(typing_badge(theme)))
        .children(note.map(|note| {
            div()
                .flex_none()
                .max_w(relative(0.4))
                .truncate()
                .text_size(fs(13.))
                .text_color(theme.muted_foreground)
                .child(note)
        }))
        .when_some(role, |el, (color, filled)| {
            el.child(
                div()
                    .id(("member-role", row.index))
                    .flex_none()
                    .child(icon(Icon::ShieldUser, px(16.)).filled(filled).color(color))
                    .tooltip(move |_, cx| Tooltip::text(tag.clone(), cx)),
            )
        })
        .when(!phone, |el| el.child(actions))
        .when(phone, |el| {
            el.child(crate::components::press::rounded_press_mark(
                corner,
                theme.ghost_active,
            ))
        });
    // Keep uniform_list rows the same height, including the group headings.
    let element = focus::control(element, theme)
        .cursor_pointer()
        // A finger points at nothing: what it touched last would stay marked.
        .when(!phone, |el| {
            el.hover(move |el| el.bg(if row.selected { active } else { hover }))
        })
        .on_click(move |_, _, cx| {
            let user = user.clone();
            open.update(cx, |_, cx| cx.emit(MemberPanelEvent::MemberClicked(user)))
                .ok();
        })
        .on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, _, cx| {
            let user = menu_user.clone();
            menu.update(cx, |this, cx| {
                this.open_menu(Menu::User(event.position, user), cx)
            })
            .ok();
        })
        .into_any_element();
    if phone {
        div()
            .h(fs(if asks { PHONE_REQUEST_ROW } else { PHONE_ROW }))
            .pt(fs(1.))
            .child(element)
            .into_any_element()
    } else {
        element
    }
}

/// Three dots in a pill: the member is typing.
fn typing_badge(theme: &Theme) -> impl IntoElement {
    let dot = || {
        div()
            .size(px(4.))
            .rounded_full()
            .bg(theme.foreground.opacity(0.6))
    };
    h_flex()
        .flex_none()
        .h(px(16.))
        .px(px(5.))
        .gap(px(2.))
        .rounded_full()
        .bg(theme.secondary)
        .border_1()
        .border_color(theme.secondary_line)
        .child(dot())
        .child(dot())
        .child(dot())
}

impl Render for MemberPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        #[cfg(feature = "profiling")]
        if self.members.is_some() {
            crate::profiling::mark("members", &self.room_id, self.list.rows.len());
        }
        if self.one_list != self.state.read(cx).phone {
            self.rebuild_rows(cx);
        }
        let theme = cx.theme().clone();
        let can_invite = self.members.as_ref().is_some_and(|list| list.can_invite);
        let incomplete = self.members.as_ref().is_some_and(|list| list.incomplete);
        let joined = self.joined_count(cx);
        let query = self.search.read(cx).value().to_owned();
        let note = |text: SharedString| {
            div()
                .px(px(16.))
                .pt(px(8.))
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let loading = self.error.is_none() && (self.loading_historic || self.members.is_none());
        let body = match &self.members {
            _ if loading => loading_rows(&theme),
            Some(_) if self.list.rows.is_empty() => self.render_empty(&query, cx),
            Some(members) => self.render_list(members.clone(), cx),
            None => div().into_any_element(),
        };
        let title_tooltip = SharedString::from(diddy_i18n::tn!(
            "{{number}} Member",
            "{{number}} Members",
            joined,
            number = joined
        ));
        let phone = self.state.read(cx).phone;
        let back = phone::back_button(cx).map(|back| {
            phone::glass::Button::new("members-back", Icon::Back, diddy_i18n::t!("Back"))
                .render(window, cx, phone::go_back)
                .unwrap_or_else(|| back.into_any_element())
        });
        let invite = can_invite.then(|| {
            let view = cx.weak_entity();
            let open = move |cx: &mut App| {
                view.update(cx, |_, cx| cx.emit(MemberPanelEvent::Invite))
                    .ok();
            };
            if phone {
                let show = open.clone();
                if let Some(button) = phone::glass::Button::new(
                    "members-invite",
                    Icon::UserPlus,
                    diddy_i18n::t!("Invite"),
                )
                .render(window, cx, move |_, cx| show(cx))
                {
                    return button;
                }
            }
            IconButton::new("member-invite", Icon::UserPlus, diddy_i18n::t!("Invite"))
                .on_click(move |_, _, cx| open(cx))
                .into_any_element()
        });
        let search = self.render_search(&theme, cx);
        let filter_chip = self.render_filter_chip(&theme, cx);
        let requests = self.render_requests(&theme, cx);

        v_flex()
            .w(phone::screen_width(window, cx).unwrap_or(PANEL_WIDTH))
            .h_full()
            .flex_none()
            // Rightmost child of the card: its fill must follow the card's corner.
            .when(theme.cell.is_none(), |el| el.rounded_r(radius::CARD_INNER))
            .bg(theme.side_panel)
            .child(
                match back {
                    Some(back) => phone::bar(theme.side_panel, &theme).px(px(12.)).child(back),
                    None => h_flex()
                        .h(HEADER_HEIGHT)
                        .flex_none()
                        .pl(px(16.))
                        .pr(px(12.))
                        .border_b_1()
                        .border_color(theme.border),
                }
                .gap(px(4.))
                .child(
                    h_flex()
                        .id("member-title")
                        .when(phone, |el| el.justify_center())
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .text_size(fs(font_size::CALLOUT))
                        .line_height(fs(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .tooltip(move |_, cx| Tooltip::text(title_tooltip.clone(), cx))
                        .map(|el| {
                            // One phrase in the middle of a phone's bar.
                            let whole = phone
                                .then(|| people_label(false, joined, None, None))
                                .flatten();
                            if let Some(whole) = whole {
                                return el.child(div().min_w_0().truncate().child(whole));
                            }
                            el.child(div().min_w_0().truncate().child(diddy_i18n::t!("Members")))
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(theme.muted_foreground)
                                        .child(compact_count(joined)),
                                )
                        }),
                )
                .children(invite)
                .when(phone && !can_invite, |el| {
                    el.child(div().flex_none().w(px(44.)))
                })
                // The way back is at the start on a phone.
                .when(!phone, |el| {
                    el.child(
                        IconButton::new("member-close", Icon::Cross, diddy_i18n::t!("Close"))
                            .on_click({
                                let view = cx.weak_entity();
                                move |_, _, cx| {
                                    view.update(cx, |_, cx| cx.emit(MemberPanelEvent::Close))
                                        .ok();
                                }
                            }),
                    )
                }),
            )
            .child(search)
            .children(filter_chip)
            .children(requests)
            .children(self.error.clone().map(|error| {
                v_flex()
                    .px(px(16.))
                    .py(px(8.))
                    .gap(px(8.))
                    .items_start()
                    .child(div().text_sm().text_color(theme.danger).child(error))
                    .child(
                        Button::new("member-retry", diddy_i18n::t!("Retry"))
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    )
            }))
            .children(incomplete.then(|| {
                note(
                    diddy_i18n::t!("The server could not be reached; this list may be incomplete.")
                        .into(),
                )
            }))
            .when(!phone, |el| el.child(div().h(px(8.)).flex_none()))
            .child(body)
            .children(self.render_menu(cx))
    }
}
