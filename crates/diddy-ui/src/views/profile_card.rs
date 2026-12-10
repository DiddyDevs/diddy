//! The profile card: banner, avatar, name in the user's colour, user ID,
//! presence, badges, bio and links. [`card_body`] draws it, for the popover
//! of [`ProfileCard`] next to the clicked name and for the preview of the
//! profile settings.
//!
//! On somebody else's card, Call and Message sit right of the avatar and a
//! row of chips (share, server, power, mutual rooms, options) below; the
//! options hold Invite, Block and the moderation of the room the card was
//! opened in (`chips.rs`, `dialogs.rs`).

mod chips;
mod dialogs;

use std::sync::Arc;
use std::time::Duration;

use diddy_core::{Badge, MemberModeration, Presence, UserProfile, UserRef};
use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, App, ClipboardItem, ElementId, Entity, EventEmitter, FocusHandle,
    FontWeight, Hsla, Image, ImageSource, KeyDownEvent, ObjectFit, Pixels, Point, SharedString,
    Window, anchored, deferred, div, img, linear_color_stop, linear_gradient, point, px,
};

use self::dialogs::CardDialog;
use crate::components::{Avatar, Spinner, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::images;
use crate::profile_card_model::{CARD_WIDTH, WINDOW_MARGIN, card_position, dark_text_on};
use crate::profile_model::{name_color, parse_color, presence_label, shown_presence};
use crate::rail::RailSelection;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size};

const BANNER_HEIGHT: f32 = 120.;
const AVATAR_SIZE: f32 = 72.;
/// Ring around the avatar that sets it off from the banner.
const AVATAR_RING: f32 = 4.;
/// How long a chip shows its check after copying.
const COPIED_FOR: Duration = Duration::from_secs(2);
/// How long Call waits for a new direct chat to arrive before it calls.
const NEW_CHAT_WAIT: Duration = Duration::from_secs(10);
const NEW_CHAT_POLL: Duration = Duration::from_millis(200);

/// What one card shows.
pub struct CardData<'a> {
    pub user_id: &'a str,
    /// `None` while the profile is loading.
    pub profile: Option<&'a UserProfile>,
    /// Shown while there is no profile, or when it has no name or picture.
    pub fallback_name: &'a str,
    pub fallback_avatar: Option<&'a str>,
    pub presence: Option<Presence>,
    pub status_message: Option<&'a str>,
    /// Pictures that are picked but not uploaded yet.
    pub avatar_preview: Option<Arc<Image>>,
    pub banner_preview: Option<Arc<Image>>,
}

/// What the owner of a card adds to it.
#[derive(Default)]
pub struct CardParts {
    /// Buttons right of the avatar, below the banner (Call, Message).
    pub actions: Option<AnyElement>,
    /// The chips below the profile.
    pub meta: Option<AnyElement>,
    /// Notices and errors at the bottom.
    pub footer: Vec<AnyElement>,
}

