//! Settings → Account: profile picture and display name, the accounts of this
//! app, the Matrix ID, contact information and blocked users.

use diddy_core::{ConnectionProfile, OwnProfile, SessionState, ThirdPartyId};
use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, FontWeight, PathPromptOptions, SharedString,
    Window, div, px,
};

use super::SettingsView;
use super::kit::{self, Tone, button, card, error_line, fs, pill, row, row_with, section};
use crate::components::{Avatar, InputEvent, TextInput, h_flex, v_flex};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

pub struct AccountState {
    /// `None` while loading.
    profile: Option<Result<OwnProfile, SharedString>>,
    name: Entity<TextInput>,
    accounts: Option<Vec<ConnectionProfile>>,
    /// The account whose Remove was clicked once.
    confirm_remove: Option<String>,
    /// Why opening or removing an account failed.
    accounts_error: Option<SharedString>,
    contact: Option<Result<Vec<ThirdPartyId>, SharedString>>,
    blocked: Option<Result<Vec<String>, SharedString>>,
    block: Entity<TextInput>,
    error: Option<SharedString>,
    busy: bool,
    copied: bool,
}

impl AccountState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let name = cx.new(|cx| TextInput::new(window, cx).bare(true).text_size(13.));
        cx.subscribe_in(
            &name,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.save_display_name(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        let block = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("@user:server")
                .bare(true)
                .text_size(13.)
        });
        cx.subscribe_in(
            &block,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.block_user(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        Self {
            profile: None,
            name,
            accounts: None,
            confirm_remove: None,
            accounts_error: None,
            contact: None,
            blocked: None,
            block,
            error: None,
            busy: false,
            copied: false,
        }
    }

    /// Loads what the page shows.
    pub fn refresh(
        &mut self,
        state: &Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        self.copied = false;
        self.error = None;
        self.confirm_remove = None;
        self.accounts_error = None;
        let core = state.read(cx).core().clone();
        let profile = core.own_profile();
        let accounts = core.connection_profiles();
        let contact = core.third_party_ids();
        let blocked = core.ignored_users();
        cx.spawn_in(window, async move |this, cx| {
            let profile = profile.await;
            let accounts = accounts.await;
            let contact = contact.await;
            let blocked = blocked.await;
            this.update_in(cx, |this, window, cx| {
                let account = &mut this.account;
                account.profile = Some(profile.map_err(|e| format!("{e:#}").into()));
                account.accounts = accounts.ok();
                account.contact = Some(contact.map_err(|e| format!("{e:#}").into()));
                account.blocked = Some(blocked.map_err(|e| format!("{e:#}").into()));
                if let Some(Ok(OwnProfile {
                    display_name: Some(name),
                    ..
                })) = &account.profile
                {
                    let name = name.clone();
                    account
                        .name
                        .update(cx, |input, cx| input.set_value(name, window, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// The line under an account: its name and "This window" for the one on
/// screen, otherwise its name and server.
pub fn account_detail(account: &ConnectionProfile) -> String {
    if account.current {
        diddy_i18n::t!("{{name}} · This window", name = account.name).to_owned()
    } else if account.server.is_empty() {
        account.name.clone()
    } else {
        diddy_i18n::t!(
            "{{name}} · {{server}}",
            name = account.name,
            server = account.server
        )
        .to_owned()
    }
}

impl SettingsView {
    /// Shows account `id` in this window in place of the current one.
    fn open_account(&mut self, id: String, cx: &mut Context<Self>) {
        if self.account.busy {
            return;
        }
        self.account.busy = true;
        self.account.accounts_error = None;
        self.account.confirm_remove = None;
        let switch = self
            .state
            .update(cx, |state, cx| state.open_account(id, cx));
        cx.spawn(async move |this, cx| {
            let result = switch.await;
            this.update(cx, |this, cx| {
                this.account.busy = false;
                match result {
                    Ok(()) => cx.emit(super::SettingsEvent::Close),
                    Err(_) => {
                        this.account.accounts_error =
                            Some(diddy_i18n::t!("The account could not be opened.").into())
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The first click arms Remove, the second deletes the account with its
    /// stored login and keys.
    fn remove_account(&mut self, id: String, cx: &mut Context<Self>) {
        if self.account.busy {
            return;
        }
        if self.account.confirm_remove.as_ref() != Some(&id) {
            self.account.confirm_remove = Some(id);
            cx.notify();
            return;
        }
        self.account.busy = true;
        self.account.accounts_error = None;
        self.account.confirm_remove = None;
        let core = self.state.read(cx).core().clone();
        // Stops the account first if it syncs in the background.
        let remove = self
            .state
            .update(cx, |state, cx| state.remove_account(id, cx));
        cx.spawn(async move |this, cx| {
            let removed = remove.await;
            // The entry may be gone even if deleting its data failed.
            let accounts = core.connection_profiles().await;
            this.update(cx, |this, cx| {
                this.account.busy = false;
                if removed.is_err() {
                    this.account.accounts_error =
                        Some(diddy_i18n::t!("The account could not be removed.").into());
                }
                if let Ok(accounts) = accounts {
                    this.account.accounts = Some(accounts);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save_display_name(&mut self, cx: &mut Context<Self>) {
        let name = self.account.name.read(cx).value().trim().to_owned();
        self.account_change(|core| core.set_display_name(name), cx);
    }

    fn block_user(&mut self, cx: &mut Context<Self>) {
        let user = self.account.block.read(cx).value().trim().to_owned();
        if user.is_empty() {
            return;
        }
        self.account_change(|core| core.ignore_user(user), cx);
    }

    fn account_change(
        &mut self,
        request: impl FnOnce(&diddy_core::Core) -> diddy_core::CoreFuture<()>,
        cx: &mut Context<Self>,
    ) {
        if self.account.busy {
            return;
        }
        self.account.busy = true;
        self.account.error = None;
        let request = request(self.state.read(cx).core());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let requests = this.update(cx, |this, cx| {
                this.account.busy = false;
                this.account.error = result.err().map(|e| format!("{e:#}").into());
                cx.notify();
                let core = this.state.read(cx).core();
                (core.ignored_users(), core.own_profile())
            });
            // The list and the profile may have changed.
            let Ok((blocked, profile)) = requests else {
                return;
            };
            let blocked = blocked.await;
            let profile = profile.await;
            this.update(cx, |this, cx| {
                this.account.blocked = Some(blocked.map_err(|e| format!("{e:#}").into()));
                if let Ok(profile) = profile {
                    this.account.profile = Some(Ok(profile));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn pick_profile_picture(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(diddy_i18n::t!("Choose picture").into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.account_change(|core| core.set_avatar(path), cx);
                    }
                }
                Ok(Err(err)) => {
                    this.account.error = Some(
                        diddy_i18n::t!(
                            "Could not open the file dialog: {{error}}",
                            error = format!("{:#}", err)
                        )
                        .into(),
                    );
                    cx.notify();
                }
                // Cancelled.
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn account_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let (user_id, avatar_url) = match &state.session {
            SessionState::LoggedIn { user_id, .. } => {
                (user_id.clone(), state.own_avatar_url.clone())
            }
            _ => (String::new(), None),
        };
        let display_name = match &self.account.profile {
            Some(Ok(OwnProfile {
                display_name: Some(name),
                ..
            })) => name.clone(),
            _ => user_id
                .trim_start_matches('@')
                .split(':')
                .next()
                .unwrap_or_default()
                .to_owned(),
        };

        // Profile.
        let upload = button(
            cx,
            "profile-upload",
            diddy_i18n::t!("Upload…"),
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.pick_profile_picture(cx)),
        );
        let remove = avatar_url.is_some().then(|| {
            button(
                cx,
                "profile-remove",
                diddy_i18n::t!("Remove"),
                Tone::Quiet,
                cx.listener(|this, _, _, cx| this.account_change(|core| core.remove_avatar(), cx)),
            )
        });
        let picture_row = v_flex()
            .w_full()
            .px(px(16.))
            .py(px(14.))
            .gap(px(12.))
            .child(
                h_flex()
                    .gap(px(16.))
                    .child(
                        Avatar::new(display_name.clone())
                            .seed(user_id.clone())
                            .size(px(58.))
                            .image(avatar_url),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(fs(13.))
                                    .line_height(fs(18.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(diddy_i18n::t!("Profile Picture")),
                            )
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .line_height(fs(16.))
                                    .text_color(theme.muted_foreground)
                                    .child(display_name.clone()),
                            ),
                    )
                    .children(remove)
                    .child(upload),
            )
            .child(
                div()
                    .text_size(fs(12.))
                    .line_height(fs(16.))
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!(
                        "PNG, JPG, GIF, WebP or APNG. Animated pictures keep moving."
                    )),
            )
            .into_any_element();
        let typed = self.account.name.read(cx).value().trim().to_owned();
        let unchanged = matches!(&self.account.profile, Some(Ok(OwnProfile { display_name: Some(name), .. })) if *name == typed)
            || typed.is_empty();
        let save = if unchanged {
            kit::disabled_button(
                cx,
                "display-name-save",
                diddy_i18n::t!("Save"),
                Tone::Secondary,
            )
            .into_any_element()
        } else {
            button(
                cx,
                "display-name-save",
                diddy_i18n::t!("Save"),
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.save_display_name(cx)),
            )
            .into_any_element()
        };
        let name_row = row_with(
            cx,
            diddy_i18n::t!("Display Name"),
            Some(diddy_i18n::t!("Shown to others instead of your user ID.").into()),
            None,
            h_flex()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .child(kit::field(cx, self.account.name.clone())),
                )
                .child(save)
                .into_any_element(),
        );
        let mut profile_rows = vec![picture_row, name_row];
        let load_error = match &self.account.profile {
            Some(Err(error)) => Some(error.clone()),
            _ => None,
        };
        if let Some(error) = self.account.error.clone().or(load_error) {
            profile_rows.push(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .child(error_line(cx, error))
                    .into_any_element(),
            );
        }
        let profile = section(diddy_i18n::t!("Profile"), vec![card(cx, profile_rows)]);

        // Accounts of this app.
        let accounts = self.account.accounts.clone().unwrap_or_default();
        let armed = self.account.confirm_remove.clone();
        let mut account_rows: Vec<AnyElement> = accounts
            .iter()
            .map(|account| {
                let title = account
                    .user_id
                    .clone()
                    .unwrap_or_else(|| account.name.clone());
                let detail = account_detail(account);
                if account.current {
                    return row(cx, title, Some(detail.into()), None);
                }
                let id = account.id.clone();
                let open = button(
                    cx,
                    SharedString::from(format!("open-account-{}", account.id)),
                    diddy_i18n::t!("Open"),
                    Tone::Secondary,
                    cx.listener(move |this, _, _, cx| this.open_account(id.clone(), cx)),
                );
                let mut actions = h_flex().gap(px(8.)).child(open);
                if !account.original {
                    let is_armed = armed.as_deref() == Some(account.id.as_str());
                    let id = account.id.clone();
                    actions = actions.child(button(
                        cx,
                        SharedString::from(format!("remove-account-{}", account.id)),
                        if is_armed {
                            diddy_i18n::t!("Really remove?")
                        } else {
                            diddy_i18n::t!("Remove")
                        },
                        if is_armed {
                            Tone::Critical
                        } else {
                            Tone::Quiet
                        },
                        cx.listener(move |this, _, _, cx| this.remove_account(id.clone(), cx)),
                    ));
                }
                row(
                    cx,
                    title,
                    Some(detail.into()),
                    Some(actions.into_any_element()),
                )
            })
            .collect();
        if account_rows.is_empty() {
            account_rows.push(row(
                cx,
                user_id.clone(),
                Some(diddy_i18n::t!("This window").into()),
                None,
            ));
        }
        let add_account = button(
            cx,
            "add-account",
            diddy_i18n::t!("Add"),
            Tone::Primary,
            |_, window, cx| window.dispatch_action(Box::new(crate::views::OpenConnections), cx),
        );
        account_rows.push(row(
            cx,
            diddy_i18n::t!("Add an account or server"),
            Some(diddy_i18n::t!("Sign in with another account").into()),
            Some(add_account.into_any_element()),
        ));
        if let Some(error) = self.account.accounts_error.clone() {
            account_rows.push(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .child(error_line(cx, error))
                    .into_any_element(),
            );
        }
        let accounts = section(
            diddy_i18n::t!("Accounts"),
            vec![
                card(cx, account_rows),
                kit::hint(
                    cx,
                    diddy_i18n::t!(
                        "Every other account opens in this window with its own login. Removing one deletes its saved login and keys; the original login stays."
                    ),
                ),
            ],
        );

        // Matrix ID.
        let id_for_copy = user_id.clone();
        let copied = self.account.copied;
        let copy = button(
            cx,
            "copy-matrix-id",
            if copied {
                diddy_i18n::t!("Copied")
            } else {
                diddy_i18n::t!("Copy")
            },
            Tone::Secondary,
            cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(id_for_copy.clone()));
                this.account.copied = true;
                cx.notify();
            }),
        );
        let matrix_id = section(
            diddy_i18n::t!("Matrix ID"),
            vec![card(
                cx,
                vec![row(
                    cx,
                    user_id.clone(),
                    None,
                    Some(copy.into_any_element()),
                )],
            )],
        );

        // Contact information.
        let (email, contact_error) = match &self.account.contact {
            Some(Ok(ids)) => (
                ids.iter()
                    .filter(|id| id.medium == "email")
                    .map(|id| id.address.clone())
                    .collect::<Vec<_>>(),
                None,
            ),
            Some(Err(error)) => (Vec::new(), Some(error.clone())),
            None => (Vec::new(), None),
        };
        let email_text = if email.is_empty() {
            diddy_i18n::t!("None").to_owned()
        } else {
            email.join(", ")
        };
        let mut contact_rows = vec![row(
            cx,
            diddy_i18n::t!("Email Address"),
            Some(diddy_i18n::t!("Email address attached to your account.").into()),
            Some(
                div()
                    .text_size(fs(13.))
                    .child(email_text)
                    .into_any_element(),
            ),
        )];
        if let Some(error) = contact_error {
            contact_rows.push(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .child(error_line(cx, error))
                    .into_any_element(),
            );
        }
        let contact = section(
            diddy_i18n::t!("Contact Information"),
            vec![card(cx, contact_rows)],
        );

        // Blocked users.
        let block_button = button(
            cx,
            "block-user",
            diddy_i18n::t!("Block"),
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.block_user(cx)),
        );
        let mut blocked_rows = vec![row_with(
            cx,
            diddy_i18n::t!("Block User"),
            Some(
                diddy_i18n::t!(
                    "Prevent receiving messages or invites from a user by adding their user ID."
                )
                .into(),
            ),
            None,
            h_flex()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .child(kit::field(cx, self.account.block.clone())),
                )
                .child(block_button)
                .into_any_element(),
        )];
        match &self.account.blocked {
            Some(Ok(users)) => {
                for (index, user) in users.iter().enumerate() {
                    let unblocked = user.clone();
                    blocked_rows.push(row(
                        cx,
                        user.clone(),
                        None,
                        Some(
                            pill(
                                cx,
                                ("unblock", index),
                                diddy_i18n::t!("Unblock"),
                                Tone::Secondary,
                                cx.listener(move |this, _, _, cx| {
                                    let user = unblocked.clone();
                                    this.account_change(|core| core.unignore_user(user), cx);
                                }),
                            )
                            .into_any_element(),
                        ),
                    ));
                }
            }
            Some(Err(error)) => blocked_rows.push(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .child(error_line(cx, error.clone()))
                    .into_any_element(),
            ),
            None => {}
        }
        let blocked = section(
            diddy_i18n::t!("Blocked Users"),
            vec![card(cx, blocked_rows)],
        );
        vec![profile, accounts, matrix_id, contact, blocked]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(current: bool, server: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: "a".into(),
            name: "@ava:example.org".into(),
            server: server.into(),
            user_id: Some("@ava:example.org".into()),
            signed_in: true,
            original: false,
            current,
        }
    }

    #[test]
    fn detail_names_this_window_or_the_server() {
        assert_eq!(
            account_detail(&profile(true, "example.org")),
            "@ava:example.org · This window"
        );
        assert_eq!(
            account_detail(&profile(false, "example.org")),
            "@ava:example.org · example.org"
        );
        assert_eq!(account_detail(&profile(false, "")), "@ava:example.org");
    }
}
