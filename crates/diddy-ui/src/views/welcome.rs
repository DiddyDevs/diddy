//! The home page, shown while no room is open: what waits for the user, the
//! conversations to go back to and the ways to start a new one.

use std::collections::{HashMap, HashSet};
use web_time::{Duration, Instant};

use diddy_core::{InviteSummary, RoomSummary};
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, ElementId, Entity, FontWeight, MouseButton, MouseDownEvent, Pixels,
    ScrollHandle, SharedString, StyleRefinement, WeakEntity, Window, div, px,
};

use super::onboarding::{GuideAhead, RecoveryReminder};
use super::room_dialogs::RoomDialogs;
use super::security::SetUpRecovery;
use super::sidebar::Sidebar;
use super::trust_mark;
use crate::components::{
    Avatar, Button, focus, h_flex, icon, skeleton, unread_badge, v_flex, virtual_rows,
};
use crate::home_model::{self as model, HomeState};
use crate::icons::Icon;
use crate::inbox_model::invite_from;
use crate::rail::{self, Unread};
use crate::room_preview::{RowClock, preview_line};
use crate::state::{AppState, Page, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::verification_prompt_model::recovery_missing;
use diddy_i18n::t;

/// The project's repository; "Source Code" opens it.
pub(crate) const REPO_URL: &str = "https://github.com/DiddyDevs/diddy";
/// The page reads as one column in a wide window.
const COLUMN: f32 = 760.;
const AVATAR: f32 = 40.;
/// Every row of a conversation is this high, as [`virtual_rows`] needs.
const ROW: f32 = 56.;

/// Where the releases are listed.
pub(crate) fn releases_url() -> String {
    format!("{REPO_URL}/releases")
}

/// The same group of friends as on the website, scaled down for narrow windows.
pub(super) fn crew() -> impl IntoElement {
    crate::theme::img(crate::assets::CREW)
        .w_full()
        .max_w(px(400.))
        .h(px(86.))
        .flex_none()
        .object_fit(gpui::ObjectFit::Contain)
}

pub struct HomePage {
    state: Entity<AppState>,
    dialogs: Entity<RoomDialogs>,
    /// Has the menu of a room.
    sidebar: WeakEntity<Sidebar>,
    /// Since when the account of this generation is known to have no rooms.
    empty_since: Option<(u64, Instant)>,
    /// Every unread conversation is listed, not only the first few.
    all_unread: bool,
    scroll: ScrollHandle,
    /// Invitations being answered.
    busy: HashSet<String>,
    /// Why answering an invitation failed.
    errors: HashMap<String, String>,
}

impl HomePage {
    pub fn new(
        dialogs: Entity<RoomDialogs>,
        sidebar: WeakEntity<Sidebar>,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        cx.observe_global::<GuideAhead>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<RecoveryReminder>(|_, cx| cx.notify())
            .detach();
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::settings::store(cx), |_, _, cx| cx.notify())
            .detach();
        redraw_on(&state, cx, |this: &Self, change, cx| match change {
            StateChange::Presence(user_id) | StateChange::Profile(user_id) => {
                this.state.read(cx).is_dm_partner(user_id)
            }
            StateChange::RoomActivity => true,
            StateChange::RoomTyping
            | StateChange::Toasts
            | StateChange::CallActivity
            | StateChange::AccountUnread
            | StateChange::RoomThreads { .. } => false,
        });
        Self {
            state,
            dialogs,
            sidebar,
            empty_since: None,
            all_unread: false,
            scroll: ScrollHandle::new(),
            busy: HashSet::new(),
            errors: HashMap::new(),
        }
    }

    /// How long the account has been without rooms. The page looks again when
    /// the first sync has had its time.
    fn waited(&mut self, cx: &mut Context<Self>) -> Duration {
        let generation = self.state.read(cx).core_generation();
        match self.empty_since {
            Some((known, since)) if known == generation => since.elapsed(),
            _ => {
                self.empty_since = Some((generation, Instant::now()));
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(model::FIRST_SYNC).await;
                    this.update(cx, |this, cx| {
                        cx.notify();
                        this.sidebar.update(cx, |_, cx| cx.notify()).ok();
                    })
                    .ok();
                })
                .detach();
                Duration::ZERO
            }
        }
    }

    /// What the account has to show; the room list next to the page asks too.
    pub fn shown(&mut self, cx: &mut Context<Self>) -> HomeState {
        let state = self.state.read(cx);
        let (rooms, invites) = (state.rooms.len(), state.invites.len());
        let waited = if rooms + invites == 0 {
            self.waited(cx)
        } else {
            self.empty_since = None;
            Duration::ZERO
        };
        model::home_state(rooms, invites, waited)
    }

    fn answer_invite(&mut self, room_id: String, accept: bool, cx: &mut Context<Self>) {
        if !self.busy.insert(room_id.clone()) {
            return;
        }
        self.errors.remove(&room_id);
        let ticket = accept.then(|| self.state.update(cx, |state, _| state.ask_for_room()));
        let core = self.state.read(cx).core();
        let request = if accept {
            core.accept_invite(room_id.clone())
        } else {
            core.decline_invite(room_id.clone(), false)
        };
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy.remove(&room_id);
                match result {
                    Ok(()) => {
                        if let Some(ticket) = ticket {
                            this.state.update(cx, |state, cx| {
                                state.reveal_asked_room(ticket, room_id, cx)
                            });
                        }
                    }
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

    fn open_page(&self, page: Page, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.open_page(page, cx));
    }

    /// The ways to a new conversation. The first is the one most people want.
    fn render_actions(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let card = |id: &'static str, glyph: Icon, label: &'static str, main: bool| {
            let (fill, hover, tile, color) = if main {
                (
                    theme.primary.opacity(0.14),
                    theme.primary.opacity(0.22),
                    theme.primary,
                    theme.primary_foreground,
                )
            } else {
                (
                    theme.foreground.opacity(0.045),
                    theme.foreground.opacity(0.09),
                    theme.foreground.opacity(0.09),
                    theme.foreground,
                )
            };
            let card = v_flex()
                .id(id)
                .flex_1()
                .min_w(px(150.))
                .p(px(12.))
                .gap(px(10.))
                .rounded(radius::PANEL)
                .bg(fill)
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .active(|el| el.opacity(0.8))
                .child(
                    div()
                        .size(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(radius::CONTROL)
                        .bg(tile)
                        .child(icon(glyph, px(18.)).color(color)),
                )
                .child(
                    div()
                        .text_size(fs(font_size::BODY))
                        .line_height(fs(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                );
            focus::control(card, theme)
        };
        let (create, join) = (self.dialogs.clone(), self.dialogs.clone());
        h_flex()
            .flex_wrap()
            .items_stretch()
            .gap(px(8.))
            .child(
                card("home-new-message", Icon::Message, t!("New Message"), true)
                    .on_click(cx.listener(|this, _, _, cx| this.open_page(Page::CreateChat, cx))),
            )
            .child(
                card("home-create", Icon::Plus, t!("Create Room"), false).on_click(
                    move |_, window, cx| {
                        create.update(cx, |dialogs, cx| dialogs.open_create(window, cx))
                    },
                ),
            )
            .child(
                card("home-join", Icon::Link, t!("Join with Address"), false).on_click(
                    move |_, window, cx| {
                        join.update(cx, |dialogs, cx| dialogs.open_join(window, cx))
                    },
                ),
            )
            .child(
                card(
                    "home-explore",
                    Icon::Explore,
                    t!("Explore Community"),
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_page(Page::Explore, cx))),
            )
    }

    fn recovery_card(
        &self,
        shown: HomeState,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.state.read(cx);
        if !model::show_recovery_card(
            shown,
            state.own_user_id(),
            cx.try_global::<RecoveryReminder>()?.0.as_deref(),
            cx.try_global::<GuideAhead>()?.0,
            recovery_missing(&state.encryption, state.session_expired),
        ) {
            return None;
        }
        let generation = state.core_generation();
        let owner = state.own_user_id()?.to_owned();
        let create = Button::new("home-create-recovery", t!("Create…"))
            .soft()
            .on_click(move |_, window, cx| {
                window.dispatch_action(SetUpRecovery.boxed_clone(), cx);
            });
        let later = Button::new("home-recovery-later", t!("Not now")).on_click(cx.listener(
            move |this, _, _, cx| {
                let state = this.state.read(cx);
                if state.core_generation() != generation
                    || state.own_user_id() != Some(owner.as_str())
                {
                    return;
                }
                let owner = owner.clone();
                let save = state
                    .core()
                    .edit_onboarding(move |onboarding| onboarding.dismiss_recovery(&owner));
                cx.set_global(RecoveryReminder(None));
                crate::spawn_request(cx, async move {
                    if let Err(err) = save.await {
                        tracing::warn!("saving recovery reminder dismissal failed: {err:#}");
                    }
                })
                .detach();
            },
        ));
        Some(
            v_flex()
                .mx(px(10.))
                .p(px(12.))
                .gap(px(8.))
                .rounded(radius::PANEL)
                .bg(theme.foreground.opacity(0.045))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(icon(Icon::ShieldLock, px(18.)).color(theme.primary))
                        .child(
                            div()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t!("Save a recovery key")),
                        ),
                )
                .child(div().text_color(theme.muted_foreground).child(t!(
                    "Without it, your encrypted messages are lost if you lose this device."
                )))
                .child(h_flex().flex_wrap().gap(px(6.)).child(create).child(later))
                .into_any_element(),
        )
    }

    /// `total` invitations wait, of which `shown` are listed here.
    fn render_invites(
        &self,
        shown: &[InviteSummary],
        total: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if total == 0 {
            return None;
        }
        let rows: Vec<_> = shown
            .iter()
            .map(|invite| self.render_invite(invite, theme, cx))
            .collect();
        let link = (total > shown.len()).then(|| {
            text_link(
                "home-more-invites",
                t!("Show all {{count}}", count = total),
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.open_inbox(Page::Invites, cx));
            }))
            .into_any_element()
        });
        Some(section(t!("Invites"), link, rows, theme).into_any_element())
    }

    fn render_invite(
        &self,
        invite: &InviteSummary,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = self.busy.contains(&invite.room_id);
        let id = |what: &str| ElementId::Name(format!("{what}-{}", invite.room_id).into());
        let (accept, decline) = (invite.room_id.clone(), invite.room_id.clone());
        let error = self.errors.get(&invite.room_id).cloned();
        let (line, color) = match error {
            Some(error) => (error, theme.danger),
            None => (invite_from(invite), theme.muted_foreground),
        };
        // No picture: it would come from somebody the user may not know.
        row_shape()
            .child(
                Avatar::new(invite.name.clone())
                    .seed(invite.room_id.clone())
                    .tinted()
                    .size(px(AVATAR)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(row_name(invite.name.clone()).font_weight(FontWeight::SEMIBOLD))
                    .child(row_line(line).text_color(color)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(6.))
                    .child(
                        Button::new(id("home-decline"), t!("Decline"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_invite(decline.clone(), false, cx)
                            })),
                    )
                    .child(
                        Button::new(id("home-accept"), t!("Accept"))
                            .soft()
                            .loading(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_invite(accept.clone(), true, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_room(
        &self,
        room: &RoomSummary,
        row_height: Pixels,
        clock: RowClock,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let partner = room.dm_user_id.as_ref().filter(|_| room.is_direct);
        if let Some(user_id) = partner {
            self.state
                .update(cx, |state, cx| state.ensure_profile(user_id, cx));
        }
        let state = self.state.read(cx);
        let profile = partner.and_then(|user_id| state.profile(user_id));
        let picture = rail::dm_row_picture(room, room.partner_avatar(profile)).map(str::to_owned);
        let presence = partner
            .and_then(|user_id| state.presences.get(user_id))
            .map(|presence| presence.state);
        // Which "General" it is.
        let space = rail::top_space_of(room, &state.spaces).map(|space| space.name.clone());
        let title = room.title().to_owned();
        let unread = Unread::of(room);
        let face = if room.is_direct || picture.is_some() {
            let avatar = Avatar::new(title.clone())
                .seed(partner.unwrap_or(&room.id).clone())
                .image(picture)
                .tinted()
                .presence_ring(theme.solid(theme.card))
                .size(px(AVATAR));
            match presence {
                Some(presence) => avatar.presence(presence),
                None => avatar,
            }
            .into_any_element()
        } else {
            div()
                .size(px(AVATAR))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.foreground.opacity(0.07))
                .child(icon(rail::room_icon(room), px(20.)).color(theme.foreground.opacity(0.75)))
                .into_any_element()
        };
        let line = room
            .latest
            .as_deref()
            .map(preview_line)
            .or_else(|| room.topic.clone());
        let warning = room.latest.as_ref().and_then(|latest| latest.trust);
        let time = room.latest.as_ref().map(|latest| clock.label(latest.at_ms));
        let quiet = theme
            .foreground
            .opacity(if unread.is_empty() { 0.6 } else { 0.85 });
        let hover = theme.list_hover;
        let (room_id, menu_id) = (room.id.clone(), room.id.clone());
        let menu_title = title.clone();
        let row = row_shape()
            .h(row_height)
            .id(ElementId::Name(format!("home-room-{}", room.id).into()))
            .cursor_pointer()
            .hover(move |el| el.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                let room_id = room_id.clone();
                this.state
                    .update(cx, |state, cx| state.reveal_room(room_id, cx));
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let (id, title) = (menu_id.clone(), menu_title.clone());
                    this.sidebar
                        .update(cx, |sidebar, cx| {
                            sidebar.open_room_menu(event.position, id, title, cx)
                        })
                        .ok();
                }),
            )
            .child(face)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(row_name(title).font_weight(if unread.is_empty() {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::SEMIBOLD
                            }))
                            .children(space.map(|space| {
                                row_line(space).flex_1().text_color(theme.muted_foreground)
                            })),
                    )
                    .children(line.map(|line| {
                        h_flex()
                            .gap(px(6.))
                            .children(trust_mark::sign("latest-trust".into(), warning, theme))
                            .child(row_line(line).flex_1().text_color(quiet))
                    })),
            )
            .child(
                v_flex()
                    .flex_none()
                    .items_end()
                    .justify_center()
                    .gap(px(2.))
                    .children(time.map(|time| {
                        div()
                            .text_size(fs(font_size::CAPTION2))
                            .line_height(fs(16.))
                            .text_color(quiet)
                            .child(time)
                    }))
                    .children((!unread.is_empty()).then(|| {
                        let count = rail::badge_label(unread.notifications.max(unread.highlights));
                        unread_badge(Some(count.into()), unread.highlights > 0, theme)
                    })),
            );
        focus::control(row, theme).into_any_element()
    }

    /// The rows of the rooms at `shown`. All unread rooms can be hundreds, and
    /// the page is drawn again with every sync and scroll step.
    fn render_rooms(
        &self,
        shown: Vec<usize>,
        row_height: Pixels,
        clock: RowClock,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme.clone();
        virtual_rows(
            shown.len(),
            row_height,
            px(0.),
            &self.scroll,
            cx,
            move |this, range, _, cx| {
                range
                    .map(|row| {
                        let room = this.state.read(cx).rooms.get(shown[row]).cloned();
                        match room {
                            Some(room) => this.render_room(&room, row_height, clock, &theme, cx),
                            None => div().into_any_element(),
                        }
                    })
                    .collect()
            },
        )
        .into_any_element()
    }

    /// The version, what is new in it and the code, for who looks for them.
    fn render_about(&self, theme: &Theme) -> Div {
        let link = |id: &'static str, label: SharedString, url: String| {
            text_link(id, label, theme).on_click(move |_, _, cx| cx.open_url(&url))
        };
        let dot = || div().child("·");
        h_flex()
            .flex_none()
            .flex_wrap()
            .justify_center()
            .gap(px(6.))
            .text_size(fs(font_size::CAPTION))
            .text_color(theme.muted_foreground)
            .child(format!("Diddy {}", env!("CARGO_PKG_VERSION")))
            .child(dot())
            .child(link(
                "welcome-releases",
                t!("What's New").into(),
                releases_url(),
            ))
            .child(dot())
            .child(link(
                "welcome-source",
                t!("Source Code").into(),
                REPO_URL.to_owned(),
            ))
    }
}

