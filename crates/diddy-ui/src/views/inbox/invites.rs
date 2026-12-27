//! Inbox → Invites: the pending invites as cards, split into Primary (from
//! someone the user shares a room with), Public and Spam, with "Decline All"
//! for Public and "Decline All" / "Report All" / "Block All" for Spam
//! (`app/pages/client/inbox/Invites.tsx`). The split and the wording are in
//! [`crate::inbox_model`].

use std::collections::{HashMap, HashSet};

use diddy_core::{CoreFuture, InviteSummary};
use futures_util::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, Entity, FontWeight, Hsla, SharedString, Window, anchored, deferred, div,
    point, px,
};

use crate::components::{
    Alert, Avatar, Button, EmptyState, SegmentedControl, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::inbox_model::{
    InviteGroup, SPAM_REPORT_REASON, SPAM_WARNING, SortedInvites, bulk_confirmation, invite_badges,
    invite_from, invite_reason, senders, senders_to_block, spam_count_title,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::timeline_model::local_message_time_label;
use crate::views::page_kit::{Tone, card, chip, note, page_body, page_column, page_header};

// A bulk action of the Public or Spam tab.
use crate::inbox_model::BulkAction as Bulk;

/// Requests of a bulk action that are under way at the same time.
const AT_ONCE: usize = 4;

pub struct InvitesView {
    state: Entity<AppState>,
    filter: InviteGroup,
    /// The pending invites by tab, kept up with the state's.
    invites: SortedInvites,
    /// The account's ignore list, once known; "Block All" skips those.
    ignored: Option<Vec<String>>,
    /// Invites being accepted or declined.
    busy: HashSet<String>,
    /// Why accepting or declining an invite failed.
    errors: HashMap<String, String>,
    /// The bulk action that runs.
    bulk: Option<Bulk>,
    /// The bulk action that waits for its confirmation.
    confirm_bulk: Option<Bulk>,
    bulk_error: Option<String>,
    /// "Report All" went through; the button goes away, as in the previous
    /// client.
    reported: bool,
    /// The spam invites are listed below their warning card.
    show_spam: bool,
}

impl InvitesView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, _, cx| {
            this.load_details(cx);
            cx.notify();
        })
        .detach();
        let mut view = Self {
            state,
            filter: InviteGroup::Primary,
            invites: SortedInvites::default(),
            ignored: None,
            busy: HashSet::new(),
            errors: HashMap::new(),
            bulk: None,
            confirm_bulk: None,
            bulk_error: None,
            reported: false,
            show_spam: false,
        };
        view.load_details(cx);
        view.load_ignored(cx);
        view
    }

    /// Takes over changed invites and asks for the details of new ones.
    fn load_details(&mut self, cx: &mut Context<Self>) {
        let Some(rooms) = self.invites.set_invites(&self.state.read(cx).invites) else {
            return;
        };
        let request = self.state.read(cx).core().invite_details();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| match result {
                Ok(details) => {
                    if this.invites.set_details(&rooms, details) {
                        cx.notify();
                    }
                }
                Err(err) => tracing::warn!("loading the invite details failed: {err:#}"),
            })
            .ok();
        })
        .detach();
    }

    fn load_ignored(&mut self, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().ignored_users();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(list) => this.ignored = Some(list),
                    Err(err) => tracing::warn!("loading the ignore list failed: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_filter(&mut self, filter: InviteGroup, cx: &mut Context<Self>) {
        self.filter = filter;
        self.bulk_error = None;
        cx.notify();
    }

    fn accept(&mut self, room_id: String, cx: &mut Context<Self>) {
        if !self.busy.insert(room_id.clone()) {
            return;
        }
        self.errors.remove(&room_id);
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let request = self.state.read(cx).core().accept_invite(room_id.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy.remove(&room_id);
                match result {
                    Ok(()) => this
                        .state
                        .update(cx, |state, cx| state.reveal_asked_room(ticket, room_id, cx)),
                    Err(err) => {
                        this.errors.insert(room_id, format!("{err:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn decline(&mut self, room_id: String, cx: &mut Context<Self>) {
        if !self.busy.insert(room_id.clone()) {
            return;
        }
        self.errors.remove(&room_id);
        let request = self
            .state
            .read(cx)
            .core()
            .decline_invite(room_id.clone(), false);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy.remove(&room_id);
                if let Err(err) = result {
                    this.errors.insert(room_id, format!("{err:#}"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The rooms of the open tab's invites and their senders not blocked yet.
    fn bulk_targets(&self) -> (Vec<String>, Vec<String>) {
        let invites = self.invites.in_group(self.filter);
        let rooms: Vec<String> = invites
            .iter()
            .map(|invite| invite.room_id.clone())
            .collect();
        let ignored = self.ignored.clone().unwrap_or_default();
        let blocked: Vec<String> = senders_to_block(&invites, &ignored)
            .into_iter()
            .map(str::to_owned)
            .collect();
        (rooms, blocked)
    }

    /// Asks before a bulk action: one click must not decline or block a
    /// whole list.
    fn ask_bulk(&mut self, bulk: Bulk, cx: &mut Context<Self>) {
        if self.bulk.is_none() {
            self.confirm_bulk = Some(bulk);
            cx.notify();
        }
    }

    fn cancel_bulk(&mut self, cx: &mut Context<Self>) {
        self.confirm_bulk = None;
        cx.notify();
    }

    /// The confirmation of the asked bulk action, over the whole window.
    fn render_bulk_confirmation(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let bulk = self.confirm_bulk?;
        let (rooms, blocked) = self.bulk_targets();
        let count = if bulk == Bulk::Block {
            blocked.len()
        } else {
            rooms.len()
        };
        let (title, text, action) = bulk_confirmation(bulk, count);
        let alert = Alert::new("invites-bulk-confirm", title)
            .text(text)
            .button(
                Button::new("invites-bulk-confirm-button", action)
                    .danger()
                    .on_click(cx.listener(move |this, _, _, cx| this.run_bulk(bulk, cx))),
            )
            .button(
                Button::new("invites-bulk-cancel", diddy_i18n::t!("Cancel"))
                    .secondary()
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_bulk(cx))),
            );
        let size = window.viewport_size();
        Some(
            deferred(
                anchored()
                    .position(point(px(0.), px(0.)))
                    .child(div().relative().w(size.width).h(size.height).child(alert)),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn run_bulk(&mut self, bulk: Bulk, cx: &mut Context<Self>) {
        self.confirm_bulk = None;
        if self.bulk.is_some() {
            cx.notify();
            return;
        }
        let (rooms, blocked) = self.bulk_targets();
        self.bulk = Some(bulk);
        self.bulk_error = None;
        let core = self.state.read(cx).core().clone();
        cx.spawn(async move |this, cx| {
            let result = match bulk {
                Bulk::Decline => each(rooms, |room| core.decline_invite(room, false)).await,
                Bulk::Report => {
                    let report = |room| core.report_room(room, SPAM_REPORT_REASON.to_owned());
                    each(rooms, report).await
                }
                // They all go on one list, which is written once.
                Bulk::Block => core.ignore_users(blocked).await,
            };
            let first_error = result.err().map(|err| format!("{err:#}"));
            this.update(cx, |this, cx| {
                this.bulk = None;
                match (&first_error, bulk) {
                    (None, Bulk::Report) => this.reported = true,
                    (_, Bulk::Block) => this.load_ignored(cx),
                    _ => {}
                }
                this.bulk_error = first_error;
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_filters(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::Div {
        if theme.cell.is_some() {
            return self.render_segments(cx);
        }
        let chips = InviteGroup::ALL.map(|group| {
            let selected = self.filter == group;
            let count = self.invites.count(group);
            let tone = if group == InviteGroup::Spam {
                Tone::Critical
            } else {
                Tone::Accent
            };
            let badge = (count > 0).then(|| {
                let (fill, text) = if selected {
                    // The fill of a chip can be see-through: as a text it
                    // would vanish.
                    let (fill, text) = tone.colors(theme);
                    (text, theme.card.blend(fill))
                } else {
                    (theme.secondary, theme.foreground)
                };
                count_badge(count, fill, text)
            });
            chip(
                ElementId::Name(format!("invites-filter-{}", group.label()).into()),
                group.label(),
                selected,
                tone,
                theme,
            )
            .children(badge)
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(group, cx)))
        });
        h_flex().flex_wrap().gap(px(8.)).children(chips)
    }

    /// The filters as a phone switches between lists: one control across the screen.
    fn render_segments(&self, cx: &mut Context<Self>) -> gpui::Div {
        let labels = InviteGroup::ALL
            .iter()
            .map(|group| match self.invites.count(*group) {
                0 => SharedString::from(group.label()),
                count => format!("{} ({count})", group.label()).into(),
            })
            .collect();
        let selected = InviteGroup::ALL
            .iter()
            .position(|group| *group == self.filter)
            .unwrap_or_default();
        let this = cx.weak_entity();
        h_flex().w_full().child(
            SegmentedControl::new("invites-filter", labels, selected).on_select(
                move |index, _, cx| {
                    this.update(cx, |this, cx| this.set_filter(InviteGroup::ALL[index], cx))
                        .ok();
                },
            ),
        )
    }

    fn render_card(
        &self,
        invite: &InviteSummary,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let details = self.invites.details(&invite.room_id);
        let busy = self.busy.contains(&invite.room_id) || self.bulk.is_some();
        let id = |what: &str| ElementId::Name(format!("{what}-{}", invite.room_id).into());
        let badges: Vec<AnyElement> = invite_badges(invite, details)
            .into_iter()
            .map(|badge| {
                div()
                    .flex_none()
                    .px(px(8.))
                    .rounded_full()
                    .bg(theme.foreground.opacity(0.08))
                    .text_size(fs(font_size::CAPTION2))
                    .line_height(fs(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(badge.label())
                    .into_any_element()
            })
            .collect();
        let avatar = Avatar::new(invite.name.clone())
            .seed(invite.room_id.clone())
            .tinted()
            .radius(radius::ROW)
            .size(px(if theme.cell.is_some() { 52. } else { 40. }));
        let avatar = if self.filter.shows_avatars() {
            avatar.image(invite.avatar_url.clone())
        } else {
            avatar
        };
        let topic = details
            .map(|details| details.topic.clone())
            .filter(|topic| !topic.is_empty());
        let error = self.errors.get(&invite.room_id).cloned();
        let (accept_id, decline_id) = (invite.room_id.clone(), invite.room_id.clone());
        let time = details
            .and_then(|details| details.invited_at_ms)
            .filter(|ms| *ms != 0)
            .map(local_message_time_label);
        let reason = details
            .and_then(|details| details.reason.as_deref())
            .map(invite_reason);
        let from = match time {
            Some(time) => format!("{} · {time}", invite_from(invite)),
            None => invite_from(invite),
        };
        card(theme)
            .p(px(16.))
            .gap(px(12.))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(12.))
                    .items_start()
                    .child(
                        h_flex()
                            .flex_1()
                            .when(theme.cell.is_none(), |el| el.min_w(px(280.)))
                            .when(theme.cell.is_some(), |el| el.flex_none().w_full().min_w_0())
                            .gap(px(12.))
                            .items_start()
                            .child(avatar)
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        h_flex()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(fs(font_size::CALLOUT))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(invite.name.clone()),
                                            )
                                            .children(badges),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(font_size::CAPTION))
                                            .text_color(theme.muted_foreground)
                                            .child(from),
                                    )
                                    .children(topic.map(|topic| {
                                        div().truncate().text_size(fs(font_size::BODY)).child(topic)
                                    }))
                                    .children(reason.map(|reason| {
                                        div()
                                            .mt(px(4.))
                                            .pl(px(8.))
                                            .border_l_2()
                                            .border_color(theme.foreground.opacity(0.2))
                                            .text_size(fs(font_size::BODY))
                                            .child(reason)
                                    }))
                                    .children(error.map(|error| {
                                        div()
                                            .text_size(fs(font_size::CAPTION))
                                            .text_color(theme.danger)
                                            .child(error)
                                    })),
                            ),
                    )
                    .child(if theme.cell.is_some() {
                        // As wide as the card together, the one to take last, by the thumb.
                        let half = |button: Button| v_flex().flex_1().min_w_0().child(button);
                        h_flex()
                            .w_full()
                            .gap(px(8.))
                            .child(half(
                                Button::new(id("invite-decline"), diddy_i18n::t!("Decline"))
                                    .secondary()
                                    .large()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.decline(decline_id.clone(), cx)
                                    })),
                            ))
                            .child(half(
                                Button::new(id("invite-accept"), diddy_i18n::t!("Accept"))
                                    .primary()
                                    .large()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.accept(accept_id.clone(), cx)
                                    })),
                            ))
                    } else {
                        h_flex()
                            .flex_1()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new(id("invite-decline"), diddy_i18n::t!("Decline"))
                                    .secondary()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.decline(decline_id.clone(), cx)
                                    })),
                            )
                            .child(
                                Button::new(id("invite-accept"), diddy_i18n::t!("Accept"))
                                    .soft()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.accept(accept_id.clone(), cx)
                                    })),
                            )
                    }),
            )
            .into_any_element()
    }

    fn render_bulk_button(
        &self,
        id: &'static str,
        label: &'static str,
        bulk: Bulk,
        danger: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let button = Button::new(id, label)
            .loading(self.bulk == Some(bulk))
            .disabled(self.bulk.is_some())
            .on_click(cx.listener(move |this, _, _, cx| this.ask_bulk(bulk, cx)));
        if danger {
            button.danger()
        } else {
            button.secondary()
        }
    }

    fn render_group(
        &self,
        invites: &[&InviteSummary],
        public: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = self.filter;
        let bulk_error = self
            .bulk_error
            .clone()
            .map(|error| note(Tone::Critical, theme).child(error));
        let body: AnyElement = if invites.is_empty() {
            let (title, text) = group.empty_text(public);
            let glyph = match group {
                InviteGroup::Primary if public == 0 => Icon::CheckTwice,
                InviteGroup::Primary | InviteGroup::Public => Icon::Mail,
                InviteGroup::Spam => Icon::Warning,
            };
            let empty = EmptyState::new(glyph, title).text(text);
            if group == InviteGroup::Primary && public > 0 {
                empty.action(
                    Button::new("invites-show-public", diddy_i18n::t!("Show Public Invites"))
                        .soft()
                        .on_click(
                            cx.listener(|this, _, _, cx| this.set_filter(InviteGroup::Public, cx)),
                        ),
                )
            } else {
                empty
            }
            .into_any_element()
        } else if group == InviteGroup::Spam {
            self.render_spam(invites, theme, cx)
        } else {
            v_flex()
                .gap(px(8.))
                .children(
                    invites
                        .iter()
                        .map(|invite| self.render_card(invite, theme, cx)),
                )
                .into_any_element()
        };
        v_flex()
            .gap(px(8.))
            .children(bulk_error)
            .child(body)
            .into_any_element()
    }

    fn render_spam(
        &self,
        invites: &[&InviteSummary],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let can_block = match &self.ignored {
            Some(ignored) => !senders_to_block(invites, ignored).is_empty(),
            None => !senders(invites).is_empty(),
        };
        let mut buttons =
            h_flex()
                .flex_wrap()
                .justify_center()
                .gap(px(8.))
                .child(self.render_bulk_button(
                    "invites-spam-decline",
                    diddy_i18n::t!("Decline All"),
                    Bulk::Decline,
                    true,
                    cx,
                ));
        if !self.reported {
            buttons = buttons.child(self.render_bulk_button(
                "invites-spam-report",
                diddy_i18n::t!("Report All"),
                Bulk::Report,
                false,
                cx,
            ));
        }
        if can_block {
            buttons = buttons.child(self.render_bulk_button(
                "invites-spam-block",
                diddy_i18n::t!("Block All"),
                Bulk::Block,
                false,
                cx,
            ));
        }
        let show = self.show_spam;
        let toggle = Button::new(
            "invites-spam-toggle",
            if show {
                diddy_i18n::t!("Hide All")
            } else {
                diddy_i18n::t!("View All")
            },
        )
        .secondary()
        .before(icon(
            if show {
                Icon::ChevronTop
            } else {
                Icon::ChevronBottom
            },
            px(14.),
        ))
        .on_click(cx.listener(|this, _, _, cx| {
            this.show_spam = !this.show_spam;
            cx.notify();
        }));
        let warning = card(theme)
            .p(px(16.))
            .items_center()
            .gap(px(8.))
            .child(icon(Icon::Warning, px(48.)).color(theme.foreground.opacity(0.7)))
            .child(
                div()
                    .text_size(fs(font_size::TITLE2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(spam_count_title(invites.len())),
            )
            .child(
                div()
                    .max_w(px(420.))
                    .text_center()
                    .text_size(fs(font_size::BODY))
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::text(SPAM_WARNING)),
            )
            .child(buttons)
            .child(toggle);
        v_flex()
            .gap(px(4.))
            .child(warning)
            .when(show, |el| {
                el.children(
                    invites
                        .iter()
                        .map(|invite| self.render_card(invite, theme, cx)),
                )
            })
            .into_any_element()
    }
}

