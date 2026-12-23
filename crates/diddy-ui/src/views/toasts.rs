use gpui::prelude::*;
use gpui::{BoxShadow, Context, Entity, FontWeight, MouseButton, Window, div, hsla, point, px};

use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, fs};
use crate::toast_model::{self, TOAST_BODY_LINES, TOAST_HEIGHT, TOAST_WIDTH};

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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let height = toast_model::stack_height(toasts.len(), hovered);
        let mut cards = Vec::new();
        // The one at the back first, so the front one is painted last.
        for (index, toast) in toasts.iter().enumerate().rev() {
            let place = toast_model::placement(index, hovered);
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
            cards.push(
                h_flex()
                    .id(gpui::ElementId::Name(format!("toast-{}", toast.key).into()))
                    .absolute()
                    .top(px(place.y))
                    .left(px((TOAST_WIDTH - width) / 2.))
                    .w(px(width))
                    .h(px(TOAST_HEIGHT))
                    .px(px(12.))
                    .gap(px(12.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(theme.card_line)
                    .bg(theme.background)
                    .text_color(theme.foreground)
                    .opacity(place.opacity)
                    .cursor_pointer()
                    .shadow(vec![BoxShadow {
                        color: theme.shadow,
                        offset: point(px(0.), px(4.)),
                        blur_radius: px(12.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(
                        // A mention gets the accent ring.
                        div()
                            .flex_none()
                            .p(px(2.))
                            .rounded(px(12.))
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
                            .child(
                                div()
                                    .truncate()
                                    .text_size(fs(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(toast.title.clone()),
                            )
                            .child(
                                div()
                                    .line_clamp(TOAST_BODY_LINES)
                                    .text_size(fs(13.))
                                    .line_height(fs(17.))
                                    .text_color(theme.muted_foreground)
                                    .child(toast.body.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(gpui::ElementId::Name(
                                format!("toast-close-{}", toast.key).into(),
                            ))
                            .size(px(24.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .hover(|el| el.bg(theme.ghost_hover))
                            .child(icon(Icon::Cross, px(14.)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.state
                                    .update(cx, |state, cx| state.dismiss_toast(&close_key, cx));
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state
                            .update(cx, |state, cx| state.open_toast(&open_key, cx));
                    }))
                    .into_any_element(),
            );
        }
        div()
            .id("toast-host")
            .absolute()
            .top(px(12.))
            .right(px(12.))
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
