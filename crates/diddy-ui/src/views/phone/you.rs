//! The "You" tab: one's picture and status, what one saved, and the settings.

use diddy_core::Presence;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, Focusable as _, FontWeight, ScrollHandle, Window, anchored,
    deferred, div, point, px,
};

use super::{insets, on_root, tab_bar_room};
use crate::avatar_motion_model::AvatarPlace;
use crate::components::bounce::bounce;
use crate::components::press::rounded_press_mark;
use crate::components::{
    Avatar, Button, ContextMenu, IconButton, InputEvent, Modal, STATUS_OPTIONS, TextInput, h_flex,
    icon, status_icon, v_flex,
};
use crate::icons::Icon;
use crate::native::{FieldKind, Haptic, haptic};
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, Theme};
use crate::views::settings::cells::{Cell, Cells, End, MARGIN, pt};
use crate::views::sidebar::own_display_name;

const PICTURE: f32 = 100.;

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

    /// Back to the start, at once: the tab is hardly longer than the screen.
    pub(crate) fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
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
        menu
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

impl YouView {
    /// The status: what it is, and what one wrote about it, with the way to take that back.
    fn status_cells(&self, theme: &Theme, cx: &mut Context<Self>) -> Cells {
        let own = self.state.read(cx).own_presence.clone();
        let presence = own.presence;
        let message = own
            .status_message
            .filter(|message| !message.trim().is_empty());
        let clear = message.is_some().then(|| {
            IconButton::new("you-clear", Icon::Cross, diddy_i18n::t!("Clear"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    haptic(Haptic::Selection, cx);
                    this.set_status(presence, Some(String::new()), cx);
                }))
                .into_any_element()
        });
        let sign = |sign: AnyElement| h_flex().size(px(29.)).justify_center().child(sign);
        let bubble = icon(Icon::Message, px(22.)).color(theme.muted_foreground);
        Cells::new()
            .cell(
                Cell::new(
                    "you-status",
                    diddy_i18n::text(crate::components::status_option(presence).label),
                )
                .picture(sign(status_icon(presence, px(16.)).into_any_element()), 29.)
                .end(End::Chevron)
                .on_press(cx.listener(|this, _, _, cx| {
                    haptic(Haptic::Lift, cx);
                    this.status_menu = true;
                    cx.notify();
                })),
            )
            .cell({
                let cell = match message {
                    Some(message) => Cell::new("you-message", message),
                    None => Cell::new("you-message", diddy_i18n::t!("Set a status message"))
                        .color(theme.muted_foreground),
                };
                cell.picture(sign(bubble.into_any_element()), 29.)
                    .end(clear.map_or(End::Nothing, End::Own))
                    .on_press(cx.listener(|this, _, window, cx| this.write_message(window, cx)))
            })
    }

    fn links(&self, cx: &mut Context<Self>) -> Cells {
        let row = |id: &'static str, title: &'static str, glyph: Icon, color: u32| {
            Cell::new(id, title)
                .sign(Some((glyph, color)))
                .end(End::Chevron)
        };
        Cells::new()
            .cell(
                row(
                    "you-saved",
                    diddy_i18n::t!("Saved Messages"),
                    Icon::Bookmark,
                    0xff9500,
                )
                .on_press(cx.listener(|this, _, _, cx| {
                    this.state
                        .update(cx, |state, cx| state.open_page(Page::Saved, cx))
                })),
            )
            .cell(
                row(
                    "you-accounts",
                    diddy_i18n::t!("Accounts"),
                    Icon::User,
                    0x007aff,
                )
                .badge(self.state.read(cx).other_accounts_unread().count() as usize)
                .on_press(|_, window, cx| {
                    on_root(window, cx, |root, window, cx| {
                        root.open_accounts(window, cx)
                    })
                }),
            )
            .cell(
                row(
                    "you-settings",
                    diddy_i18n::t!("Settings"),
                    Icon::Setting,
                    0x8e8e93,
                )
                .on_press(|_, window, cx| {
                    on_root(window, cx, |root, window, cx| {
                        root.show_settings(window, cx)
                    })
                }),
            )
    }
}

impl Render for YouView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let user_id = state.own_user_id().unwrap_or_default().to_owned();
        let name = own_display_name(state, &user_id);
        let picture = Avatar::new(name.clone())
            .seed(user_id.clone())
            .place(AvatarPlace::Account)
            .image(state.own_avatar_url.clone())
            .size(px(PICTURE));
        let line = |text: String, size: f32| {
            div()
                .max_w_full()
                .truncate()
                .text_size(pt(size))
                .line_height(pt(size + 6.))
                .child(text)
        };
        let me = v_flex()
            .id("own-profile")
            .items_center()
            .pt(px(36.))
            .child(div().relative().child(picture).child(rounded_press_mark(
                px(PICTURE / 2.),
                theme.background.opacity(0.4),
            )))
            .child(line(name, 28.).pt(px(12.)).font_weight(FontWeight::BOLD))
            .child(line(user_id, 15.).text_color(theme.muted_foreground))
            .on_click(|_, window, cx| {
                on_root(window, cx, |root, window, cx| {
                    root.open_profile_settings(window, cx)
                })
            });
        let status = self.status_cells(&theme, cx).draw(window, cx);
        let links = self.links(cx).draw(window, cx);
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
                            .px(px(MARGIN))
                            .pb(tab_bar_room(cx))
                            .gap(px(26.))
                            .child(me)
                            .children(status)
                            .children(links),
                    ),
            ))
            .children(self.status_menu.then(|| self.render_status_menu(cx)))
            .children(self.render_message_dialog(cx).map(|dialog| {
                // Over the bar with the tabs too, which is beside this view.
                let window = window.viewport_size();
                let room = div().w(window.width).h(window.height).relative();
                deferred(
                    anchored()
                        .position(point(px(0.), px(0.)))
                        .child(room.child(dialog)),
                )
            }))
    }
}
