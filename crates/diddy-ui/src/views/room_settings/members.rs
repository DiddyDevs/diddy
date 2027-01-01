//! The "Members" page: everybody the room knows, with the member drawer's
//! filter (Joined, Invited, Left, Kicked, Banned), its sort order and a
//! search, and an "Unban" button for the banned. The list and its wording
//! are [`crate::membership_model`] and [`crate::members_page_model`]; the
//! unban is the profile card's moderation call.

use std::rc::Rc;

use diddy_core::moderation::ModerationAction;
use diddy_core::slash_commands::Targets;
use diddy_core::{MemberSort, MemberSummary, Membership, Permission, RoomRoles, RoomSettings};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, SharedString, Window, div, px};

use super::RoomSettingsDialog;
use crate::components::{Avatar, InputEvent, Spinner, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::members_page_model::{
    MemberLoads, MemberStatus, UnbanRights, count_label, member_detail, member_status,
    show_more_label, update_roster, visible_count,
};
use crate::membership_model::{
    MemberList, MemberQuery, MemberRow, SettingsMembers, no_members_label,
};
use crate::native::FieldKind;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;
use crate::timeline_model::local_date_label;
use crate::views::settings::kit::{self, Tone, fs};

/// What the page keeps between renders.
pub(super) struct MembersState {
    search: Entity<TextInput>,
    /// `None` until the first load has arrived.
    members: Option<Rc<SettingsMembers>>,
    loads: MemberLoads,
    failed: Option<String>,
    /// Which memberships the list shows.
    filter: Membership,
    list: Rc<MemberList>,
    /// How many pages of rows are drawn.
    pages: usize,
    /// Who is being unbanned.
    unbanning: Option<String>,
}

impl MembersState {
    fn status(&self) -> MemberStatus<'_> {
        member_status(
            self.members.is_some(),
            self.loads.loading(),
            self.failed.as_deref(),
        )
    }

    fn can_unban(&self) -> bool {
        self.status().can_unban(self.unbanning.is_some())
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<RoomSettingsDialog>) -> Self {
        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Type name..."))
                .bare(true)
                .text_size(kit::field_size(cx))
        });
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.members.pages = 1;
                this.rebuild_members(cx);
            }
        })
        .detach();
        // The sort order is a setting shared with the member drawer.
        cx.observe(&prefs::store(cx), |this, _, cx| this.rebuild_members(cx))
            .detach();
        Self {
            search,
            members: None,
            loads: MemberLoads::default(),
            failed: None,
            filter: Membership::Joined,
            list: Rc::default(),
            pages: 1,
            unbanning: None,
        }
    }
}

impl RoomSettingsDialog {
    /// Loads the members when the page is shown for the first time.
    pub(super) fn open_members_page(&mut self, cx: &mut Context<Self>) {
        if !self.members.loads.started() {
            self.load_members(false, cx);
        }
    }

