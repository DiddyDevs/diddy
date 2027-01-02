//! The account menu and "Your connections" manager share the same saved
//! profiles. Explicit management actions skip the menu. Switching accounts
//! keeps a single window and deleting an account requires confirmation.

use diddy_core::ConnectionProfile;
use diddy_i18n::t;
use gpui::prelude::*;
use gpui::{
    Entity, EventEmitter, Focusable as _, FontWeight, Pixels, Point, SharedString, Window, actions,
    div, px,
};

use super::auth;
use super::intro::OpenIntro;
use super::settings::OpenSettings;
use crate::components::{
    Button, ContextMenu, InputEvent, Modal, TextInput, focus, h_flex, icon, unread_badge, v_flex,
};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, radius};

actions!(diddy, [OpenConnections, OpenConnectionsMenu]);

/// Address of a homeserver running on this machine, for testing.
const LOCAL_TEST_SERVER: &str = "http://127.0.0.1:8008";

pub enum ConnectionsEvent {
    Close,
}

pub struct ConnectionsView {
    /// The pill's click position until the user chooses to manage accounts.
    menu: Option<Point<Pixels>>,
    /// `None` while loading.
    profiles: Option<Vec<ConnectionProfile>>,
    server: Entity<TextInput>,
    /// An account is being opened, added or deleted.
    busy: bool,
    /// The account whose Delete was clicked once.
    confirm_remove: Option<String>,
    error: Option<SharedString>,
}

impl EventEmitter<ConnectionsEvent> for ConnectionsView {}