/// A quiet link in a line of text.
fn text_link(
    id: &'static str,
    label: impl Into<SharedString>,
    theme: &Theme,
) -> gpui::Stateful<Div> {
    let over = theme.foreground;
    let link = div()
        .id(id)
        .rounded(px(4.))
        .text_size(fs(font_size::CAPTION))
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(move |el| el.underline().text_color(over))
        .child(label.into());
    focus::control(link, theme)
}

/// A titled group of rows; `end` stands at the end of the title's line.
fn section(
    title: impl Into<SharedString>,
    end: Option<AnyElement>,
    rows: Vec<AnyElement>,
    theme: &Theme,
) -> Div {
    v_flex()
        .gap(px(4.))
        .child(
            h_flex()
                .px(px(10.))
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .text_size(fs(font_size::CAPTION))
                        .line_height(fs(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground.opacity(0.6))
                        .child(title.into()),
                )
                .children(end),
        )
        .child(v_flex().children(rows))
}

fn row_shape() -> Div {
    h_flex()
        .w_full()
        .min_h(fs(ROW))
        .px(px(10.))
        .py(px(6.))
        .gap(px(12.))
        .rounded(radius::ROW)
}

fn row_name(name: String) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(fs(font_size::BODY + 1.))
        .line_height(fs(20.))
        .child(name)
}

