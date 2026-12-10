//! The profile card over a dimmed window: banner, avatar, name in the user's
//! colour, user id, presence, badges and bio. Opened from a sender in a message
//! list or the Profile button in the sidebar.

use std::sync::Arc;

use diddy_core::{Badge, UserProfile, UserRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, ElementId, Entity, EventEmitter, FocusHandle, FontWeight, Hsla,
    ImageSource, KeyDownEvent, MouseButton, ObjectFit, SharedString, Window, div, hsla, img,
    linear_color_stop, linear_gradient, px,
};

use crate::components::{Avatar, Button, Spinner, Tooltip, h_flex, v_flex};
use crate::images;
use crate::profile_model::{name_color, parse_color, presence_label, shown_presence};
use crate::rail::RailSelection;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme};

const WIDTH: f32 = 360.;
const BANNER_HEIGHT: f32 = 120.;
const AVATAR_SIZE: f32 = 72.;
/// Ring around the avatar that sets it off from the banner.
const AVATAR_RING: f32 = 4.;

pub enum ProfileCardEvent {
    Close,
    /// "Edit profile" on the own card.
    Edit,
}

pub struct ProfileCard {
    state: Entity<AppState>,
    /// What the opener knew about the user; shown until the profile arrives.
    user: UserRef,
    focus: FocusHandle,
    /// The user id was copied.
    copied: bool,
    /// The direct chat is being opened.
    opening_chat: bool,
    error: Option<SharedString>,
}

impl EventEmitter<ProfileCardEvent> for ProfileCard {}

impl ProfileCard {
    pub fn new(user: UserRef, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        // Somebody looking at a profile wants the current one.
        state.update(cx, |state, cx| {
            state.request_profile(user.id.clone(), true, cx)
        });
        if state.read(cx).own_user_id() != Some(user.id.as_str()) {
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
        Self {
            state,
            user,
            focus,
            copied: false,
            opening_chat: false,
            error: None,
        }
    }

    fn copy_user_id(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.user.id.clone()));
        self.copied = true;
        cx.notify();
    }

    /// Opens the direct chat with the user and closes the card.
    fn message(&mut self, cx: &mut Context<Self>) {
        if self.opening_chat {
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
}

impl Render for ProfileCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let id = self.user.id.clone();
        let own = state.own_user_id() == Some(id.as_str());
        let profile: Option<Arc<UserProfile>> = state.profiles.get(&id).cloned();
        let diddy = profile.as_ref().and_then(|p| p.diddy.as_ref());
        let (presence, status_message) = if own {
            (
                Some(state.own_presence.presence),
                state.own_presence.status_message.clone(),
            )
        } else {
            let known = state.presences.get(&id);
            (
                shown_presence(known.map(|p| p.state), diddy.and_then(|d| d.status)),
                known.and_then(|p| p.status_msg.clone()),
            )
        };

        let name = profile
            .as_ref()
            .and_then(|p| p.display_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.user.name.clone());
        let color = name_color(&id, profile.as_deref(), &theme);
        let avatar_url = profile
            .as_ref()
            .and_then(|p| p.avatar_url.clone())
            .or_else(|| self.user.avatar_url.clone());
        let mut avatar = Avatar::new(name.clone())
            .image(avatar_url)
            .size(px(AVATAR_SIZE));
        if let Some(presence) = presence {
            avatar = avatar.presence(presence);
        }
        let presence_line = [
            presence.map(|p| presence_label(p).to_owned()),
            status_message.filter(|m| !m.trim().is_empty()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let bio = diddy.and_then(|d| d.bio.clone());
        let badges: Vec<AnyElement> = profile
            .iter()
            .flat_map(|p| &p.badges)
            .enumerate()
            .map(|(ix, badge)| badge_chip(ix, badge, &theme, cx))
            .collect();
        let banner = banner(profile.as_deref(), color, cx);

        let main_action = if own {
            Button::new("profile-edit", "Edit profile")
                .primary()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileCardEvent::Edit)))
        } else {
            Button::new("profile-message", "Message")
                .primary()
                .loading(self.opening_chat)
                .on_click(cx.listener(|this, _, _, cx| this.message(cx)))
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
                    .child(
                        div()
                            .p(px(AVATAR_RING))
                            .rounded_full()
                            .bg(theme.popover)
                            .child(avatar),
                    )
                    .when(profile.is_none(), |el| {
                        el.child(Spinner::new().size(px(16.)))
                    }),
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
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(id.clone()),
                    ),
            )
            .when(!presence_line.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(presence_line),
                )
            })
            .when(!badges.is_empty(), |el| {
                el.child(h_flex().flex_wrap().gap_1p5().children(badges))
            })
            .children(bio.map(|bio| div().text_sm().child(bio)))
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_sm().text_color(theme.danger).child(error)),
            )
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .child(main_action)
                    .child(
                        Button::new(
                            "profile-copy-id",
                            if self.copied {
                                "Copied"
                            } else {
                                "Copy user ID"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.copy_user_id(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("profile-close", "Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileCardEvent::Close))),
                    ),
            );

        div()
            .id("profile-card-backdrop")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(ProfileCardEvent::Close);
                }
            }))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., if theme.dark { 0.6 } else { 0.4 }))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(ProfileCardEvent::Close)),
            )
            .child(
                v_flex()
                    .id("profile-card")
                    .w(px(WIDTH))
                    .max_h_full()
                    .overflow_y_scroll()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.foreground)
                    .shadow_lg()
                    // Clicks on the card must not close it.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(banner)
                    .child(details),
            )
    }
}

/// The banner picture, else the card colours of the profile, else the name
/// colour.
fn banner(profile: Option<&UserProfile>, name: Hsla, cx: &mut Context<ProfileCard>) -> AnyElement {
    let diddy = profile.and_then(|p| p.diddy.as_ref());
    let picture = diddy
        .and_then(|d| d.banner_mxc())
        .and_then(|uri| images::banner(uri, cx));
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
fn badge_chip(
    ix: usize,
    badge: &Badge,
    theme: &Theme,
    cx: &mut Context<ProfileCard>,
) -> AnyElement {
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