impl ConnectionsView {
    pub fn new(menu: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let server = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Address)
                .placeholder(diddy_i18n::t!(
                    "matrix.example.org or http://127.0.0.1:8008"
                ))
        });
        cx.subscribe_in(
            &server,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.add(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        // The badges of the other accounts. On the sign-in screen nothing else follows them.
        redraw_on(&AppState::global(cx), cx, |_, change, _| {
            *change == StateChange::AccountUnread
        });
        // Whoever comes here without the menu wants to add an account.
        if !menu {
            focus::offer(&server.focus_handle(cx), window, cx);
        }
        let mut view = Self {
            menu: menu.then(|| window.mouse_position()),
            profiles: None,
            server,
            busy: false,
            confirm_remove: None,
            error: None,
        };
        view.reload(cx);
        view
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let list = AppState::global(cx).read(cx).core().connection_profiles();
        cx.spawn(async move |this, cx| {
            let result = list.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(profiles) => this.profiles = Some(profiles),
                    Err(_) => {
                        this.profiles.get_or_insert_default();
                        this.error = Some(
                            diddy_i18n::t!("The connection list could not be loaded. Your account is unchanged.")
                                .into(),
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens account `id` in place of the current one.
    fn open(&mut self, id: String, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.start(cx);
        let switch = AppState::global(cx).update(cx, |state, cx| state.open_account(id, cx));
        cx.spawn(async move |this, cx| {
            let result = switch.await;
            this.update(cx, |this, cx| this.finish_switch(result, cx))
                .ok();
        })
        .detach();
    }

    /// "Open a separate login": saves an account for the typed server and
    /// shows its sign-in.
    fn add(&mut self, cx: &mut Context<Self>) {
        let server = self.server.read(cx).value().trim().to_owned();
        if self.busy || server.is_empty() {
            return;
        }
        self.start(cx);
        let state = AppState::global(cx);
        let add = state.read(cx).core().add_account(server);
        cx.spawn(async move |this, cx| {
            let result = match add.await {
                Ok(profile) => {
                    state
                        .update(cx, |state, cx| state.open_account(profile.id, cx))
                        .await
                }
                Err(err) => Err(err),
            };
            this.update(cx, |this, cx| this.finish_switch(result, cx))
                .ok();
        })
        .detach();
    }

    /// The first click arms Delete, the second deletes the account with its
    /// stored login and keys.
    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.confirm_remove.as_ref() != Some(&id) {
            self.confirm_remove = Some(id);
            cx.notify();
            return;
        }
        self.start(cx);
        let remove = AppState::global(cx).update(cx, |state, cx| state.remove_account(id, cx));
        cx.spawn(async move |this, cx| {
            let result = remove.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.confirm_remove = None;
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}").into());
                }
                // The entry may be gone even if deleting its data failed.
                this.reload(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        self.confirm_remove = None;
        cx.notify();
    }

    fn finish_switch(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        self.busy = false;
        match result {
            Ok(()) => cx.emit(ConnectionsEvent::Close),
            Err(err) => {
                self.error = Some(format!("{err:#}").into());
                self.reload(cx);
            }
        }
        cx.notify();
    }

    fn menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) -> ContextMenu {
        let theme = cx.theme().clone();
        let accounts = v_flex()
            .id("connection-profiles")
            .map(|el| {
                if theme.cell.is_some() {
                    el.w_full()
                } else {
                    el.w(px(380.))
                }
            })
            .max_h(px(240.))
            .overflow_y_scroll()
            .child(
                div()
                    .p_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!("Connections")),
            )
            .when(self.profiles.is_none(), |el| {
                el.child(div().p_2().child(diddy_i18n::t!("Loading accounts …")))
            })
            .children(self.profiles.iter().flatten().map(|profile| {
                let id = profile.id.clone();
                h_flex()
                    .id(SharedString::from(format!("switch-account-{id}")))
                    .flex_none()
                    .gap_2()
                    .p_2()
                    .rounded(radius::SMALL)
                    .when(!profile.current && !self.busy, |el| {
                        focus::control(el, &theme)
                            .cursor_pointer()
                            .hover(|el| el.bg(theme.list_hover))
                            .on_click(cx.listener(move |this, _, _, cx| this.open(id.clone(), cx)))
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(profile.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(menu_hint(profile)),
                            ),
                    )
                    .child(if profile.current {
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(theme.primary)
                            .into_any_element()
                    } else {
                        icon(Icon::ArrowRight, px(16.)).into_any_element()
                    })
            }))
            .children(
                self.error
                    .clone()
                    .map(|error| div().p_2().text_color(theme.danger).child(error)),
            );
        let view = cx.weak_entity();
        ContextMenu::new(position, move |_, cx| {
            view.update(cx, |this, cx| {
                if !this.busy {
                    cx.emit(ConnectionsEvent::Close);
                }
            })
            .ok();
        })
        .align_end()
        .max_width(px(400.))
        .header(accounts)
        .item_with_icon(
            diddy_i18n::t!("Add an account or server …"),
            Icon::Plus,
            cx.listener(|this, _, window, cx| {
                this.menu = None;
                this.server.focus_handle(cx).focus(window, cx);
                cx.notify();
            }),
        )
        .keep_open()
        .disabled(self.busy)
        .item_with_icon(
            diddy_i18n::t!("Settings"),
            Icon::Setting,
            |_, window, cx| {
                window.dispatch_action(Box::new(OpenSettings), cx);
            },
        )
        .disabled(self.busy)
        .item_with_icon(
            t!(
                "Introduction: {{title}}",
                title = diddy_i18n::text(super::intro::TITLE)
            ),
            Icon::Info,
            |_, window, cx| {
                window.dispatch_action(Box::new(OpenIntro), cx);
            },
        )
        .disabled(self.busy)
    }

    fn render_row(&self, profile: &ConnectionProfile, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hint = row_hint(profile);
        // Accounts in the background count their unread here (#67).
        let unread = AppState::global(cx)
            .read(cx)
            .account_unread(&profile.id)
            .filter(|unread| !profile.current && !unread.is_empty());
        let open_id = profile.id.clone();
        let open = Button::new(
            SharedString::from(format!("connection-open-{}", profile.id)),
            if profile.current {
                diddy_i18n::t!("This account")
            } else {
                diddy_i18n::t!("Open")
            },
        )
        .secondary()
        .disabled(self.busy || profile.current)
        .on_click(cx.listener(move |this, _, _, cx| this.open(open_id.clone(), cx)));
        let deletable = !profile.original && !profile.current;
        let armed = self.confirm_remove.as_deref() == Some(profile.id.as_str());
        let delete_id = profile.id.clone();
        let delete = deletable.then(|| {
            Button::new(
                SharedString::from(format!("connection-delete-{}", profile.id)),
                if armed {
                    diddy_i18n::t!("Really delete?")
                } else {
                    diddy_i18n::t!("Delete")
                },
            )
            .map(|button| {
                if armed {
                    button.danger()
                } else {
                    button.ghost()
                }
            })
            .disabled(self.busy)
            .on_click(cx.listener(move |this, _, _, cx| this.delete(delete_id.clone(), cx)))
        });
        // A phone has its rows filled, and marks the account one is on with a check.
        let phone = theme.cell.is_some();
        let checked = phone && profile.current;
        h_flex()
            .gap_3()
            .p_3()
            .rounded(radius::ROW)
            .map(|el| {
                if phone {
                    el.rounded(px(14.)).bg(theme.foreground.opacity(0.06))
                } else {
                    el.border_1().border_color(if profile.current {
                        theme.primary
                    } else {
                        theme.border
                    })
                }
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(profile.name.clone()),
                            )
                            .children(unread.map(|unread| {
                                unread_badge(
                                    Some(crate::rail::badge_label(unread.notifications).into()),
                                    unread.highlights > 0,
                                    &theme,
                                )
                            })),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    ),
            )
            .map(|el| {
                if checked {
                    el.child(icon(Icon::Check, px(20.)).color(theme.primary))
                } else {
                    el.child(open)
                }
            })
            .children(delete)
    }
}

fn menu_hint(profile: &ConnectionProfile) -> String {
    if profile.current {
        diddy_i18n::t!("This window").to_owned()
    } else {
        row_hint(profile)
    }
}

/// The "Local test server" shortcut is for development: debug builds and
/// the developer tools only.
pub fn shows_local_test_server(debug_build: bool, developer_tools: bool) -> bool {
    debug_build || developer_tools
}

pub fn row_hint(profile: &ConnectionProfile) -> String {
    if profile.current {
        return diddy_i18n::t!("This account").to_owned();
    }
    match (profile.original, profile.signed_in) {
        (true, true) => diddy_i18n::t!("Your existing login").to_owned(),
        (false, true) => diddy_i18n::t!("Separate login").to_owned(),
        (true, false) => diddy_i18n::t!("Your existing login · not signed in").to_owned(),
        (false, false) => diddy_i18n::t!("Separate login · not signed in").to_owned(),
    }
}

impl Render for ConnectionsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(position) = self.menu {
            return self.menu(position, cx).into_any_element();
        }
        let theme = cx.theme().clone();
        let rows: Vec<_> = self
            .profiles
            .iter()
            .flatten()
            .map(|profile| self.render_row(profile, cx).into_any_element())
            .collect();
        let can_add = !self.busy && !self.server.read(cx).value().trim().is_empty();
        let local_test_server = shows_local_test_server(
            cfg!(debug_assertions),
            crate::settings::get(cx).developer_tools,
        );
        let form = v_flex()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!("Connect to another server")),
            )
            .child(self.server.clone())
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new(
                            "connection-add",
                            if self.busy {
                                diddy_i18n::t!("Opening …")
                            } else {
                                diddy_i18n::t!("Open a separate login")
                            },
                        )
                        .primary()
                        .disabled(!can_add)
                        .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
                    )
                    .when(local_test_server, |row| {
                        row.child(
                            Button::new("connection-local", diddy_i18n::t!("Local test server"))
                                .secondary()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.server.update(cx, |input, cx| {
                                        input.set_value(LOCAL_TEST_SERVER, window, cx)
                                    });
                                })),
                        )
                    }),
            );
        Modal::new("connections", diddy_i18n::t!("Your connections"))
            .width(px(520.))
            .on_close(cx.listener(|this, _, _, cx| {
                if !this.busy {
                    cx.emit(ConnectionsEvent::Close);
                }
            }))
            .child(div().text_color(theme.muted_foreground).child(
                diddy_i18n::t!(
                    "Each account keeps its own login, messages and keys, and switching signs nothing out. Deleting one removes its login and keys from this device."
                ),
            ))
            .child(
                v_flex()
                    .id("connection-rows")
                    .gap_2()
                    .max_h((window.viewport_size().height - px(390.)).max(px(96.)))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(form)
            .children(
                self.error
                    .clone()
                    .map(|error| auth::problem_line(cx, error)),
            )
            .dismiss_button(
                Button::new("connections-close", diddy_i18n::t!("Close"))
                    .ghost()
                    .disabled(self.busy)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ConnectionsEvent::Close))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str, original: bool, current: bool, signed_in: bool) -> ConnectionProfile {
        ConnectionProfile {
            id: id.into(),
            name: String::new(),
            server: String::new(),
            user_id: None,
            signed_in,
            original,
            current,
        }
    }

    #[test]
    fn menu_only_marks_the_current_window() {
        assert_eq!(
            menu_hint(&profile("main", true, true, false)),
            "This window"
        );
        assert_eq!(
            menu_hint(&profile("other", false, true, true)),
            "This window"
        );
        assert_eq!(
            menu_hint(&profile("main", true, false, true)),
            "Your existing login"
        );
    }

    #[test]
    fn hints() {
        assert_eq!(
            row_hint(&profile("main", true, true, false)),
            "This account"
        );
        assert_eq!(
            row_hint(&profile("main", true, false, true)),
            "Your existing login"
        );
        assert_eq!(
            row_hint(&profile("0123456789abcdef", false, false, false)),
            "Separate login · not signed in"
        );
    }

    #[test]
    fn the_local_test_server_is_for_development() {
        assert!(shows_local_test_server(true, false));
        assert!(shows_local_test_server(false, true));
        assert!(!shows_local_test_server(false, false));
    }
}
