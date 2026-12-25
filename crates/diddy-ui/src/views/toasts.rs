use gpui::prelude::*;
use gpui::{Context, ElementId, Entity, FontWeight, Window, div, hsla, px};

use super::phone;
use crate::components::motion::{self, From};
use crate::components::{Avatar, IconButton, IconButtonSize, focus, h_flex, v_flex};
use crate::icons::Icon;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::toast_model::{self, TOAST_BODY_LINES, TOAST_WIDTH};

pub struct ToastHost {
    state: Entity<AppState>,
}

impl ToastHost {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        // The rooms' pictures come with the room list.
        cx.observe_in(&state, window, |_, _, _, cx| cx.notify())
            .detach();
        redraw_on(&state, cx, |_, change, _| {
            matches!(change, StateChange::Toasts)
        });
        Self { state }
    }
}

impl Render for ToastHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        if state.toasts.is_empty() {
            // Takes no room of the window's layout.
            return div().absolute().into_any_element();
        }
        // Over the call view's player, which is a native view where it is embedded.
        crate::plugin_page::cover();
        let hovered = state.toasts_hovered();
        let toasts = state.toasts.clone();
        let card_height = toast_model::toast_height(f32::from(window.rem_size()));
        let height = toast_model::stack_height(toasts.len(), hovered, card_height);
        let mut cards = Vec::new();
        // The one at the back first, so the front one is painted last.
        for (index, toast) in toasts.iter().enumerate().rev() {
            let place = toast_model::placement(index, hovered, card_height);
            let width = TOAST_WIDTH * place.scale;
            let room = toast.room_id.as_ref().and_then(|id| {
                self.state
                    .read(cx)
                    .rooms
                    .iter()
                    .find(|room| &room.id == id)
                    .cloned()
            });
            let avatar_url = room.and_then(|room| {
                let partner = room.dm_user_id.as_deref();
                let profile = partner.and_then(|user_id| self.state.read(cx).profile(user_id));
                let partner = room.partner_avatar(profile).map(str::to_owned);
                room.avatar_url.or(partner)
            });
            let open_key = toast.key.clone();
            let close_key = toast.key.clone();
            let mut avatar = Avatar::new(toast.title.clone())
                .seed(toast.room_id.clone().unwrap_or_else(|| toast.key.clone()))
                .image(avatar_url)
                .size(px(36.));
            if toast.room_id.is_some() {
                avatar = avatar.tinted().radius(px(10.));
            }
            let card = h_flex()
                .id(ElementId::Name(format!("toast-{}", toast.key).into()))
                .group("toast")
                .size_full()
                .px(px(12.))
                .gap(px(12.))
                .rounded(radius::PANEL)
                .border_1()
                .border_color(theme.rim)
                .bg(theme.popover)
                .text_color(theme.foreground)
                .cursor_pointer()
                .shadow(theme.shadow_2())
                .child(
                    // A mention gets the accent ring.
                    div()
                        .flex_none()
                        .p(px(2.))
                        .rounded(radius::ROW)
                        .border_2()
                        .border_color(if toast.highlight {
                            theme.primary
                        } else {
                            hsla(0., 0., 0., 0.)
                        })
                        .child(avatar),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .truncate()
                                .text_size(fs(font_size::BODY))
                                .line_height(fs(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(toast.title.clone()),
                        )
                        .child(
                            div()
                                .w_full()
                                .line_clamp(TOAST_BODY_LINES)
                                .text_ellipsis()
                                .text_size(fs(font_size::BODY))
                                .line_height(fs(17.))
                                .text_color(theme.muted_foreground)
                                .child(toast.body.clone()),
                        ),
                )
                .child(
                    // Shown while the pointer is on the card.
                    div()
                        .flex_none()
                        .self_start()
                        .mt(px(8.))
                        .opacity(0.)
                        .group_hover("toast", |el| el.opacity(1.))
                        .child(
                            IconButton::new(
                                ElementId::Name(format!("toast-close-{}", toast.key).into()),
                                Icon::Cross,
                                diddy_i18n::t!("Dismiss"),
                            )
                            .size(IconButtonSize::Small)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.state.update(cx, |state, cx| {
                                        state.dismiss_toast(&close_key, cx)
                                    });
                                },
                            )),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state
                        .update(cx, |state, cx| state.open_toast(&open_key, cx));
                }));
            cards.push(
                div()
                    .absolute()
                    .top(px(place.y))
                    .left(px((TOAST_WIDTH - width) / 2.))
                    .w(px(width))
                    .h(px(card_height))
                    .opacity(place.opacity)
                    // A new or renewed toast comes in from above.
                    .child(motion::appear(
                        focus::control(card, &theme),
                        ElementId::Name(format!("toast-in-{}-{}", toast.key, toast.stamp).into()),
                        motion::CALM,
                        From::Above,
                    ))
                    .into_any_element(),
            );
        }
        div()
            .id("toast-host")
            .absolute()
            .top(phone::insets().top + px(12.))
            // In the middle where there is not much more than the card.
            .right(if crate::state::on_phone(cx) {
                (window.viewport_size().width - px(TOAST_WIDTH)) / 2.
            } else {
                px(12.)
            })
            .w(px(TOAST_WIDTH))
            .h(px(height))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.state
                    .update(cx, |state, cx| state.set_toasts_hovered(*hovered, cx));
            }))
            .children(cards)
            .into_any_element()
    }
}
