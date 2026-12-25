//! The "You" tab: one's picture and status, what one saved, and the settings.

use diddy_core::Presence;
use gpui::prelude::*;
use gpui::{Context, Entity, Focusable as _, FontWeight, ScrollHandle, Window, div, px};

use super::tabs::link_row;
use super::{insets, on_root, tab_bar_room};
use crate::avatar_motion_model::AvatarPlace;
use crate::components::bounce::bounce;
use crate::components::press::rounded_press_mark;
use crate::components::{
    Avatar, Button, ContextMenu, InputEvent, Modal, STATUS_OPTIONS, TextInput, panel_status, v_flex,
};
use crate::icons::Icon;
use crate::native::{FieldKind, Haptic, haptic};
use crate::phone_theme::faint;
use crate::state::{AppState, Page};
use crate::theme::ActiveTheme as _;
use crate::views::sidebar::own_display_name;

const PICTURE: f32 = 84.;

pub struct YouView {
    state: Entity<AppState>,
    status_menu: bool,
    /// The dialog for the status message, with its field.
    message: Option<Entity<TextInput>>,
    scroll: ScrollHandle,
}

impl YouView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            status_menu: false,
            message: None,
            scroll: ScrollHandle::new(),
        }
    }

    fn set_status(&mut self, presence: Presence, message: Option<String>, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().set_presence(presence, message);
        crate::spawn_request(cx, async move {
            if let Err(err) = request.await {
                tracing::warn!("setting the presence failed: {err:#}");
            }
        })
        .detach();
    }

    fn write_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.state.read(cx).own_presence.status_message.clone();
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Set a status message"))
                .kind(FieldKind::Prose)
                .default_value(now.unwrap_or_default())
        });
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_message(cx);
            }
        })
        .detach();
        input.focus_handle(cx).focus(window, cx);
        self.message = Some(input);
        cx.notify();
    }

    fn save_message(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.message.take() else {
            return;
        };
        let text = input.read(cx).value().trim().to_owned();
        let presence = self.state.read(cx).own_presence.presence;
        self.set_status(presence, Some(text), cx);
        cx.notify();
    }

    fn render_status_menu(&self, cx: &mut Context<Self>) -> ContextMenu {
        let own = self.state.read(cx).own_presence.clone();
        let this = cx.weak_entity();
        let mut menu = ContextMenu::new(Default::default(), move |_, cx| {
            this.update(cx, |this, cx| {
                this.status_menu = false;
                cx.notify();
            })
            .ok();
        });
        for option in &STATUS_OPTIONS {
            let presence = option.presence;
            let message = own.status_message.clone();
            menu = menu
                .item_with_status(
                    diddy_i18n::text(option.label),
                    presence,
                    cx.listener(move |this, _, _, cx| {
                        haptic(Haptic::Selection, cx);
                        this.set_status(presence, message.clone(), cx);
                    }),
                )
                .checked(presence == own.presence);
        }
        menu.separator()
            .item_with_icon(
                diddy_i18n::t!("Set a status message"),
                Icon::Message,
                cx.listener(|this, _, window, cx| this.write_message(window, cx)),
            )
            .item_with_icon(
                diddy_i18n::t!("Edit Profile"),
                Icon::Pencil,
                |_, window, cx| {
                    on_root(window, cx, |root, window, cx| {
                        root.open_profile_settings(window, cx)
                    })
                },
            )
    }

    fn render_message_dialog(&self, cx: &mut Context<Self>) -> Option<Modal> {
        let input = self.message.clone()?;
        Some(
            Modal::new("status-message", diddy_i18n::t!("Status message"))
                .on_close(cx.listener(|this, _, _, cx| {
                    this.message = None;
                    cx.notify();
                }))
                .child(input)
                .footer(
                    Button::new("status-message-save", diddy_i18n::t!("Save"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.save_message(cx))),
                ),
        )
    }
}

impl Render for YouView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let user_id = state.own_user_id().unwrap_or_default().to_owned();
        let name = own_display_name(state, &user_id);
        let own = &state.own_presence;
        let status = panel_status(own.presence, own.status_message.as_deref());
        let picture = div()
            .id("own-picture")
            .relative()
            .child(
                Avatar::new(name.clone())
                    .seed(user_id.clone())
                    .place(AvatarPlace::Account)
                    .image(state.own_avatar_url.clone())
                    .size(px(PICTURE))
                    .presence(own.presence)
                    .presence_ring(theme.window),
            )
            .child(rounded_press_mark(
                px(PICTURE / 2.),
                theme.background.opacity(0.4),
            ))
            .on_click(cx.listener(|this, _, _, cx| {
                haptic(Haptic::Lift, cx);
                this.status_menu = true;
                cx.notify();
            }));
        let line = |text: String, size: f32| {
            div()
                .max_w_full()
                .truncate()
                .text_size(px(size))
                .line_height(px(size + 5.))
                .child(text)
        };
        let me = v_flex()
            .items_center()
            .gap(px(6.))
            .pt(px(28.))
            .child(picture)
            .child(line(name, 22.).pt(px(4.)).font_weight(FontWeight::BOLD))
            .child(line(user_id, 15.).text_color(theme.muted_foreground))
            .child(line(status, 13.).text_color(faint(&theme)))
            .child(
                div()
                    .text_center()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(faint(&theme))
                    .child(diddy_i18n::t!(
                        "Tap your picture to change your status or edit your profile."
                    )),
            );
        let line = || div().h(px(1.)).ml(px(54.)).bg(theme.border);
        let links = v_flex()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(theme.cell.unwrap_or(theme.surface_variant))
            .child(
                link_row(
                    "you-saved",
                    Icon::Bookmark,
                    diddy_i18n::t!("Saved Messages"),
                    &theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.state
                        .update(cx, |state, cx| state.open_page(Page::Saved, cx))
                })),
            )
            .child(line())
            .child(
                link_row(
                    "you-settings",
                    Icon::Setting,
                    diddy_i18n::t!("Settings"),
                    &theme,
                )
                .on_click(|_, window, cx| {
                    on_root(window, cx, |root, window, cx| {
                        root.show_settings(window, cx)
                    })
                }),
            );
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .child(bounce(
                "you-ends",
                self.scroll.clone(),
                div()
                    .id("you")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pt(insets().top)
                    .child(
                        v_flex()
                            .px(px(16.))
                            .pb(tab_bar_room(cx))
                            .gap(px(18.))
                            .child(me)
                            .child(links),
                    ),
            ))
            .children(self.status_menu.then(|| self.render_status_menu(cx)))
            .children(self.render_message_dialog(cx))
    }
}