/// The card without the surface around it.
pub fn card_body(data: CardData, parts: CardParts, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let diddy = data.profile.and_then(|p| p.diddy.as_ref());
    let name = data
        .profile
        .and_then(|p| p.display_name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| data.fallback_name.to_owned());
    let color = name_color(data.user_id, data.profile, &theme);

    let avatar = match data.avatar_preview {
        Some(picture) => img(ImageSource::from(picture))
            .size(px(AVATAR_SIZE))
            .rounded_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => {
            let url = data
                .profile
                .and_then(|p| p.avatar_url.clone())
                .or_else(|| data.fallback_avatar.map(str::to_owned));
            let mut avatar = Avatar::new(name.clone())
                .seed(data.user_id.to_owned())
                .image(url)
                .size(px(AVATAR_SIZE));
            if let Some(presence) = data.presence {
                avatar = avatar.presence(presence);
            }
            avatar.into_any_element()
        }
    };
    let presence_line = [
        data.presence.map(|p| presence_label(p).to_owned()),
        data.status_message
            .filter(|m| !m.trim().is_empty())
            .map(str::to_owned),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");

    let banner = banner(data.profile, data.banner_preview, color, cx);
    let badges: Vec<AnyElement> = data
        .profile
        .iter()
        .flat_map(|p| &p.badges)
        .enumerate()
        .map(|(ix, badge)| badge_chip(ix, badge, &theme, cx))
        .collect();
    let facts: Vec<(&'static str, String)> = diddy
        .and_then(|d| d.about.as_ref())
        .map(|about| {
            about
                .facts()
                .into_iter()
                .map(|(label, value)| (label, value.to_owned()))
                .collect()
        })
        .unwrap_or_default();
    let links = diddy.map(|d| d.links.clone()).unwrap_or_default();
    let bio = diddy.and_then(|d| d.bio.clone());
    let small = |text: String| {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    };

    let details = v_flex()
        .px_4()
        .pb_4()
        .gap_2()
        .child(
            h_flex()
                .mt(px(-(AVATAR_SIZE / 2. + AVATAR_RING)))
                .items_end()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .p(px(AVATAR_RING))
                        .rounded_full()
                        .bg(theme.popover)
                        .child(avatar),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .when(data.profile.is_none(), |el| {
                            el.child(Spinner::new().size(px(16.)))
                        })
                        .children(parts.actions),
                ),
        )
        .child(
            v_flex()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(name),
                )
                .child(small(data.user_id.to_owned())),
        )
        .when(!presence_line.is_empty(), |el| {
            el.child(small(presence_line))
        })
        .when(!badges.is_empty(), |el| {
            el.child(h_flex().flex_wrap().gap_1p5().children(badges))
        })
        .children(bio.map(|bio| div().text_sm().child(bio)))
        .children(
            facts
                .into_iter()
                .map(|(label, value)| small(format!("{label}: {value}"))),
        )
        .children(links.into_iter().enumerate().map(|(ix, link)| {
            let url = link.url.clone();
            div()
                .id(ElementId::named_usize("profile-link", ix))
                .text_xs()
                .truncate()
                .cursor_pointer()
                .text_color(theme.link)
                .hover(|el| el.underline())
                .child(link.url)
                .on_click(move |_, _, cx| cx.open_url(&url))
        }))
        .children(parts.meta)
        .children(parts.footer);

    v_flex()
        .w_full()
        .child(banner)
        .child(details)
        .into_any_element()
}

/// The banner picture, else the card colours of the profile, else the name
/// colour.
fn banner(
    profile: Option<&UserProfile>,
    preview: Option<Arc<Image>>,
    name: Hsla,
    cx: &mut App,
) -> AnyElement {
    let diddy = profile.and_then(|p| p.diddy.as_ref());
    let picture = preview.or_else(|| {
        diddy
            .and_then(|d| d.banner_mxc())
            .and_then(|uri| images::banner(uri, cx))
    });
    if let Some(picture) = picture {
        return img(ImageSource::from(picture))
            .w_full()
            .h(px(BANNER_HEIGHT))
            .flex_none()
            .rounded_t_lg()
            .object_fit(ObjectFit::Cover)
            .into_any_element();
    }
    let card = diddy.and_then(|d| d.card.as_ref());
    let color = |value: Option<&String>| value.and_then(|v| parse_color(v));
    let from = card.and_then(|c| color(c.from.as_ref()));
    let to = card.and_then(|c| color(c.to.as_ref()));
    let accent = card.and_then(|c| color(c.accent.as_ref()));
    let area = div()
        .w_full()
        .h(px(BANNER_HEIGHT))
        .flex_none()
        .rounded_t_lg();
    match (from, to) {
        (Some(from), Some(to)) => {
            let angle = card.and_then(|c| c.angle).unwrap_or(135.) as f32;
            area.bg(linear_gradient(
                angle,
                linear_color_stop(from, 0.),
                linear_color_stop(to, 1.),
            ))
        }
        _ => area.bg(from.or(accent).unwrap_or_else(|| name.opacity(0.5))),
    }
    .into_any_element()
}

/// A badge as a pill with its picture or emoji; the tooltip says who gave it.
fn badge_chip(ix: usize, badge: &Badge, theme: &Theme, cx: &mut App) -> AnyElement {
    let border = badge
        .color
        .as_deref()
        .and_then(parse_color)
        .unwrap_or(theme.border);
    let picture = badge
        .image_mxc
        .as_deref()
        .and_then(|uri| images::thumbnail(uri, 16, cx));
    let emoji = badge.emoji.clone().filter(|_| picture.is_none());
    let tooltip: SharedString = match &badge.given_by {
        Some(giver) => format!("{}, given by {giver}", badge.name).into(),
        None => badge.name.clone().into(),
    };
    h_flex()
        .id(ElementId::named_usize("profile-badge", ix))
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded_full()
        .border_1()
        .border_color(border)
        .text_xs()
        .children(picture.map(|picture| img(ImageSource::from(picture)).size(px(14.))))
        .children(emoji)
        .child(badge.name.clone())
        .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
        .into_any_element()
}