    fn load_members(&mut self, after_unban: bool, cx: &mut Context<Self>) {
        let Some(generation) = self.members.loads.begin(after_unban) else {
            return;
        };
        self.members.failed = None;
        let request = self
            .state
            .read(cx)
            .core()
            .room_member_list(self.room_id.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let Some(result) = this.members.loads.finish(generation, result) else {
                    return;
                };
                let result = result.map_err(|err| format!("{err:#}"));
                if let Err(error) = update_roster(&mut this.members.members, result) {
                    tracing::warn!("loading the members failed: {error}");
                    this.members.failed = Some(error);
                }
                this.rebuild_members(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn rebuild_members(&mut self, cx: &mut Context<Self>) {
        let Some(list) = self.members.members.clone() else {
            return;
        };
        let state = self.state.read(cx);
        let query = MemberQuery {
            filter: self.members.filter,
            sort: prefs::store(cx).read(cx).settings().member_sort,
            search: self.members.search.read(cx).value(),
            own_user_id: state.own_user_id(),
        };
        self.members.list = Rc::new(list.rows(&query));
        cx.notify();
    }

    fn set_member_filter(&mut self, filter: Membership, cx: &mut Context<Self>) {
        if self.members.filter != filter {
            self.members.filter = filter;
            self.members.pages = 1;
            self.rebuild_members(cx);
        }
    }

    fn unban(&mut self, user_id: String, cx: &mut Context<Self>) {
        if !self.members.can_unban() {
            return;
        }
        self.members.unbanning = Some(user_id.clone());
        self.error = None;
        let request = self.state.read(cx).core().moderate_users(
            self.room_id.clone(),
            ModerationAction::Unban,
            Targets {
                users: vec![user_id],
                servers: Vec::new(),
            },
            None,
        );
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.members.unbanning = None;
                match result {
                    Ok(report) if report.failed.is_empty() => {}
                    Ok(report) => {
                        this.error = Some(report.summary(ModerationAction::Unban).into());
                    }
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                // Also after a failure, which may have taken effect.
                this.load_members(true, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn members_page(
        &mut self,
        settings: &RoomSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let rights = unban_rights(&settings.roles);
        let filter = self.members.filter;

        let filters: Vec<SharedString> = Membership::ALL
            .iter()
            .map(|filter| SharedString::from(filter.label()))
            .collect();
        let selected_filter = Membership::ALL
            .iter()
            .position(|other| *other == filter)
            .unwrap_or(0);
        let on_filter = Self::index_handler(cx, |this, index, cx| {
            this.set_member_filter(Membership::ALL[index], cx)
        });
        let filter_select = kit::select(
            cx,
            window,
            "room-members-filter",
            diddy_i18n::t!("Filter and sort"),
            &filters,
            selected_filter,
            on_filter,
        );
        let sort = prefs::store(cx).read(cx).settings().member_sort;
        let sorts: Vec<SharedString> = MemberSort::ALL
            .iter()
            .map(|sort| SharedString::from(sort.label()))
            .collect();
        let selected_sort = MemberSort::ALL
            .iter()
            .position(|other| *other == sort)
            .unwrap_or(0);
        let sort_select = kit::select(
            cx,
            window,
            "room-members-sort",
            diddy_i18n::t!("Filter and sort"),
            &sorts,
            selected_sort,
            |index, _, cx| {
                prefs::edit(cx, |settings| settings.member_sort = MemberSort::ALL[index])
            },
        );

        let search = h_flex()
            .w_full()
            .gap(px(8.))
            .child(icon(Icon::Search, px(14.)).color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().child(self.members.search.clone()));
        let search = kit::field_with(cx, self.members.search.clone(), search);
        let controls = if theme.cell.is_some() {
            v_flex()
                .w_full()
                .px(px(16.))
                .pt(px(12.))
                .child(search)
                .child(
                    h_flex()
                        .flex_wrap()
                        .justify_between()
                        .gap_x(px(12.))
                        .child(filter_select)
                        .child(sort_select),
                )
                .into_any_element()
        } else {
            h_flex()
                .w_full()
                .flex_wrap()
                .px(px(16.))
                .py(px(12.))
                .gap(px(8.))
                .child(div().flex_1().min_w(fs(180.)).child(search))
                .child(filter_select)
                .child(sort_select)
                .into_any_element()
        };

        let mut rows = vec![controls];
        rows.extend(self.member_status_view(cx));
        rows.extend(self.member_rows_view(rights, cx));
        let count = self
            .members
            .members
            .is_some()
            .then(|| count_label(filter, self.members.list.matched));
        let count = div()
            .text_size(fs(12.))
            .text_color(theme.muted_foreground)
            .children(count);
        if theme.cell.is_some() {
            return vec![
                v_flex()
                    .gap(px(6.))
                    .child(div().pl(px(16.)).child(count))
                    .child(kit::card(cx, rows))
                    .into_any_element(),
            ];
        }
        vec![kit::section_with(
            diddy_i18n::t!("Members"),
            count,
            vec![kit::card(cx, rows)],
        )]
    }

    fn member_status_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(match self.members.status() {
            MemberStatus::Retry(error) => {
                let retry = kit::button(
                    "room-members-retry",
                    diddy_i18n::t!("Retry"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| this.load_members(false, cx)),
                );
                h_flex()
                    .w_full()
                    .px(px(16.))
                    .py(px(14.))
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(kit::error_line(cx, error.to_owned())),
                    )
                    .child(retry)
                    .into_any_element()
            }
            MemberStatus::Loading => h_flex()
                .w_full()
                .py(px(20.))
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            MemberStatus::Current => return None,
        })
    }

    fn member_rows_view(&mut self, rights: UnbanRights, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let note = |text: SharedString| {
            div()
                .w_full()
                .px(px(16.))
                .py(px(20.))
                .text_size(fs(13.))
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element()
        };
        let Some(members) = self.members.members.clone() else {
            return Vec::new();
        };
        let list = self.members.list.clone();
        if list.rows.is_empty() {
            let searching = !self.members.search.read(cx).value().is_empty();
            let text = if searching {
                diddy_i18n::t!("No Results").to_owned()
            } else {
                no_members_label(self.members.filter)
            };
            return vec![note(text.into())];
        }

        let shown = visible_count(list.rows.len(), self.members.pages);
        let mut rows: Vec<AnyElement> = list.rows[..shown]
            .iter()
            .map(|row| match row {
                MemberRow::Header { label, count } => {
                    self.header_row(MemberRow::header_text(label, *count))
                }
                MemberRow::Member { index, .. } => {
                    self.member_row(members.member(*index), rights, cx)
                }
            })
            .collect();
        if let Some(label) = show_more_label(list.rows.len(), shown) {
            rows.push(
                h_flex()
                    .w_full()
                    .py(px(12.))
                    .justify_center()
                    .child(kit::button(
                        "room-members-more",
                        label,
                        Tone::Secondary,
                        cx.listener(|this, _, _, cx| {
                            this.members.pages += 1;
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
            );
        }
        // One element per row would give each its own hairline.
        vec![v_flex().w_full().children(rows).into_any_element()]
    }

    fn header_row(&self, text: String) -> AnyElement {
        div()
            .w_full()
            .px(px(16.))
            .pt(px(12.))
            .pb(px(4.))
            .text_size(fs(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .opacity(0.6)
            .child(text)
            .into_any_element()
    }

    fn member_row(
        &self,
        member: &MemberSummary,
        rights: UnbanRights,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let name = member.name().to_owned();
        let since = member.since.map(local_date_label);
        let detail = member_detail(member, since.as_deref());
        let unban = (member.membership == Membership::Banned
            && rights.may_unban(member.power_level))
        .then(|| {
            let user_id = member.user_id.clone();
            let busy = self.members.unbanning.as_deref() == Some(member.user_id.as_str());
            if !self.members.can_unban() {
                kit::disabled_button(
                    SharedString::from(format!("room-member-unban-{}", member.user_id)),
                    if busy {
                        diddy_i18n::t!("Unbanning…")
                    } else {
                        diddy_i18n::t!("Unban")
                    },
                    Tone::Secondary,
                )
                .into_any_element()
            } else {
                kit::button(
                    SharedString::from(format!("room-member-unban-{}", member.user_id)),
                    diddy_i18n::t!("Unban"),
                    Tone::Secondary,
                    cx.listener(move |this, _, _, cx| this.unban(user_id.clone(), cx)),
                )
                .into_any_element()
            }
        });
        h_flex()
            .w_full()
            .min_h(px(52.))
            .px(px(16.))
            .py(px(8.))
            .gap(px(12.))
            .child(
                Avatar::new(name.clone())
                    .seed(member.user_id.clone())
                    .place_on_phone(crate::avatar_motion_model::AvatarPlace::MemberList)
                    .image(member.avatar_url.clone())
                    .size(px(if theme.cell.is_some() { 40. } else { 32. })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(if theme.cell.is_some() { 16. } else { 13. }))
                            .line_height(fs(if theme.cell.is_some() { 21. } else { 18. }))
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(
                        div()
                            .when(theme.cell.is_none(), |el| el.truncate())
                            .when(theme.cell.is_some(), |el| el.line_clamp(3))
                            .text_size(fs(if theme.cell.is_some() { 12.5 } else { 12. }))
                            .line_height(fs(if theme.cell.is_some() { 18. } else { 16. }))
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    ),
            )
            .children(unban)
            .into_any_element()
    }
}

/// What the room's levels let the user do about bans.
fn unban_rights(roles: &RoomRoles) -> UnbanRights {
    UnbanRights {
        own_level: roles.own_level,
        ban: roles.level(Permission::Ban),
        kick: roles.level(Permission::Kick),
    }
}