fn row_line(line: String) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(fs(font_size::CAPTION))
        .line_height(fs(17.))
        .child(line)
}

/// Rows in the place of the conversations while the first sync runs.
fn loading_rows(theme: &Theme) -> Vec<AnyElement> {
    [190., 130., 160.]
        .map(|width| {
            row_shape()
                .child(skeleton(px(AVATAR), px(AVATAR), theme))
                .child(
                    v_flex()
                        .gap(px(8.))
                        .child(skeleton(px(width), px(12.), theme))
                        .child(skeleton(px(width * 1.7), px(10.), theme)),
                )
                .into_any_element()
        })
        .into()
}

impl Render for HomePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let user_id = state.own_user_id().unwrap_or_default();
        let name = super::sidebar::own_display_name(state, user_id);
        let shown = self.shown(cx);

        // Taken out of the state, which drawing a row may change.
        let (found, invites, invited) = {
            let state = self.state.read(cx);
            let (invites, _) = model::home_invites(&state.invites);
            (
                model::conversations(&state.rooms, self.all_unread),
                invites.into_iter().cloned().collect::<Vec<_>>(),
                state.invites.len(),
            )
        };
        let unread_total = found.unread_total;
        let clock = RowClock::now(crate::settings::hour24(cx));
        // At small text sizes the fixed avatar and padding still have to fit.
        let row_height = fs(ROW).to_pixels(window.rem_size()).max(px(AVATAR + 12.));
        let mut sections = Vec::new();
        sections.extend(self.recovery_card(shown, &theme, cx));
        sections.extend(self.render_invites(&invites, invited, &theme, cx));
        let show_all = (unread_total > found.unread.len()).then(|| {
            text_link(
                "home-all-unread",
                t!("Show all {{count}}", count = unread_total),
                &theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.all_unread = true;
                cx.notify();
            }))
            .into_any_element()
        });
        for (title, end, rooms) in [
            (t!("Unread"), show_all, found.unread),
            (t!("Recent conversations"), None, found.recent),
        ] {
            if !rooms.is_empty() {
                let rows = vec![self.render_rooms(rooms, row_height, clock, &theme, cx)];
                sections.push(section(title, end, rows, &theme).into_any_element());
            }
        }
        if shown == HomeState::Loading {
            sections.push(v_flex().children(loading_rows(&theme)).into_any_element());
        }

        let greeting = v_flex()
            .gap(px(4.))
            .child(
                div()
                    .text_size(fs(font_size::TITLE2 + 2.))
                    .line_height(fs(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if shown == HomeState::Fresh {
                        t!("Welcome to Diddy").to_owned()
                    } else {
                        model::greeting(
                            jiff::ZonedDateTime::now().hour().unsigned_abs().into(),
                            &name,
                        )
                    }),
            )
            .child(
                div()
                    .text_size(fs(font_size::BODY + 1.))
                    .line_height(fs(20.))
                    .text_color(theme.muted_foreground)
                    .child(model::summary(shown, unread_total)),
            );
        let fresh = shown == HomeState::Fresh;
        let head = v_flex()
            .px(px(10.))
            .gap(px(20.))
            .when(fresh, |el| el.items_center().text_center())
            .when(fresh, |el| el.child(crew()))
            .child(greeting)
            .child(self.render_actions(&theme, cx).w_full().text_left());
        div()
            .id("home-page")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                v_flex()
                    .w_full()
                    .min_h_full()
                    .max_w(px(COLUMN))
                    .mx_auto()
                    .px(px(20.))
                    .pt(px(40.))
                    .pb(px(16.))
                    .gap(px(24.))
                    .when(fresh, |el| el.child(div().flex_1()))
                    .child(head)
                    .children(sections)
                    .child(div().flex_1())
                    .child(self.render_about(&theme)),
            )
    }
}

/// The page as a cached view: typing elsewhere does not draw it again.
pub(crate) fn cached(page: Entity<HomePage>) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(page.cached(StyleRefinement::default().size_full()))
        .into_any_element()
}