/// The profile's accent colour and the text colour that reads on it.
fn accent_of(profile: Option<&UserProfile>) -> Option<(Hsla, Hsla)> {
    let accent = profile?
        .diddy
        .as_ref()?
        .card
        .as_ref()?
        .accent
        .as_deref()
        .and_then(parse_color)?;
    let rgb = accent.to_rgb();
    let text = if dark_text_on(rgb.r, rgb.g, rgb.b) {
        gpui::black()
    } else {
        gpui::white()
    };
    Some((accent, text))
}

pub enum ProfileCardEvent {
    Close,
    /// "Edit profile" on the own card.
    Edit,
    /// "Explore Community" of the server chip.
    ExploreServer(String),
}

/// The chip menus of the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardMenu {
    Share,
    Server,
    Power,
    Mutual,
    Options,
}

/// Which chip shows its check after copying.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Copied {
    Share,
    Server,
}

enum Mutual {
    Loading,
    Loaded(Vec<String>),
    /// The server does not tell, and nothing is known locally.
    Failed,
}

pub struct ProfileCard {
    state: Entity<AppState>,
    /// What the opener knew about the user; shown until the profile arrives.
    user: UserRef,
    /// The room the card was opened in: moderation and power apply there.
    room_id: Option<String>,
    focus: FocusHandle,
    /// The card's top corner in window coordinates, and whether that is its
    /// right corner.
    corner: Point<Pixels>,
    opens_left: bool,
    /// The direct chat is being opened.
    opening_chat: bool,
    /// The direct chat is being opened to call.
    calling: bool,
    copied: Option<Copied>,
    copies: u64,
    menu: Option<(CardMenu, Point<Pixels>)>,
    dialog: Option<CardDialog>,
    /// What the user may do to the member in `room_id`, once known.
    moderation: Option<MemberModeration>,
    mutual: Mutual,
    /// Whether the user is on the ignore list, once known.
    ignored: Option<bool>,
    blocking: bool,
    /// A power level change is being sent.
    power_busy: bool,
    /// The action of the notice (Unban, Cancel Invite) is running.
    notice_busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<ProfileCardEvent> for ProfileCard {}

impl ProfileCard {
    /// A card for `user`, next to a click at `click` (window coordinates),
    /// about their membership of `room_id`.
    pub fn new(
        user: UserRef,
        room_id: Option<String>,
        click: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        // Somebody looking at a profile wants the current one.
        state.update(cx, |state, cx| {
            state.request_profile(user.id.clone(), true, cx)
        });
        let own = state.read(cx).own_user_id() == Some(user.id.as_str());
        if !own {
            let presence = state.read(cx).core().request_presence(user.id.clone());
            cx.background_spawn(async move {
                // Common: many servers do not share presence.
                if let Err(err) = presence.await {
                    tracing::debug!("no presence: {err:#}");
                }
            })
            .detach();
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let (x, y, opens_left) = card_position(
            f32::from(click.x),
            f32::from(click.y),
            f32::from(window.viewport_size().width),
        );
        let mut this = Self {
            state,
            user,
            room_id,
            focus,
            corner: point(px(x), px(y)),
            opens_left,
            opening_chat: false,
            calling: false,
            copied: None,
            copies: 0,
            menu: None,
            dialog: None,
            moderation: None,
            mutual: if own { Mutual::Failed } else { Mutual::Loading },
            ignored: None,
            blocking: false,
            power_busy: false,
            notice_busy: false,
            error: None,
        };
        this.load_moderation(cx);
        if !own {
            this.load_mutual_rooms(cx);
            this.load_ignored(cx);
        }
        this
    }

    /// The name the card speaks of the user by.
    fn display_name(&self, cx: &App) -> String {
        self.state
            .read(cx)
            .profile(&self.user.id)
            .and_then(|p| p.display_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.user.name.clone())
    }

    fn load_moderation(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let task = self
            .state
            .read(cx)
            .core()
            .member_moderation(room_id, self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(moderation) => this.moderation = Some(moderation),
                    Err(err) => tracing::debug!("no moderation facts: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_mutual_rooms(&mut self, cx: &mut Context<Self>) {
        let task = self
            .state
            .read(cx)
            .core()
            .mutual_rooms(self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.mutual = match result {
                    Ok(rooms) => Mutual::Loaded(rooms),
                    Err(err) => {
                        tracing::debug!("no mutual rooms: {err:#}");
                        Mutual::Failed
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_ignored(&mut self, cx: &mut Context<Self>) {
        let task = self.state.read(cx).core().ignored_users();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(users) => this.ignored = Some(users.contains(&this.user.id)),
                    Err(err) => tracing::debug!("no ignore list: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy(&mut self, text: String, chip: Copied, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(chip);
        self.copies += 1;
        let copies = self.copies;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            this.update(cx, |this, cx| {
                if this.copies == copies {
                    this.copied = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Opens the direct chat with the user and closes the card.
    fn message(&mut self, cx: &mut Context<Self>) {
        if self.opening_chat || self.calling {
            return;
        }
        self.opening_chat = true;
        self.error = None;
        cx.notify();
        let start = self.state.read(cx).core().start_dm(self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let result = start.await;
            this.update(cx, |this, cx| {
                this.opening_chat = false;
                match result {
                    Ok(room_id) => {
                        this.state.update(cx, |state, cx| {
                            state.select_rail(RailSelection::DirectMessages, cx);
                            state.select_room_when_available(room_id, cx);
                        });
                        cx.emit(ProfileCardEvent::Close);
                    }
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Calls the user in the direct chat with them, which is created first
    /// if there is none. A call in a direct chat rings.
    fn call(&mut self, cx: &mut Context<Self>) {
        if self.opening_chat || self.calling {
            return;
        }
        self.calling = true;
        self.error = None;
        cx.notify();
        let start = self.state.read(cx).core().start_dm(self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let room_id = match start.await {
                Ok(room_id) => room_id,
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.calling = false;
                        this.error = Some(format!("{err:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            // A new chat has to be known as a direct one, or the call would
            // notify instead of ring.
            let mut waited = Duration::ZERO;
            while waited < NEW_CHAT_WAIT {
                let known = this
                    .update(cx, |this, cx| {
                        this.state
                            .read(cx)
                            .rooms
                            .iter()
                            .any(|room| room.id == room_id && room.is_direct)
                    })
                    .unwrap_or(true);
                if known {
                    break;
                }
                cx.background_executor().timer(NEW_CHAT_POLL).await;
                waited += NEW_CHAT_POLL;
            }
            this.update(cx, |this, cx| {
                this.calling = false;
                let state = this.state.clone();
                state.update(cx, |state, cx| {
                    state.select_rail(RailSelection::DirectMessages, cx);
                    state.select_room_when_available(room_id.clone(), cx);
                });
                if !state.read(cx).calls.in_call(&room_id) {
                    super::call::start_call(&state, room_id, false, cx);
                }
                cx.emit(ProfileCardEvent::Close);
            })
            .ok();
        })
        .detach();
    }

    /// Puts the user on the ignore list or takes them off.
    fn toggle_block(&mut self, cx: &mut Context<Self>) {
        if self.blocking {
            return;
        }
        let block = self.ignored != Some(true);
        self.blocking = true;
        self.error = None;
        let core = self.state.read(cx).core().clone();
        let task = if block {
            core.ignore_user(self.user.id.clone())
        } else {
            core.unignore_user(self.user.id.clone())
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.blocking = false;
                match result {
                    Ok(()) => this.ignored = Some(block),
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// A click outside the card closes it, unless a menu or dialog of the
    /// card is open: the click may be on it, and they close themselves.
    fn click_outside(&mut self, cx: &mut Context<Self>) {
        if self.dialog.is_none() && self.menu.is_none() {
            cx.emit(ProfileCardEvent::Close);
        }
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close_menu(cx);
        } else if self.dialog.is_some() {
            self.close_dialog(window, cx);
        } else {
            cx.emit(ProfileCardEvent::Close);
        }
    }

    /// Message, or Edit profile on the own card, as pills; Call before
    /// Message. Message takes the profile's accent colour.
    fn actions(&self, own: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let profile = self.state.read(cx).profile(&self.user.id);
        let (fill, text) = accent_of(profile).unwrap_or((theme.primary, theme.primary_foreground));
        let solid = move |id: &'static str, glyph: Icon, label: &'static str, busy: bool| {
            pill(id, glyph, label, busy)
                .bg(fill)
                .text_color(text)
                .hover(move |el| el.opacity(0.9))
        };
        if own {
            return solid("profile-edit", Icon::Pencil, "Edit profile", false)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileCardEvent::Edit)))
                .into_any_element();
        }
        let in_call = self.state.read(cx).calls.active_room().is_some();
        let call_tip = if in_call {
            "Leaves your current call"
        } else {
            "Call privately"
        };
        h_flex()
            .gap_2()
            .child(
                pill("profile-call", Icon::Phone, "Call", self.calling)
                    .bg(theme.secondary)
                    .border_1()
                    .border_color(theme.secondary_line)
                    .text_color(theme.foreground)
                    .hover(|el| el.bg(theme.secondary_hover))
                    .tooltip(move |_, cx| Tooltip::text(call_tip, cx))
                    .on_click(cx.listener(|this, _, _, cx| this.call(cx))),
            )
            .child(
                solid(
                    "profile-message",
                    Icon::Message,
                    "Message",
                    self.opening_chat,
                )
                .on_click(cx.listener(|this, _, _, cx| this.message(cx))),
            )
            .into_any_element()
    }
}

/// A 32 px pill button with an icon, or a spinner while `busy`.
fn pill(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    busy: bool,
) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .flex_none()
        .h(px(32.))
        .px(px(14.))
        .gap(px(6.))
        .rounded_full()
        .cursor_pointer()
        .text_size(px(font_size::BODY))
        .font_weight(FontWeight::MEDIUM)
        .map(|el| {
            if busy {
                el.child(Spinner::new().size(px(14.)))
            } else {
                el.child(icon(glyph, px(14.)).filled(true))
            }
        })
        .child(label)
}

impl Render for ProfileCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let id = self.user.id.clone();
        let own = state.own_user_id() == Some(id.as_str());
        let profile: Option<Arc<UserProfile>> = state.profiles.get(&id).cloned();
        let (presence, status_message) = if own {
            (
                Some(state.own_presence.presence),
                state.own_presence.status_message.clone(),
            )
        } else {
            let known = state.presences.get(&id);
            let status = profile
                .as_ref()
                .and_then(|p| p.diddy.as_ref())
                .and_then(|d| d.status);
            (
                shown_presence(known.map(|p| p.state), status),
                known.and_then(|p| p.status_msg.clone()),
            )
        };
        let parts = CardParts {
            actions: Some(self.actions(own, cx)),
            meta: Some(self.chips(own, cx)),
            footer: self.notices(cx),
        };
        let body = card_body(
            CardData {
                user_id: &id,
                profile: profile.as_deref(),
                fallback_name: &self.user.name,
                fallback_avatar: self.user.avatar_url.as_deref(),
                presence,
                status_message: status_message.as_deref(),
                avatar_preview: None,
                banner_preview: None,
            },
            parts,
            cx,
        );
        let viewport = window.viewport_size();
        let max_height = viewport.height - px(2. * WINDOW_MARGIN);
        let corner = if self.opens_left {
            Anchor::TopRight
        } else {
            Anchor::TopLeft
        };

        let card = deferred(
            anchored()
                .position(self.corner)
                .anchor(corner)
                .snap_to_window_with_margin(px(WINDOW_MARGIN))
                .child(
                    v_flex()
                        .id("profile-card")
                        .track_focus(&self.focus)
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                this.escape(window, cx);
                            }
                        }))
                        .occlude()
                        .w(px(CARD_WIDTH))
                        .max_h(max_height)
                        .overflow_y_scroll()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .text_color(theme.foreground)
                        .shadow_lg()
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.click_outside(cx)))
                        .child(body),
                ),
        )
        .with_priority(1);

        div()
            .absolute()
            .size_0()
            .child(card)
            .children(self.render_menu(cx))
            .children(self.render_dialog(viewport, cx))
    }
}
