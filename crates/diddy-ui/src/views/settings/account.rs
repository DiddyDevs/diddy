//! Settings → Account: profile picture and display name, the accounts of this
//! app, the Matrix ID, contact information and blocked users.

mod refresh;

use diddy_core::{ConnectionProfile, OwnProfile, SessionState, ThirdPartyId};
use gpui::prelude::*;
use gpui::{AnyElement, ClipboardItem, Context, Entity, SharedString, Window, div, px};

use super::SettingsView;
use super::cells::{self, Cell, Cells, End};
use super::kit::{self, Tone, button, card, error_line, row, row_between, row_with, section};
use super::phone::Ask;
use crate::components::{Avatar, IconButton, InputEvent, TextInput, h_flex, icon};
use crate::icons::Icon;
use crate::native::{FieldKind, Haptic, haptic};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// The card a change was made in, where its error shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Area {
    Profile,
    Blocked,
}

#[derive(Default, Debug, PartialEq, Eq)]
enum LoadStatus {
    #[default]
    Loading,
    Ready,
    Failed,
}

#[derive(Default)]
struct AccountList {
    saved: Option<Vec<ConnectionProfile>>,
    status: LoadStatus,
}

impl AccountList {
    fn begin(&mut self) {
        self.status = LoadStatus::Loading;
    }

    fn finish(&mut self, result: anyhow::Result<Vec<ConnectionProfile>>) {
        self.status = match result {
            Ok(accounts) => {
                self.saved = Some(accounts);
                LoadStatus::Ready
            }
            Err(_) => LoadStatus::Failed,
        };
    }

    fn show_current_only(&self) -> bool {
        self.status == LoadStatus::Ready && self.saved.as_ref().is_some_and(Vec::is_empty)
    }
}

pub struct AccountState {
    /// `None` while loading.
    profile: Option<Result<OwnProfile, SharedString>>,
    name: Entity<TextInput>,
    refreshes: refresh::Refreshes,
    accounts: AccountList,
    // Replacing the task cancels an older read before it can overwrite a newer list.
    accounts_task: Option<gpui::Task<()>>,
    /// The account whose Remove was clicked once.
    confirm_remove: Option<String>,
    /// Why opening or removing an account failed.
    accounts_error: Option<SharedString>,
    contact: Option<Result<Vec<ThirdPartyId>, SharedString>>,
    blocked: Option<Result<Vec<String>, SharedString>>,
    block: Entity<TextInput>,
    error: Option<(Area, SharedString)>,
    busy: bool,
    copied: bool,
}