/// Makes `request` for each of `rooms`, a few at a time. One that fails stops no
/// other; the error is that of the first room that has one.
async fn each(
    rooms: Vec<String>,
    request: impl Fn(String) -> CoreFuture<()>,
) -> anyhow::Result<()> {
    let mut answers = futures_util::stream::iter(rooms)
        .map(request)
        .buffered(AT_ONCE);
    let mut result = Ok(());
    while let Some(answer) = answers.next().await {
        result = result.and(answer);
    }
    result
}

/// The count after a filter chip's label.
fn count_badge(count: usize, fill: Hsla, text: Hsla) -> AnyElement {
    div()
        .min_w(px(18.))
        .h(px(18.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .text_color(text)
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .child(SharedString::from(count.to_string()))
        .into_any_element()
}

impl Render for InvitesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let shown = self.invites.in_group(self.filter);
        let public = self.invites.count(InviteGroup::Public);
        let decline_all = (self.filter == InviteGroup::Public && !shown.is_empty()).then(|| {
            self.render_bulk_button(
                "invites-decline-all",
                diddy_i18n::t!("Decline All"),
                Bulk::Decline,
                false,
                cx,
            )
        });
        let filters = self
            .render_filters(&theme, cx)
            .child(div().flex_1())
            .children(decline_all);
        let column = page_column()
            .gap(px(16.))
            .child(filters)
            .child(self.render_group(&shown, public, &theme, cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(page_header(Icon::Mail, diddy_i18n::t!("Invites"), None, cx))
            .child(page_body("invites-body").child(column))
            .children(self.render_bulk_confirmation(window, cx))
    }
}