impl AccountState {
    pub(super) fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let name = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Name)
                .bare(true)
                .text_size(kit::field_size(cx))
        });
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
                .text_size(kit::field_size(cx))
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
            refreshes: refresh::Refreshes::default(),
            accounts: AccountList::default(),
            accounts_task: None,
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

    fn load_accounts(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        self.accounts.begin();
        let list = state.read(cx).core().connection_profiles();
        self.accounts_task = Some(cx.spawn(async move |this, cx| {
            let result = list.await;
            this.update(cx, |this, cx| {
                this.account.accounts.finish(result);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Loads what the page shows.
    pub fn refresh(
        &mut self,
        state: &Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        let request = self.refreshes.begin(self.name.read(cx).content_version());
        self.copied = false;
        self.error = None;
        self.confirm_remove = None;
        self.accounts_error = None;
        let core = state.read(cx).core().clone();
        let profile = core.own_profile();
        self.load_accounts(state, cx);
        let contact = core.third_party_ids();
        let blocked = core.ignored_users();
        cx.spawn_in(window, async move |this, cx| {
            let profile = profile.await;
            let contact = contact.await;
            let blocked = blocked.await;
            this.update_in(cx, |this, window, cx| {
                let account = &mut this.account;
                let update = account
                    .refreshes
                    .update(request, account.name.read(cx).content_version());
                if update == refresh::Update::Ignore {
                    return;
                }
                account.profile = Some(profile.map_err(|e| format!("{e:#}").into()));
                account.contact = Some(contact.map_err(|e| format!("{e:#}").into()));
                account.blocked = Some(blocked.map_err(|e| format!("{e:#}").into()));
                if update == refresh::Update::IncludeName
                    && let Some(Ok(OwnProfile {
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

/// What an account is listed as: its user ID, else its name.
pub fn account_title(account: &ConnectionProfile) -> &str {
    account.user_id.as_deref().unwrap_or(&account.name)
}

/// The line under an account: "This window" for the one on screen, otherwise
/// its server, with its name first where the title does not say it already.
pub fn account_detail(account: &ConnectionProfile) -> Option<String> {
    let name = (account.name != account_title(account)).then_some(account.name.as_str());
    let place = if account.current {
        Some(diddy_i18n::t!("This window"))
    } else {
        Some(account.server.as_str()).filter(|server| !server.is_empty())
    };
    match (name, place) {
        (Some(name), Some(place)) => Some(diddy_i18n::t!(
            "{{name}} · {{server}}",
            name = name,
            server = place
        )),
        (name, place) => name.or(place).map(str::to_owned),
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
        // Stops the account first if it syncs in the background.
        let remove = self
            .state
            .update(cx, |state, cx| state.remove_account(id, cx));
        cx.spawn(async move |this, cx| {
            let removed = remove.await;
            this.update(cx, |this, cx| {
                this.account.busy = false;
                if removed.is_err() {
                    this.account.accounts_error =
                        Some(diddy_i18n::t!("The account could not be removed.").into());
                }
                // The entry may be gone even if deleting its data failed.
                this.account.load_accounts(&this.state, cx);
            })
            .ok();
        })
        .detach();
    }

    fn save_display_name(&mut self, cx: &mut Context<Self>) {
        let name = self.account.name.read(cx).value().trim().to_owned();
        self.account_change(Area::Profile, |core| core.set_display_name(name), cx);
    }

    fn block_user(&mut self, cx: &mut Context<Self>) {
        let user = self.account.block.read(cx).value().trim().to_owned();
        if user.is_empty() {
            return;
        }
        self.account_change(Area::Blocked, |core| core.ignore_user(user), cx);
    }

    fn account_change(
        &mut self,
        area: Area,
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
                this.account.error = result.err().map(|e| (area, format!("{e:#}").into()));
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
        let picked = crate::choose_picture(cx);
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.account_change(Area::Profile, |core| core.set_avatar(path), cx);
                    }
                }
                Ok(Err(err)) => {
                    this.account.error = Some((
                        Area::Profile,
                        diddy_i18n::t!(
                            "Could not open the file dialog: {{error}}",
                            error = format!("{:#}", err)
                        )
                        .into(),
                    ));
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
        let state = self.state.read(cx);
        let (user_id, avatar_url) = match &state.session {
            SessionState::LoggedIn { user_id, .. } => {
                (user_id.clone(), state.own_avatar_url.clone())
            }
            _ => (String::new(), None),
        };
        vec![
            self.account_profile(&user_id, avatar_url, cx),
            self.accounts_section(&user_id, cx),
            self.contact_section(cx),
            self.blocked_section(cx),
        ]
    }

    /// The error of the last change made in `area`.
    fn account_error(&self, area: Area) -> Option<SharedString> {
        self.account
            .error
            .as_ref()
            .filter(|(failed, _)| *failed == area)
            .map(|(_, error)| error.clone())
    }

    fn account_profile(
        &mut self,
        user_id: &str,
        avatar_url: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        let upload = button(
            "profile-upload",
            diddy_i18n::t!("Upload…"),
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.pick_profile_picture(cx)),
        );
        let remove = avatar_url.is_some().then(|| {
            button(
                "profile-remove",
                diddy_i18n::t!("Remove"),
                Tone::Quiet,
                cx.listener(|this, _, _, cx| {
                    this.account_change(Area::Profile, |core| core.remove_avatar(), cx)
                }),
            )
        });
        let avatar = Avatar::new(display_name)
            .seed(user_id.to_owned())
            .size(px(48.))
            .image(avatar_url);
        let picture_row = row_between(
            cx,
            Some(avatar.into_any_element()),
            diddy_i18n::t!("Profile Picture"),
            Some(
                diddy_i18n::t!("PNG, JPG, GIF, WebP or APNG. Animated pictures keep moving.")
                    .into(),
            ),
            Some(
                h_flex()
                    .gap(px(8.))
                    .children(remove)
                    .child(upload)
                    .into_any_element(),
            ),
        );
        let typed = self.account.name.read(cx).value().trim().to_owned();
        let unchanged = matches!(&self.account.profile, Some(Ok(OwnProfile { display_name: Some(name), .. })) if *name == typed)
            || typed.is_empty();
        let save = if unchanged {
            kit::disabled_button("display-name-save", diddy_i18n::t!("Save"), Tone::Secondary)
        } else {
            button(
                "display-name-save",
                diddy_i18n::t!("Save"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_display_name(cx)),
            )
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
        let id_for_copy = user_id.to_owned();
        let copy = button(
            "copy-matrix-id",
            if self.account.copied {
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
        let id_row = row(
            cx,
            diddy_i18n::t!("Matrix ID"),
            Some(user_id.to_owned().into()),
            Some(copy.into_any_element()),
        );
        let mut rows = vec![picture_row, name_row, id_row];
        let load_error = match &self.account.profile {
            Some(Err(error)) => Some(error.clone()),
            _ => None,
        };
        if let Some(error) = self.account_error(Area::Profile).or(load_error) {
            rows.push(kit::padded(error_line(cx, error)));
        }
        section(diddy_i18n::t!("Profile"), vec![card(cx, rows)])
    }

    /// The accounts of this app.
    fn accounts_section(&mut self, user_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let accounts = &self.account.accounts;
        let armed = self.account.confirm_remove.clone();
        let mut account_rows: Vec<AnyElement> = accounts
            .saved
            .iter()
            .flatten()
            .map(|account| {
                let title = account_title(account).to_owned();
                let detail = account_detail(account).map(SharedString::from);
                if account.current {
                    return row(cx, title, detail, None);
                }
                let id = account.id.clone();
                let open = button(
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
                        SharedString::from(format!("remove-account-{}", account.id)),
                        if is_armed {
                            diddy_i18n::t!("Really remove?")
                        } else {
                            diddy_i18n::t!("Remove")
                        },
                        if is_armed {
                            Tone::Critical
                        } else {
                            Tone::CriticalSoft
                        },
                        cx.listener(move |this, _, _, cx| this.remove_account(id.clone(), cx)),
                    ));
                }
                row(cx, title, detail, Some(actions.into_any_element()))
            })
            .collect();
        if accounts.show_current_only() {
            account_rows.push(row(
                cx,
                user_id.to_owned(),
                Some(diddy_i18n::t!("This window").into()),
                None,
            ));
        }
        match accounts.status {
            LoadStatus::Loading => {
                account_rows.push(row(cx, diddy_i18n::t!("Loading accounts …"), None, None))
            }
            LoadStatus::Failed => {
                let retry = button(
                    "retry-accounts",
                    diddy_i18n::t!("Retry"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| this.account.load_accounts(&this.state, cx)),
                );
                account_rows.push(row(
                    cx,
                    diddy_i18n::t!("Could not load accounts."),
                    None,
                    Some(retry.into_any_element()),
                ));
            }
            LoadStatus::Ready => {}
        }
        let add_account = button(
            "add-account",
            diddy_i18n::t!("Add"),
            Tone::Secondary,
            |_, window, cx| window.dispatch_action(Box::new(crate::views::OpenConnections), cx),
        );
        account_rows.push(row(
            cx,
            diddy_i18n::t!("Add an account or server"),
            Some(diddy_i18n::t!("Sign in with another account").into()),
            Some(add_account.into_any_element()),
        ));
        if let Some(error) = self.account.accounts_error.clone() {
            account_rows.push(kit::padded(error_line(cx, error)));
        }
        section(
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
        )
    }

    fn contact_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let text: SharedString = match &self.account.contact {
            Some(Ok(ids)) => {
                let emails = email_addresses(ids);
                if emails.is_empty() {
                    diddy_i18n::t!("No email address is connected to your account.").into()
                } else {
                    emails.into()
                }
            }
            Some(Err(_)) => diddy_i18n::t!("Email address attached to your account.").into(),
            None => diddy_i18n::t!("Loading…").into(),
        };
        let mut rows = vec![row(cx, diddy_i18n::t!("Email Address"), Some(text), None)];
        if let Some(Err(error)) = &self.account.contact {
            rows.push(kit::padded(error_line(cx, error.clone())));
        }
        section(diddy_i18n::t!("Contact Information"), vec![card(cx, rows)])
    }

    fn blocked_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let block_button = button(
            "block-user",
            diddy_i18n::t!("Block"),
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.block_user(cx)),
        );
        let mut rows = vec![row_with(
            cx,
            diddy_i18n::t!("Block User"),
            Some(
                diddy_i18n::t!("Add a user ID to block that person’s messages and invites.").into(),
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
        if let Some(error) = self.account_error(Area::Blocked) {
            rows.push(kit::padded(error_line(cx, error)));
        }
        match &self.account.blocked {
            Some(Ok(users)) => {
                for (index, user) in users.iter().enumerate() {
                    let unblocked = user.clone();
                    let unblock = button(
                        ("unblock", index),
                        diddy_i18n::t!("Unblock"),
                        Tone::Secondary,
                        cx.listener(move |this, _, _, cx| {
                            let user = unblocked.clone();
                            this.account_change(Area::Blocked, |core| core.unignore_user(user), cx);
                        }),
                    );
                    rows.push(row(
                        cx,
                        user.clone(),
                        None,
                        Some(unblock.into_any_element()),
                    ));
                }
            }
            Some(Err(error)) => rows.push(kit::padded(error_line(cx, error.clone()))),
            None => {}
        }
        section(diddy_i18n::t!("Blocked Users"), vec![card(cx, rows)])
    }
}

fn email_addresses(ids: &[ThirdPartyId]) -> String {
    ids.iter()
        .filter(|id| id.medium == "email")
        .map(|id| id.address.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a phone calls a server's answer about the addresses of the account.
fn email_value(contact: Option<&Result<Vec<ThirdPartyId>, SharedString>>) -> SharedString {
    match contact {
        Some(Ok(ids)) => {
            let emails = email_addresses(ids);
            if emails.is_empty() {
                diddy_i18n::tc!("email addresses", "None").into()
            } else {
                emails.into()
            }
        }
        Some(Err(_)) => diddy_i18n::t!("Unknown").into(),
        None => diddy_i18n::t!("Loading…").into(),
    }
}

/// The account's pages of a phone.
impl SettingsView {
    pub(super) fn account_count(&self) -> Option<usize> {
        self.account.accounts.saved.as_ref().map(Vec::len)
    }

    pub(super) fn blocked_count(&self) -> Option<usize> {
        let blocked = self.account.blocked.as_ref()?;
        blocked.as_ref().ok().map(Vec::len)
    }

    /// The accounts of this app, the one in use with a check mark, and the way to another.
    pub(super) fn accounts_cells(&self, cx: &mut Context<Self>) -> Cells {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let own = (
            state.own_user_id().unwrap_or_default().to_owned(),
            state.own_avatar_url.clone(),
        );
        let accounts = &self.account.accounts;
        let rows = accounts.saved.iter().flatten().map(|account| {
            let title = account_title(account).to_owned();
            // Only accounts in the background have one.
            let unread = (state.account_unread(&account.id)).map_or(0, |unread| unread.count());
            let picture = Avatar::new(title.clone())
                .seed(if account.current {
                    own.0.clone()
                } else {
                    title.clone()
                })
                .image(account.current.then(|| own.1.clone()).flatten())
                .size(px(38.));
            let detail = (account.name == title).then(|| account.server.clone());
            let cell = Cell::new(
                SharedString::from(format!("account-{}", account.id)),
                title.clone(),
            )
            .picture(picture, 38.)
            .detail(Some(detail.unwrap_or_else(|| account.name.clone()).into()))
            .badge(unread as usize);
            if account.current {
                return cell.end(End::Check(true));
            }
            let id = account.id.clone();
            let cell = if account.original {
                cell
            } else {
                let removed = account.id.clone();
                cell.end(End::Own(
                    IconButton::new(
                        SharedString::from(format!("account-more-{}", account.id)),
                        Icon::HorizontalDots,
                        diddy_i18n::t!("Remove"),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = removed.clone();
                        this.ask(
                            Ask::new(diddy_i18n::t!("Remove Account"), move |this, _, cx| {
                                this.account.confirm_remove = Some(id.clone());
                                this.remove_account(id.clone(), cx);
                            })
                            .title(title.clone())
                            .text(diddy_i18n::t!(
                                "This deletes the saved login and the keys of this account from this device."
                            )),
                            cx,
                        )
                    }))
                    .into_any_element(),
                ))
            };
            cell.on_press(cx.listener(move |this, _, _, cx| this.open_account(id.clone(), cx)))
        });
        let mut rows: Vec<_> = rows.collect();
        match accounts.status {
            LoadStatus::Loading => rows.push(Cell::new(
                "loading-accounts",
                diddy_i18n::t!("Loading accounts …"),
            )),
            LoadStatus::Failed => rows.push(
                Cell::new("retry-accounts", diddy_i18n::t!("Could not load accounts."))
                    .value(Some(diddy_i18n::t!("Retry").into()))
                    .on_press(
                        cx.listener(|this, _, _, cx| this.account.load_accounts(&this.state, cx)),
                    ),
            ),
            LoadStatus::Ready => {}
        }
        let add = Cell::new("account-add", diddy_i18n::t!("Add an account or server"))
            .color(theme.primary)
            .picture(
                icon(Icon::PlusCircle, px(26.))
                    .filled(true)
                    .color(theme.primary),
                38.,
            )
            .on_press(cx.listener(|this, _, window, cx| {
                this.close(cx);
                window.dispatch_action(Box::new(crate::views::OpenConnections), cx);
            }));
        Cells::new()
            .cells(rows)
            .cell(add)
            .error(self.account.accounts_error.clone())
    }

    /// The addresses of the account in use.
    pub(super) fn address_cells(&self, cx: &mut Context<Self>) -> Cells {
        let user_id = self.state.read(cx).own_user_id().unwrap_or_default();
        let user_id = user_id.to_owned();
        let copied = user_id.clone();
        let failed = match &self.account.contact {
            Some(Err(error)) => Some(error.clone()),
            _ => None,
        };
        Cells::titled(diddy_i18n::t!("This account"))
            .cell(
                Cell::new("copy-matrix-id", diddy_i18n::t!("Matrix ID"))
                    .value(Some(if self.account.copied {
                        diddy_i18n::t!("Copied").into()
                    } else {
                        user_id.into()
                    }))
                    .on_press(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        haptic(Haptic::Success, cx);
                        this.account.copied = true;
                        cx.notify();
                    })),
            )
            .cell(
                Cell::new("email-address", diddy_i18n::t!("Email Address"))
                    .value(Some(email_value(self.account.contact.as_ref()))),
            )
            .note(diddy_i18n::t!("Tap the Matrix ID to copy it."))
            .error(failed)
    }

    /// Who is blocked, and the field for another.
    pub(super) fn blocked_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let typed = !self.account.block.read(cx).value().trim().is_empty();
        let block = cells::word(
            "block-user",
            diddy_i18n::t!("Block"),
            typed && !self.account.busy,
            &theme,
            cx.listener(|this, _, _, cx| this.block_user(cx)),
        );
        let add = Cells::new()
            .cell(cells::field(
                "block-user-field",
                None,
                self.account.block.clone(),
                End::Own(block),
                &theme,
            ))
            .note(diddy_i18n::t!(
                "Add a user ID to block that person’s messages and invites."
            ))
            .error(self.account_error(Area::Blocked));
        let blocked = match &self.account.blocked {
            Some(Ok(users)) => {
                let users = users.iter().enumerate().map(|(index, user)| {
                    let unblocked = user.clone();
                    let unblock = cells::word(
                        ("unblock", index),
                        diddy_i18n::t!("Unblock"),
                        !self.account.busy,
                        &theme,
                        cx.listener(move |this, _, _, cx| {
                            let user = unblocked.clone();
                            this.account_change(Area::Blocked, |core| core.unignore_user(user), cx);
                        }),
                    );
                    Cell::new(("blocked", index), user.clone()).end(End::Own(unblock))
                });
                Cells::new().cells(users.collect::<Vec<_>>())
            }
            Some(Err(error)) => Cells::new().error(Some(error.clone())),
            None => Cells::new(),
        };
        vec![add, blocked]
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
    fn initial_failure_and_retry_are_distinct_from_an_empty_list() {
        let mut list = AccountList::default();
        list.finish(Err(anyhow::anyhow!("read failed")));
        assert_eq!(list.status, LoadStatus::Failed);
        assert!(list.saved.is_none());
        assert!(!list.show_current_only());

        list.begin();
        assert_eq!(list.status, LoadStatus::Loading);
        assert!(!list.show_current_only());
        list.finish(Ok(vec![profile(true, "example.org")]));
        assert_eq!(list.status, LoadStatus::Ready);
        assert_eq!(list.saved.unwrap().len(), 1);
    }

    #[test]
    fn failed_refresh_keeps_accounts_until_a_successful_empty_read() {
        let mut list = AccountList::default();
        list.finish(Ok(vec![profile(false, "example.org")]));
        list.begin();
        list.finish(Err(anyhow::anyhow!("read failed")));
        assert_eq!(list.status, LoadStatus::Failed);
        assert_eq!(list.saved.as_ref().unwrap()[0].server, "example.org");
        list.begin();
        assert_eq!(list.saved.as_ref().unwrap().len(), 1);
        list.finish(Ok(vec![]));
        assert!(list.show_current_only());
    }

    #[test]
    fn detail_names_this_window_or_the_server() {
        let detail = |account: &ConnectionProfile| account_detail(account);
        // The user ID is the title already.
        assert_eq!(
            detail(&profile(true, "example.org")).as_deref(),
            Some("This window")
        );
        assert_eq!(
            detail(&profile(false, "example.org")).as_deref(),
            Some("example.org")
        );
        assert_eq!(detail(&profile(false, "")), None);
        let named = ConnectionProfile {
            name: "Work".into(),
            ..profile(false, "example.org")
        };
        assert_eq!(detail(&named).as_deref(), Some("Work · example.org"));
    }
}
