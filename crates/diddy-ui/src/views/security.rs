//! Device verification, recovery key and key backup: the "verify this
//! session" banner, the Security panel and every dialog they lead to.

mod save;

use std::collections::HashSet;

use diddy_core::{
    BackupStatus, Core, DeviceVerification, EncryptionStatus, LogoutCheck, RecoveryStatus,
    ResetEnd, SetupRecovery, VerificationFlow, VerificationId, VerificationStage,
    is_password_required,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Entity, Focusable as _, FontWeight, Global, Hsla,
    SharedString, Subscription, Window, actions, div, px, relative,
};

use super::{auth, oauth};
use crate::components::{
    Alert, Button, InputEvent, Modal, Spinner, TextInput, focus, h_flex, icon, qr_code, v_flex,
};
use crate::icons::Icon;
use crate::identity_reset_model::{IdentityReset, Next, Phase};
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, fs, radius};
use crate::verification_model::{
    FailureAction, STEPS, cancel_title, failure_actions, flow_step, flow_subject, flow_text,
    flow_title,
};
use crate::verification_prompt_model::{
    VerifyOption, choice_is_over, dismiss_label, should_prompt, verify_options,
};

actions!(
    diddy,
    [
        /// Opens the choice of how to verify this session.
        VerifySession,
        SetUpRecovery,
        /// Asks whether to sign out.
        AskToLogOut
    ]
);

/// Sessions (device ids) that were already asked to verify since the app
/// started, so switching accounts back and forth does not ask again.
#[derive(Default)]
struct VerifyPromptsShown(HashSet<String>);

impl Global for VerifyPromptsShown {}

#[cfg(target_os = "macos")]
const MONO_FONT: &str = "Menlo";
#[cfg(target_os = "windows")]
const MONO_FONT: &str = "Consolas";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const MONO_FONT: &str = crate::assets::MONO_FONT;

/// Edge of one QR module in pixels; 5 keeps a typical code near 300 px.
const QR_MODULE: f32 = 5.;

enum Dialog {
    /// Overview with the actions that fit the current state.
    Panel,
    /// Choose how to verify this session.
    VerifyChoice,
    /// Unlock secret storage with the recovery key or passphrase.
    EnterKey,
    /// The recovery key worked and verified this session.
    Recovered,
    SetupRecovery {
        /// The identity was just reset, so the old key is worth nothing.
        after_reset: bool,
    },
    /// The new key, shown exactly once.
    ShowKey {
        key: String,
        changed: bool,
        save: save::Feedback,
    },
    ChangeKey,
    DisableRecovery,
    ResetIdentity,
    /// A reset that waits to be allowed on the account's page.
    ApproveReset,
    /// "Log Out", with whatever signing out would cost.
    Logout,
}

pub struct SecurityCenter {
    state: Entity<AppState>,
    dialog: Option<Dialog>,
    /// Settings > Devices embeds the same recovery steps in its Security card.
    inline_recovery: bool,
    key_input: Entity<TextInput>,
    passphrase_input: Entity<TextInput>,
    password_input: Entity<TextInput>,
    busy: bool,
    refreshing_choices: bool,
    error: Option<SharedString>,
    /// The server asked for the account password; show its field.
    needs_password: bool,
    copied: bool,
    /// Error from the last verification action, shown in its dialog.
    flow_error: Option<SharedString>,
    /// Opened from the Security panel, so Cancel goes back to it.
    from_panel: bool,
    /// Opened from the choice of how to verify, so Cancel goes back to it.
    from_choice: bool,
    /// The choice of how to verify came up by itself after the login.
    prompted: bool,
    /// The issuer's account page; only OAuth sessions have one.
    account_url: Option<String>,
    /// Whether signing out would lose the only copy of the keys, once known.
    logout_check: Option<LogoutCheck>,
    /// The identity reset of the dialogs.
    reset: IdentityReset,
    /// The account the reset was opened for, which keeps it after a switch.
    reset_core: Option<Core>,
    /// The approval page of a reset, as the waiting dialog follows it.
    browser_wait: oauth::BrowserWait,
    _window_watch: Subscription,
}

impl oauth::BrowserView for SecurityCenter {
    fn browser_wait(&mut self) -> &mut oauth::BrowserWait {
        &mut self.browser_wait
    }
}

impl SecurityCenter {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, _, cx| {
            this.drop_foreign_reset(cx);
            this.maybe_prompt(cx);
            cx.notify();
        })
        .detach();

        let key_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Recovery key or passphrase"))
                .masked(true)
        });
        let passphrase_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Passphrase (optional)"))
                .masked(true)
        });
        let password_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Password)
                .placeholder(diddy_i18n::t!("Account password"))
                .masked(true)
        });
        for input in [&key_input, &passphrase_input, &password_input] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => {
                        if matches!(this.dialog, Some(Dialog::ResetIdentity)) {
                            this.start_reset(window, cx)
                        } else {
                            this.submit(cx)
                        }
                    }
                    // As the step's close button: the dialog leaves Escape in
                    // a field to the field's owner.
                    InputEvent::PressEscape
                        if this.dialog.is_some() && !this.inline_recovery && !this.working() =>
                    {
                        this.back(window, cx)
                    }
                    _ => {}
                }
            })
            .detach();
        }

        Self {
            state,
            dialog: None,
            inline_recovery: false,
            key_input,
            passphrase_input,
            password_input,
            busy: false,
            refreshing_choices: false,
            error: None,
            needs_password: false,
            copied: false,
            flow_error: None,
            from_panel: false,
            from_choice: false,
            prompted: false,
            account_url: None,
            logout_check: None,
            reset: IdentityReset::default(),
            reset_core: None,
            browser_wait: oauth::BrowserWait::default(),
            _window_watch: oauth::watch_window(window, cx),
        }
    }

    /// The device id of the session on screen, if signed in.
    fn session_id(&self, cx: &App) -> Option<String> {
        match &self.state.read(cx).session {
            diddy_core::SessionState::LoggedIn { device_id, .. } => Some(device_id.clone()),
            _ => None,
        }
    }

    /// Asks once, by itself, to verify a session that is not verified yet.
    fn maybe_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session_id(cx) else {
            return;
        };
        let state = self.state.read(cx);
        let status = state.encryption;
        let expired = state.session_expired;
        let something_open = self.dialog.is_some() || !state.verifications.is_empty();
        // A start learns only after a moment that the session has expired.
        let pointless = (expired && self.prompted) || choice_is_over(&status, self.prompted);
        if pointless && matches!(self.dialog, Some(Dialog::VerifyChoice)) {
            self.close(cx);
            return;
        }
        let asked = Self::was_asked(&session, cx);
        if !should_prompt(&status, expired, asked, something_open) {
            return;
        }
        cx.default_global::<VerifyPromptsShown>().0.insert(session);
        self.from_panel = false;
        self.from_choice = false;
        self.prompted = true;
        self.dialog = Some(Dialog::VerifyChoice);
        self.reset_form_state();
    }

    /// Whether the choice of how to verify was already offered for `session`.
    fn was_asked(session: &str, cx: &App) -> bool {
        cx.try_global::<VerifyPromptsShown>()
            .is_some_and(|shown| shown.0.contains(session))
    }

    /// Whether verification has the screen or is about to: a dialog of this
    /// centre is open, a verification is under way, or the choice of how to
    /// verify is due and opens by itself with the next state change. The
    /// "Welcome to Diddy" guide waits for it.
    pub fn verification_pending(&self, cx: &App) -> bool {
        let Some(session) = self.session_id(cx) else {
            return false;
        };
        let state = self.state.read(cx);
        self.dialog.is_some()
            || !state.verifications.is_empty()
            || should_prompt(
                &state.encryption,
                state.session_expired,
                Self::was_asked(&session, cx),
                false,
            )
    }

    /// Remembers that this session was offered verification, so it is not
    /// asked again on its own.
    fn mark_asked(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session_id(cx) {
            cx.default_global::<VerifyPromptsShown>().0.insert(session);
        }
    }

    pub fn open_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inline_recovery {
            return;
        }
        self.from_panel = true;
        self.account_url = None;
        let account_url = self.state.read(cx).core().account_management_url();
        cx.spawn(async move |this, cx| {
            let account_url = account_url.await.ok().flatten();
            this.update(cx, |this, cx| {
                this.account_url = account_url;
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.open(Dialog::Panel, window, cx);
    }

    /// The "Create a recovery key" of the "Welcome to Diddy" guide.
    pub fn open_setup_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inline_recovery {
            return;
        }
        self.from_panel = false;
        self.from_choice = false;
        self.prompted = false;
        self.open(Dialog::SetupRecovery { after_reset: false }, window, cx);
    }

    /// Opens the choice of how to verify this session.
    pub fn open_verify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inline_recovery {
            return;
        }
        self.mark_asked(cx);
        self.from_panel = false;
        self.from_choice = false;
        self.prompted = false;
        self.open(Dialog::VerifyChoice, window, cx);
    }

    /// Continues from the choice of how to verify with one of its steps, so
    /// Cancel there comes back to the choice.
    fn open_from_choice(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        self.from_choice = true;
        self.open(dialog, window, cx);
    }

    /// Asks whether to sign out, warning in the same dialog if that would
    /// lose encrypted messages.
    pub fn request_logout(&mut self, cx: &mut Context<Self>) {
        if self.inline_recovery {
            self.leave_inline_recovery(cx);
            if self.dialog.is_some() {
                return;
            }
        }
        self.leave_reset(cx);
        self.dialog = Some(Dialog::Logout);
        self.busy = false;
        self.logout_check = None;
        self.reset_form_state();
        cx.notify();
        let check = self.state.read(cx).core().logout_check();
        cx.spawn(async move |this, cx| {
            // A failed check must not trap the user in the app.
            let Ok(check) = check.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.logout_check = Some(check);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether one of the dialogs is open (Escape belongs to it, not to the
    /// settings sheet behind it).
    pub fn has_dialog(&self) -> bool {
        self.dialog.is_some()
    }

    /// Closes the logout dialog, unless it is signing out. Whether there was
    /// one to close.
    pub fn cancel_logout(&mut self, cx: &mut Context<Self>) -> bool {
        if !matches!(self.dialog, Some(Dialog::Logout)) {
            return false;
        }
        if !self.busy {
            self.close(cx);
        }
        true
    }

    /// Signs out; with `locally` without telling the server.
    fn sign_out(&mut self, locally: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let core = self.state.update(cx, |state, _| {
            state.cancel_pending_navigation();
            state.core().clone()
        });
        let request = if locally {
            core.logout_locally()
        } else {
            core.logout()
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => this.close(cx),
                    Err(err) => {
                        this.error = Some(logout_failure(&format!("{err:#}")).into());
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    // ---- dialog plumbing --------------------------------------------------

    fn open(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        for input in [
            &self.key_input,
            &self.passphrase_input,
            &self.password_input,
        ] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        let focus = match dialog {
            Dialog::EnterKey => Some(&self.key_input),
            Dialog::SetupRecovery { .. } | Dialog::ChangeKey => Some(&self.passphrase_input),
            _ => None,
        };
        if let Some(input) = focus {
            window.focus(&input.focus_handle(cx), cx);
        }
        self.leave_reset(cx);
        if matches!(dialog, Dialog::ResetIdentity) {
            self.reset.open(self.session_id(cx).unwrap_or_default());
            self.reset_core = Some(self.state.read(cx).core().clone());
        }
        self.dialog = Some(dialog);
        self.reset_form_state();
        if matches!(self.dialog, Some(Dialog::VerifyChoice)) {
            self.refresh_choices(cx);
        }
        cx.notify();
    }

    fn refresh_choices(&mut self, cx: &mut Context<Self>) {
        if self.refreshing_choices || self.busy {
            return;
        }
        self.refreshing_choices = true;
        self.error = None;
        let session = self.session_id(cx);
        let refresh = self.state.read(cx).core().refresh_verification_devices();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = refresh.await;
            this.update(cx, |this, cx| {
                this.refreshing_choices = false;
                if matches!(this.dialog, Some(Dialog::VerifyChoice))
                    && this.session_id(cx) == session
                {
                    if let Err(err) = result {
                        this.error = Some(
                            diddy_i18n::t!(
                                "Could not refresh devices: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn reset_form_state(&mut self) {
        self.error = None;
        self.needs_password = false;
        self.copied = false;
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.leave_reset(cx);
        // Drops a shown recovery key from memory.
        self.dialog = None;
        self.inline_recovery = false;
        self.from_panel = false;
        self.from_choice = false;
        self.prompted = false;
        self.reset_form_state();
        cx.notify();
    }

    fn fail(&mut self, err: &anyhow::Error) {
        if is_password_required(err) {
            self.needs_password = true;
            self.error =
                Some(diddy_i18n::t!("Your server needs your account password to continue.").into());
        } else {
            self.error = Some(format!("{err:#}").into());
        }
    }

    /// Runs a core command for the open dialog: disables its buttons while it
    /// works, shows its error, and hands the result to `done` on success.
    fn run<T: 'static>(
        &mut self,
        task: impl Future<Output = anyhow::Result<T>> + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => done(this, value, cx),
                    Err(err) => this.fail(&err),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn password(&self, cx: &Context<Self>) -> Option<String> {
        let password = self.password_input.read(cx).value().to_owned();
        (!password.is_empty()).then_some(password)
    }

    fn passphrase(&self, cx: &Context<Self>) -> Option<String> {
        let passphrase = self.passphrase_input.read(cx).value().to_owned();
        (!passphrase.is_empty()).then_some(passphrase)
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let core = self.state.read(cx).core().clone();
        match self.dialog {
            Some(Dialog::EnterKey) => {
                let input = self.key_input.read(cx).value().to_owned();
                self.run(core.recover(input), cx, |this, (), _| {
                    this.dialog = Some(Dialog::Recovered);
                    this.from_panel = false;
                    this.reset_form_state();
                });
            }
            Some(Dialog::SetupRecovery { .. }) => {
                let options = SetupRecovery {
                    passphrase: self.passphrase(cx),
                    password: self.password(cx),
                };
                self.run(core.setup_recovery(options), cx, |this, key, _| {
                    this.dialog = Some(Dialog::ShowKey {
                        key,
                        changed: false,
                        save: Default::default(),
                    });
                    this.reset_form_state();
                });
            }
            Some(Dialog::ChangeKey) => {
                let passphrase = self.passphrase(cx);
                self.run(core.change_recovery_key(passphrase), cx, |this, key, _| {
                    this.dialog = Some(Dialog::ShowKey {
                        key,
                        changed: true,
                        save: Default::default(),
                    });
                    this.reset_form_state();
                });
            }
            Some(Dialog::DisableRecovery) => {
                self.run(core.disable_recovery(), cx, |this, (), _| {
                    this.dialog = Some(Dialog::Panel);
                });
            }
            _ => {}
        }
    }

    // ---- identity reset ---------------------------------------------------

    /// Whether the dialog on screen waits for an answer of the server.
    fn working(&self) -> bool {
        self.busy || self.reset.is_asking()
    }

    /// The red button of "Reset identity?".
    fn start_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(core) = self.reset_core.clone() else {
            return;
        };
        if self.session_id(cx).as_deref() != Some(self.reset.session()) {
            self.drop_foreign_reset(cx);
            return;
        }
        let Some(run) = self.reset.begin() else {
            return;
        };
        self.error = None;
        cx.notify();
        let request = core.begin_identity_reset(self.password(cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                let session = this.session_id(cx);
                let next = this.reset.begun(run, session.as_deref(), result);
                this.follow_reset(run, next, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Waits for the approval of the reset.
    fn await_reset(&mut self, run: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.reset_core.clone() else {
            return;
        };
        let finish = core.finish_identity_reset();
        cx.spawn_in(window, async move |this, cx| {
            let result: anyhow::Result<ResetEnd> = finish.await;
            this.update_in(cx, |this, window, cx| {
                let session = this.session_id(cx);
                let next = this.reset.finished(run, session.as_deref(), result);
                this.follow_reset(run, next, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Does with the dialogs what an answer about the reset `run` calls for.
    fn follow_reset(
        &mut self,
        run: u64,
        next: Next<anyhow::Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waiting = matches!(self.dialog, Some(Dialog::ApproveReset));
        match next {
            Next::Nothing => return,
            Next::Approve(url) => {
                self.browser_wait.ended();
                self.browser_wait.begin();
                self.browser_wait.opened(url.clone());
                self.error = None;
                self.dialog = Some(Dialog::ApproveReset);
                // A browser takes a page opened after a request for a pop-up,
                // so there only the button opens it.
                if cfg!(not(target_family = "wasm")) {
                    cx.open_url(&url);
                }
                self.await_reset(run, window, cx);
            }
            Next::CallOff => self.call_off_reset(cx),
            Next::NewKey => {
                self.browser_wait.ended();
                // A key that is shown only once stays, and so does a sign-out
                // under way.
                let keep = self.inline_recovery
                    || matches!(self.dialog, Some(Dialog::ShowKey { .. }))
                    || (self.busy && matches!(self.dialog, Some(Dialog::Logout)));
                if !keep {
                    self.from_choice = false;
                    self.from_panel = false;
                    self.prompted = false;
                    self.open(Dialog::SetupRecovery { after_reset: true }, window, cx);
                }
            }
            Next::Back => {
                self.browser_wait.ended();
                if waiting {
                    self.back(window, cx);
                }
            }
            Next::Failed(err) => {
                self.browser_wait.ended();
                if waiting {
                    self.open(Dialog::ResetIdentity, window, cx);
                }
                if matches!(self.dialog, Some(Dialog::ResetIdentity)) {
                    self.fail(&err);
                    if self.needs_password {
                        window.focus(&self.password_input.focus_handle(cx), cx);
                    }
                }
            }
            Next::Interrupted(why) => {
                if waiting {
                    self.error = Some(why.into());
                }
            }
        }
        cx.notify();
    }

    /// "Try Again" after waiting for the approval failed.
    fn retry_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(run) = self.reset.retry() {
            self.error = None;
            cx.notify();
            self.await_reset(run, window, cx);
        }
    }

    /// Cancel while waiting for the approval.
    fn cancel_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.call_off_reset(cx);
        if self.reset.cancel() {
            self.browser_wait.ended();
            self.back(window, cx);
        }
        cx.notify();
    }

    /// Another dialog, or none, takes the place of the reset's.
    fn leave_reset(&mut self, cx: &mut Context<Self>) {
        if self.reset.phase() != Phase::Idle {
            self.call_off_reset(cx);
            self.reset.cancel();
        }
    }

    /// Tells the account the reset was opened for to drop it.
    fn call_off_reset(&self, cx: &mut Context<Self>) {
        let Some(core) = &self.reset_core else {
            return;
        };
        let cancel = core.cancel_identity_reset();
        cx.spawn(async move |_, _| {
            if let Err(err) = cancel.await {
                tracing::warn!("cancelling the identity reset failed: {err:#}");
            }
        })
        .detach();
    }

    /// Closes the reset of an account that is not on screen any more, so that
    /// nothing in its dialogs acts on the account that is.
    fn drop_foreign_reset(&mut self, cx: &mut Context<Self>) {
        if self.reset_core.is_none() || self.session_id(cx).as_deref() == Some(self.reset.session())
        {
            return;
        }
        self.call_off_reset(cx);
        self.reset.cancel();
        self.reset_core = None;
        self.browser_wait.ended();
        if matches!(
            self.dialog,
            Some(
                Dialog::ResetIdentity
                    | Dialog::ApproveReset
                    | Dialog::SetupRecovery { after_reset: true }
            )
        ) {
            self.close(cx);
        }
    }

    /// "Save…": writes the shown recovery key to a file only its owner can
    /// read.
    fn save_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::ShowKey { key, save, .. }) = &mut self.dialog else {
            return;
        };
        let attempt = save.begin();
        cx.notify();
        let content = format!("{key}\n");
        let prompt = crate::choose_place(cx, KEY_FILE_NAME);
        cx.spawn_in(window, async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => {
                    let target = path.clone();
                    cx.background_spawn(
                        async move { diddy_core::chosen_files::write(&target, content) },
                    )
                    .await
                    .map(|()| saved_message(&path.display().to_string()))
                    .map_err(|err| save_failure(&err.to_string()))
                }
                Ok(Err(err)) => Err(save_failure(&format!("{err:#}"))),
                // Cancelled.
                _ => return,
            };
            this.update(cx, |this, cx| {
                if let Some(Dialog::ShowKey { save, .. }) = &mut this.dialog
                    && save.finish(&attempt, result)
                {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The key in a box of its own, with Copy and Save and what they did.
    fn key_box(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let copy = Button::new(
            "key-copy",
            if self.copied {
                diddy_i18n::t!("Copied")
            } else {
                diddy_i18n::t!("Copy")
            },
        )
        .before(icon(
            if self.copied { Icon::Check } else { Icon::File },
            px(16.),
        ))
        .secondary()
        .on_click(cx.listener(|this, _, _, cx| {
            if let Some(Dialog::ShowKey { key, .. }) = &this.dialog {
                cx.write_to_clipboard(ClipboardItem::new_string(key.clone()));
                this.copied = true;
                cx.notify();
            }
        }));
        let save = Button::new("key-save", diddy_i18n::t!("Save to file…"))
            .before(icon(Icon::Download, px(16.)))
            .secondary()
            .on_click(cx.listener(|this, _, window, cx| this.save_key(window, cx)));
        let saved = match &self.dialog {
            Some(Dialog::ShowKey { save, .. }) => save.result.as_ref(),
            _ => None,
        };
        let status = saved.map(|saved| {
            let (glyph, color, text) = match saved {
                Ok(text) => (Icon::Check, theme.success, text.clone()),
                Err(text) => (Icon::Warning, theme.danger, text.clone()),
            };
            h_flex()
                .gap_2()
                .text_sm()
                .text_color(color)
                .child(icon(glyph, px(16.)).color(color))
                .child(div().flex_1().min_w_0().child(text))
        });
        v_flex()
            .gap_2()
            .child(
                div()
                    .p_3()
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(theme.input_border)
                    .bg(theme.input_background)
                    .font_family(MONO_FONT)
                    .text_base()
                    .text_center()
                    .child(key.to_owned()),
            )
            .child(h_flex().gap_2().justify_center().child(copy).child(save))
            .children(status)
            .into_any_element()
    }

    // ---- verification flows -------------------------------------------------

    /// Runs a verification command and shows its error in the flow dialog.
    fn flow_action(
        &mut self,
        task: impl Future<Output = anyhow::Result<()>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.flow_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Err(err) = task.await {
                this.update(cx, |this, cx| {
                    this.flow_error = Some(format!("{err:#}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn start_own_verification(&mut self, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().request_own_verification();
        self.run(request, cx, |this, (), cx| this.close(cx));
    }

    /// Declines or aborts, then closes the dialog without waiting for the
    /// cancellation to be acknowledged.
    fn cancel_flow(&mut self, flow_id: &VerificationId, cx: &mut Context<Self>) {
        let cancel = self
            .state
            .read(cx)
            .core()
            .cancel_verification(flow_id.to_owned());
        self.flow_action(cancel, cx);
        let flow_id = flow_id.to_owned();
        self.state
            .update(cx, |state, cx| state.dismiss_verification(&flow_id, cx));
    }

    /// Leaves a failed flow the way the user picked.
    fn after_failure(
        &mut self,
        flow_id: &VerificationId,
        action: FailureAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_flow(flow_id, cx);
        match action {
            FailureAction::TryAgain => {
                // The choice sheet shows the request starting and any error.
                self.open_verify(window, cx);
                self.start_own_verification(cx);
            }
            FailureAction::UseRecoveryKey => {
                // Cancel there leads to the choice of how to verify.
                self.from_panel = false;
                self.prompted = false;
                self.open_from_choice(Dialog::EnterKey, window, cx);
            }
            FailureAction::Close => {}
        }
    }

    fn close_flow(&mut self, flow_id: &VerificationId, cx: &mut Context<Self>) {
        self.flow_error = None;
        let flow_id = flow_id.to_owned();
        self.state
            .update(cx, |state, cx| state.dismiss_verification(&flow_id, cx));
    }

    // ---- shared dialog pieces -----------------------------------------------

    fn error_line(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let danger = cx.theme().danger;
        self.error.clone().map(|error| {
            div()
                .text_sm()
                .text_color(danger)
                .child(error)
                .into_any_element()
        })
    }

    fn password_field(&self) -> Option<AnyElement> {
        self.needs_password
            .then(|| self.password_input.clone().into_any_element())
    }

    fn cancel_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("dialog-cancel", diddy_i18n::t!("Cancel"))
            .ghost()
            .disabled(self.working())
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)))
    }

    /// Cancels a step: back to the choice or the panel it was opened from,
    /// or closed.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.from_choice {
            self.from_choice = false;
            self.open(Dialog::VerifyChoice, window, cx);
        } else if self.from_panel {
            self.open(Dialog::Panel, window, cx);
        } else {
            self.close(cx);
        }
    }

    /// A sheet of a step, whose close button does what its Cancel does.
    fn step(&self, id: &'static str, title: &'static str, cx: &mut Context<Self>) -> Modal {
        Modal::new(id, title).on_close(cx.listener(|this, _, window, cx| {
            if !this.working() {
                this.back(window, cx);
            }
        }))
    }

    fn muted(&self, cx: &Context<Self>, text: impl Into<SharedString>) -> AnyElement {
        div()
            .text_color(cx.theme().muted_foreground)
            .child(text.into())
            .into_any_element()
    }

    // ---- dialogs ------------------------------------------------------------

    fn render_panel(&self, cx: &mut Context<Self>) -> Modal {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let status = state.encryption;
        let device_id = match &state.session {
            diddy_core::SessionState::LoggedIn { device_id, .. } => device_id.clone(),
            _ => String::new(),
        };

        let rows = status_rows(
            &status,
            &theme.success,
            &theme.warning,
            &theme.muted_foreground,
        );
        let rows = rows.into_iter().map(|(label, value, color)| {
            h_flex()
                .gap_3()
                .child(
                    div()
                        .w(fs(120.))
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(div().flex_1().text_color(color).child(value))
        });

        let mut actions = Vec::new();
        if status.needs_verification() {
            actions.push(
                Button::new("panel-verify", diddy_i18n::t!("Verify this session"))
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open(Dialog::VerifyChoice, window, cx)
                    }))
                    .into_any_element(),
            );
        }
        match status.recovery {
            RecoveryStatus::Disabled if status.can_set_up_recovery() => actions.push(
                Button::new("panel-setup", diddy_i18n::t!("Set up recovery"))
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open(Dialog::SetupRecovery { after_reset: false }, window, cx)
                    }))
                    .into_any_element(),
            ),
            RecoveryStatus::Disabled => actions.push(self.muted(
                cx,
                diddy_i18n::t!(
                    "To set up recovery, first verify this session or enter the recovery key."
                ),
            )),
            RecoveryStatus::Incomplete => actions.push(
                Button::new("panel-recover", diddy_i18n::t!("Enter recovery key"))
                    .primary()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open(Dialog::EnterKey, window, cx)),
                    )
                    .into_any_element(),
            ),
            RecoveryStatus::Enabled => {
                actions.push(
                    Button::new("panel-change", diddy_i18n::t!("Change recovery key"))
                        .secondary()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open(Dialog::ChangeKey, window, cx)
                        }))
                        .into_any_element(),
                );
                actions.push(
                    Button::new("panel-disable", diddy_i18n::t!("Turn off recovery"))
                        .secondary()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open(Dialog::DisableRecovery, window, cx)
                        }))
                        .into_any_element(),
                );
            }
            RecoveryStatus::Unknown => {}
        }
        if status.has_identity {
            actions.push(
                Button::new("panel-reset", diddy_i18n::t!("Reset identity…"))
                    .danger_soft()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open(Dialog::ResetIdentity, window, cx)
                    }))
                    .into_any_element(),
            );
        }

        if let Some(url) = self.account_url.clone() {
            // Devices, password and email live on the issuer's page.
            actions.push(
                Button::new("panel-account", diddy_i18n::t!("Manage account"))
                    .secondary()
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element(),
            );
        }

        Modal::new("security-panel", diddy_i18n::t!("Security"))
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .width(px(480.))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                div()
                                    .w(fs(120.))
                                    .flex_none()
                                    .text_color(theme.muted_foreground)
                                    .child(diddy_i18n::t!("Session ID")),
                            )
                            .child(div().flex_1().font_family(MONO_FONT).child(device_id)),
                    )
                    .children(rows),
            )
            .child(h_flex().flex_wrap().gap_2().children(actions))
            .footer(
                Button::new("panel-close", diddy_i18n::t!("Close"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
    }

    fn render_verify_choice(&self, cx: &mut Context<Self>) -> Modal {
        let options = verify_options(&self.state.read(cx).encryption);
        let busy = self.busy;
        let dismiss = dismiss_label(self.prompted);
        let device = self.verify_option(
            "choice-device",
            Icon::Phone,
            diddy_i18n::t!("Use another device"),
            options.other_device,
            cx.listener(|this, _, _, cx| this.start_own_verification(cx)),
            cx,
        );
        let key = self.verify_option(
            "choice-key",
            Icon::Lock,
            if options.setup {
                diddy_i18n::t!("Set up recovery")
            } else {
                diddy_i18n::t!("Use recovery key")
            },
            options.recovery_key,
            cx.listener(move |this, _, window, cx| {
                let next = if options.setup {
                    Dialog::SetupRecovery { after_reset: false }
                } else {
                    Dialog::EnterKey
                };
                this.open_from_choice(next, window, cx)
            }),
            cx,
        );
        let reset = options.offer_reset.then(|| {
            h_flex()
                .flex_wrap()
                .gap_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(diddy_i18n::t!("Can\u{2019}t use either?"))
                .child(auth::text_link(
                    cx,
                    "choice-reset",
                    diddy_i18n::t!("Reset your identity"),
                    self.busy,
                    cx.listener(|this, _, window, cx| {
                        if !this.busy {
                            this.open_from_choice(Dialog::ResetIdentity, window, cx);
                        }
                    }),
                ))
        });
        Modal::new("verify-choice", diddy_i18n::t!("Verify this session"))
            .width(px(460.))
            .on_close(cx.listener(|this, _, _, cx| {
                if !this.busy {
                    this.close(cx);
                }
            }))
            .child(self.muted(
                cx,
                diddy_i18n::t!(
                    "Confirm it’s really you, so this session can read your encrypted messages and others can trust it."
                ),
            ))
            .child(v_flex().gap_2().child(device).child(key))
            .children(reset)
            .error(self.error.clone())
            .footer(
                Button::new(
                    "choice-refresh",
                    if self.refreshing_choices {
                        diddy_i18n::t!("Refreshing…")
                    } else {
                        diddy_i18n::t!("Refresh")
                    },
                )
                .disabled(busy || self.refreshing_choices)
                .on_click(cx.listener(|this, _, _, cx| this.refresh_choices(cx))),
            )
            .footer(
                Button::new("choice-close", dismiss)
                    .ghost()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
    }

    /// One way to verify on the choice sheet: a large row with an icon, its
    /// name and what it involves. Greyed out with the reason when it cannot
    /// be used; a spinner while the request for another device goes out.
    fn verify_option(
        &self,
        id: &'static str,
        glyph: Icon,
        title: &'static str,
        option: VerifyOption,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let loading = (self.busy || self.refreshing_choices) && id == "choice-device";
        let enabled = option.enabled && !self.busy && !loading;
        let hover = theme.list_hover;
        h_flex()
            .id(id)
            .gap_3()
            .p(px(14.))
            .rounded(radius::ROW)
            .border_1()
            .border_color(theme.border)
            .bg(theme.on_sheet())
            .when(!option.enabled, |el| el.opacity(0.55))
            .when(enabled, |el| {
                focus::control(el, &theme)
                    .cursor_pointer()
                    .hover(move |el| el.bg(hover))
                    .on_click(on_click)
            })
            .child(
                div()
                    .flex_none()
                    .size(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.primary_container)
                    .text_color(theme.primary_on_container)
                    .child(icon(glyph, px(20.))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(option.hint),
                    ),
            )
            .child(if loading {
                Spinner::new().into_any_element()
            } else {
                icon(Icon::ChevronRight, px(16.))
                    .color(theme.muted_foreground)
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_enter_key(&self, cx: &mut Context<Self>) -> Modal {
        self.step("enter-key", diddy_i18n::t!("Enter recovery key"), cx)
            .child(self.muted(
                cx,
                diddy_i18n::t!(
                    "Enter your recovery key or passphrase. This verifies the session and downloads your message keys from the backup."
                ),
            ))
            .child(self.key_input.clone())
            .error(self.error.clone())
            .footer(self.cancel_button(cx))
            .footer(
                Button::new("enter-key-submit", diddy_i18n::t!("Verify"))
                    .primary()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }

    fn render_recovered(&self, cx: &mut Context<Self>) -> Modal {
        let theme = cx.theme().clone();
        Modal::new("recovered", diddy_i18n::t!("Verify this session"))
            .width(px(480.))
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(step_indicator(STEPS.len() - 1, &theme))
            .child(result_badge(
                true,
                diddy_i18n::t!("Session verified"),
                &theme,
            ))
            .child(div().child(diddy_i18n::t!(
                "Your recovery key worked. Diddy is downloading your message keys from the backup, so older encrypted messages appear over the next moments."
            )))
            .footer(
                Button::new("recovered-done", diddy_i18n::t!("Done"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
    }

    pub fn start_inline_recovery(
        &mut self,
        setup: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog.is_some() || self.busy {
            return;
        }
        self.inline_recovery = true;
        self.open(
            if setup {
                Dialog::SetupRecovery { after_reset: false }
            } else {
                Dialog::EnterKey
            },
            window,
            cx,
        );
    }

    /// Preserve a key that has just been generated, even if the user
    /// navigates away while the request is in flight.
    pub fn leave_inline_recovery(&mut self, cx: &mut Context<Self>) {
        if !self.inline_recovery {
            return;
        }
        self.inline_recovery = false;
        if self.session_id(cx).is_some()
            && (self.busy || matches!(self.dialog, Some(Dialog::ShowKey { .. })))
        {
            cx.notify();
        } else {
            self.close(cx);
        }
    }

    pub fn inline_recovery(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.inline_recovery {
            return None;
        }
        let mut content = v_flex().gap_2().px(px(16.)).py(px(14.)).text_sm();
        let mut actions = h_flex().gap_2().justify_end();
        match self.dialog.as_ref()? {
            Dialog::EnterKey | Dialog::SetupRecovery { .. } => {
                let setup = matches!(self.dialog, Some(Dialog::SetupRecovery { .. }));
                content = if setup {
                    content.child(diddy_i18n::t!("Create a recovery key to restore your encrypted history. A passphrase is optional."))
                        .child(self.passphrase_input.clone()).children(self.password_field())
                } else {
                    content.child(self.key_input.clone())
                };
                actions = actions.child(self.cancel_button(cx)).child(
                    Button::new(
                        "inline-recovery-submit",
                        if setup {
                            diddy_i18n::t!("Create recovery key")
                        } else {
                            diddy_i18n::t!("Unlock")
                        },
                    )
                    .primary()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                );
            }
            Dialog::ShowKey { key, .. } => {
                content = content
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Save your new recovery key")),
                    )
                    .child(diddy_i18n::t!(
                        "Store it somewhere safe. Anyone with this key can read your encrypted history."
                    ))
                    .child(self.key_box(key, cx));
            }
            Dialog::Recovered => content = content.child(diddy_i18n::t!("Recovery unlocked.")),
            _ => return None,
        }
        if matches!(
            self.dialog,
            Some(Dialog::Recovered | Dialog::ShowKey { .. })
        ) {
            actions = actions.child(
                Button::new("inline-key-done", diddy_i18n::t!("Done"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            );
        }
        Some(
            content
                .children(self.error_line(cx))
                .child(actions)
                .into_any_element(),
        )
    }

    fn render_setup(&self, after_reset: bool, cx: &mut Context<Self>) -> Modal {
        let (title, text, dismiss) = if after_reset {
            (
                diddy_i18n::t!("Save a new recovery key"),
                diddy_i18n::t!(
                    "Your identity was reset. The old recovery key no longer works. Without a new one, this device is the only place that can read your encrypted messages."
                ),
                Button::new("setup-later", diddy_i18n::t!("Later"))
                    .ghost()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
        } else {
            (
                diddy_i18n::t!("Set up recovery"),
                diddy_i18n::t!(
                    "Diddy creates a recovery key and a backup of your message keys. With the key you can restore your history after signing out of every session. A passphrase is optional and lets you unlock recovery without the key."
                ),
                self.cancel_button(cx),
            )
        };
        self.step("setup-recovery", title, cx)
            .child(self.muted(cx, text))
            .child(self.passphrase_input.clone())
            .children(self.password_field())
            .error(self.error.clone())
            .footer(dismiss)
            .footer(
                Button::new("setup-submit", diddy_i18n::t!("Create recovery key"))
                    .primary()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }

    fn render_show_key(&self, key: &str, changed: bool, cx: &mut Context<Self>) -> Modal {
        let title = if changed {
            diddy_i18n::t!("Your new recovery key")
        } else {
            diddy_i18n::t!("Your recovery key")
        };
        // Shown only once: no key may close it by accident.
        Modal::new("show-key", title)
            .ignore_keys()
            .child(self.muted(
                cx,
                diddy_i18n::t!(
                    "Store this key somewhere safe, like a password manager. It is shown only once and cannot be recovered. Anyone with it can read your message history."
                ),
            ))
            .child(self.key_box(key, cx))
            .footer(
                Button::new("key-done", diddy_i18n::t!("I have saved it"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
    }

    fn render_change_key(&self, cx: &mut Context<Self>) -> Modal {
        self.step("change-key", diddy_i18n::t!("Change recovery key"), cx)
            .child(self.muted(
                cx,
                diddy_i18n::t!(
                    "A new recovery key replaces the current one, which stops working. Add a passphrase if you want to be able to unlock recovery with it."
                ),
            ))
            .child(self.passphrase_input.clone())
            .error(self.error.clone())
            .footer(self.cancel_button(cx))
            .footer(
                Button::new("change-submit", diddy_i18n::t!("Create new key"))
                    .primary()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }

    fn render_disable(&self, cx: &mut Context<Self>) -> Modal {
        self.step("disable-recovery", diddy_i18n::t!("Turn off recovery?"), cx)
            .child(self.muted(
                cx,
                diddy_i18n::t!(
                    "This deletes your recovery key and the key backup from the server. If you sign out of all your sessions afterwards, your encrypted history is gone for good."
                ),
            ))
            .error(self.error.clone())
            .footer(self.cancel_button(cx))
            .footer(
                Button::new("disable-submit", diddy_i18n::t!("Turn off recovery"))
                    .danger()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }

    fn render_reset(&self, cx: &mut Context<Self>) -> Modal {
        self.step("reset-identity", diddy_i18n::t!("Reset identity?"), cx)
            .child(self.muted(
                cx,
                diddy_i18n::t!(
                    "Use this only if you lost your recovery key and have no verified session. Diddy creates a new cross-signing identity and deletes the old key backup. Your other sessions become unverified, and encrypted messages that only exist in the old backup are lost."
                ),
            ))
            .children(self.password_field())
            .error(self.error.clone())
            .footer(self.cancel_button(cx))
            .footer(
                Button::new("reset-submit", diddy_i18n::t!("Reset identity"))
                    .danger()
                    .loading(self.reset.is_asking())
                    .on_click(cx.listener(|this, _, window, cx| this.start_reset(window, cx))),
            )
    }

    fn render_approve_reset(&self, cx: &mut Context<Self>) -> Modal {
        let modal = Modal::new(
            "approve-reset",
            diddy_i18n::t!("Approve the reset in your browser"),
        );
        let muted = cx.theme().muted_foreground;
        match self.reset.phase() {
            // Closing does not wait: the answer comes all the same.
            Phase::Cancelling => modal
                .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
                .child(
                    h_flex()
                        .gap_3()
                        .child(Spinner::new())
                        .child(self.muted(cx, diddy_i18n::t!("Cancelling…"))),
                ),
            Phase::Interrupted => modal
                .on_close(cx.listener(|this, _, window, cx| this.cancel_reset(window, cx)))
                .child(self.muted(
                    cx,
                    diddy_i18n::t!(
                        "Diddy could not go on waiting for your approval. What you allow on the page still counts."
                    ),
                ))
                .error(self.error.clone())
                .footer(
                    Button::new("reset-cancel", diddy_i18n::t!("Cancel"))
                        .ghost()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.cancel_reset(window, cx)),
                        ),
                )
                .footer(
                    Button::new("reset-retry", diddy_i18n::t!("Try Again"))
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| this.retry_reset(window, cx))),
                ),
            _ => modal
                .on_close(cx.listener(|this, _, window, cx| this.cancel_reset(window, cx)))
                .child(oauth::waiting_for(
                    &self.browser_wait,
                    "reset-browser",
                    "reset-cancel",
                    muted,
                    oauth::WaitingTexts {
                        hint: diddy_i18n::t!(
                            "Sign in on your account\u{2019}s page and allow the reset. Diddy continues here by itself."
                        ),
                        open: if cfg!(target_family = "wasm") {
                            diddy_i18n::t!("Open the page")
                        } else {
                            diddy_i18n::t!("Open the browser again")
                        },
                    },
                    cx.listener(|this, _, window, cx| this.cancel_reset(window, cx)),
                    cx,
                )),
        }
    }

    fn render_logout(&self, cx: &mut Context<Self>) -> Alert {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let encrypted = state.rooms.iter().any(|room| room.is_encrypted);
        let notice = logout_notice(
            encrypted,
            &state.encryption,
            self.logout_check,
            state.session_expired,
        );
        let failed = self.error.is_some();
        let busy = self.busy;
        let mut alert = Alert::new("logout", diddy_i18n::t!("Log Out"))
            .text(diddy_i18n::t!("Do you want to sign out?"))
            .from_below();
        if let Some(notice) = &notice {
            alert = alert.child(
                v_flex()
                    .gap(px(2.))
                    .p(px(12.))
                    .rounded(radius::ROW)
                    .border_1()
                    .border_color(theme.critical_line)
                    .bg(theme.critical_container)
                    .text_color(theme.critical_on_container)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(notice.title))
                    .child(div().text_xs().child(notice.text)),
            );
        }
        alert = alert.children(
            self.error
                .clone()
                .map(|error| div().text_color(theme.danger).child(error)),
        );
        if notice.is_some_and(|notice| notice.offer_recovery) {
            alert = alert.button(
                Button::new("logout-setup", diddy_i18n::t!("Set Up Recovery First"))
                    .primary()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open(Dialog::SetupRecovery { after_reset: false }, window, cx)
                    })),
            );
        }
        alert = alert.button(
            Button::new(
                "logout-confirm",
                if failed {
                    diddy_i18n::t!("Retry")
                } else {
                    diddy_i18n::t!("Log Out")
                },
            )
            .danger()
            .loading(busy)
            .on_click(cx.listener(|this, _, _, cx| this.sign_out(false, cx))),
        );
        if failed {
            alert = alert.button(
                Button::new(
                    "logout-local",
                    diddy_i18n::t!("Remove from This Device Anyway"),
                )
                .danger_soft()
                .disabled(busy)
                .on_click(cx.listener(|this, _, _, cx| this.sign_out(true, cx))),
            );
        }
        alert.button(
            Button::new("logout-cancel", diddy_i18n::t!("Cancel"))
                .secondary()
                .disabled(busy)
                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
        )
    }

    // ---- verification dialog --------------------------------------------------

    fn render_flow(&self, flow: &VerificationFlow, cx: &mut Context<Self>) -> Modal {
        let theme = cx.theme().clone();
        let flow_id = flow.id.clone();
        let (core, encryption) = {
            let state = self.state.read(cx);
            (state.core().clone(), state.encryption)
        };
        let text = flow_text(flow, encryption.device == DeviceVerification::Verified);
        let id = SharedString::from(format!("verification-{}", flow.id.generation));
        let finished = flow.stage.is_finished();
        let close_id = flow_id.clone();
        let mut modal = Modal::new(id, flow_title(flow_subject(flow)))
            .width(px(480.))
            .on_close(cx.listener(move |this, _, _, cx| {
                if finished {
                    this.close_flow(&close_id, cx);
                } else {
                    this.cancel_flow(&close_id, cx);
                }
            }));
        if let Some(step) = flow_step(&flow.stage) {
            modal = modal.child(step_indicator(step, &theme));
        }

        let cancel = |label: &'static str, cx: &mut Context<Self>| {
            let flow_id = flow_id.clone();
            Button::new("flow-cancel", label)
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| this.cancel_flow(&flow_id, cx)))
        };
        let muted = theme.muted_foreground;
        let waiting = text.waiting.clone().map(|waiting| {
            h_flex()
                .gap_3()
                .child(Spinner::new())
                .child(div().text_color(muted).child(waiting))
                .into_any_element()
        });
        let note = text.note.map(|note| {
            div()
                .text_xs()
                .text_color(muted)
                .child(note)
                .into_any_element()
        });

        match &flow.stage {
            VerificationStage::Incoming => {
                let accept_id = flow_id.clone();
                // Pops up unasked: a key meant for the composer must not
                // accept it.
                modal = modal
                    .click_to_confirm()
                    .child(div().child(text.lead))
                    .children(note)
                    .footer(cancel(diddy_i18n::t!("Decline"), cx))
                    .footer(
                        Button::new("flow-accept", diddy_i18n::t!("Accept"))
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let accept = core.accept_verification(accept_id.clone());
                                this.flow_action(accept, cx);
                            })),
                    );
            }
            VerificationStage::Requested
            | VerificationStage::EmojiWaiting
            | VerificationStage::Confirming => {
                modal = modal
                    .child(div().child(text.lead))
                    .children(waiting)
                    .children(note)
                    .footer(cancel(diddy_i18n::t!("Cancel"), cx));
            }
            VerificationStage::Ready {
                qr,
                emoji_available,
            } => {
                modal = modal.child(div().child(text.lead));
                if let Some(qr) = qr {
                    modal = modal.child(h_flex().justify_center().child(qr_code(qr, QR_MODULE)));
                }
                modal = modal.footer(cancel(diddy_i18n::t!("Cancel"), cx));
                if *emoji_available {
                    let start_id = flow_id.clone();
                    let label = if qr.is_some() {
                        diddy_i18n::t!("Compare emojis instead")
                    } else {
                        diddy_i18n::t!("Compare emojis")
                    };
                    let mut button = Button::new("flow-emoji", label).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let start = core.start_emoji_verification(start_id.clone());
                            this.flow_action(start, cx);
                        },
                    ));
                    if qr.is_none() {
                        button = button.primary();
                    }
                    modal = modal.footer(button);
                }
            }
            VerificationStage::QrScanned => {
                let confirm_id = flow_id.clone();
                modal = modal
                    .click_to_confirm()
                    .child(div().child(text.lead))
                    .footer(cancel(diddy_i18n::t!("Cancel"), cx))
                    .footer(
                        Button::new("flow-qr-confirm", diddy_i18n::t!("It worked"))
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let confirm = core.confirm_verification(confirm_id.clone());
                                this.flow_action(confirm, cx);
                            })),
                    );
            }
            VerificationStage::Emoji { emojis, decimals } => {
                let confirm_id = flow_id.clone();
                let mismatch_id = flow_id.clone();
                let confirm_core = core.clone();
                // The user compares and confirms; nothing here confirms a
                // match on its own.
                modal = modal
                    .click_to_confirm()
                    .child(div().child(text.lead))
                    .child(if emojis.is_empty() {
                        decimal_row(*decimals, &theme)
                    } else {
                        emoji_grid(emojis, &theme)
                    })
                    .children(note)
                    .footer(
                        Button::new("flow-mismatch", diddy_i18n::t!("They don\u{2019}t match"))
                            .danger_soft()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mismatch = core.emoji_mismatch(mismatch_id.clone());
                                this.flow_action(mismatch, cx);
                            })),
                    )
                    .footer(
                        Button::new("flow-match", diddy_i18n::t!("They match"))
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let confirm = confirm_core.confirm_verification(confirm_id.clone());
                                this.flow_action(confirm, cx);
                            })),
                    );
            }
            VerificationStage::Done => {
                let close_id = flow_id.clone();
                modal = modal
                    .child(result_badge(
                        true,
                        if flow.is_self_verification
                            && encryption.device != DeviceVerification::Verified
                        {
                            diddy_i18n::t!("Comparison complete")
                        } else {
                            diddy_i18n::t!("Verified")
                        },
                        &theme,
                    ))
                    .child(div().child(text.lead))
                    .footer(
                        Button::new("flow-done", diddy_i18n::t!("Done"))
                            .primary()
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.close_flow(&close_id, cx)),
                            ),
                    );
            }
            VerificationStage::Cancelled {
                reason,
                by_us,
                kind,
            } => {
                let actions =
                    failure_actions(flow, encryption.needs_verification(), encryption.recovery);
                modal = modal
                    .child(result_badge(false, cancel_title(*kind, *by_us), &theme))
                    .child(div().child(reason.clone()));
                // The last footer button sits rightmost, where the suggested
                // action belongs, so Close goes in first.
                for (index, action) in actions.iter().copied().enumerate().rev() {
                    let action_flow = flow_id.clone();
                    let mut button = Button::new(
                        SharedString::from(format!("flow-end-{index}")),
                        action.label(),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.after_failure(&action_flow, action, window, cx)
                    }));
                    if index == 0 {
                        button = button.primary();
                    } else if action == FailureAction::Close {
                        button = button.ghost();
                    }
                    modal = modal.footer(button);
                }
            }
        }
        if let Some(error) = &self.flow_error {
            modal = modal.child(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(error.clone()),
            );
        }
        modal
    }
}

/// "Connect · Compare · Done" above a flow, with the steps so far marked.
fn step_indicator(current: usize, theme: &Theme) -> AnyElement {
    h_flex()
        .gap_2()
        .children(STEPS.iter().enumerate().map(|(index, label)| {
            let reached = index <= current;
            let color = if reached {
                theme.primary
            } else {
                theme.muted_foreground
            };
            h_flex()
                .flex_1()
                .gap_1p5()
                .child(
                    div()
                        .flex_none()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(reached, |el| {
                            el.bg(theme.primary).text_color(theme.primary_foreground)
                        })
                        .when(!reached, |el| {
                            el.border_1()
                                .border_color(theme.border)
                                .text_color(theme.muted_foreground)
                        })
                        .child((index + 1).to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(color)
                        .when(index == current, |el| el.font_weight(FontWeight::SEMIBOLD))
                        .child(diddy_i18n::text(label)),
                )
        }))
        .into_any_element()
}

/// The outcome of a flow: a round check or cross and a short headline.
fn result_badge(success: bool, headline: &str, theme: &Theme) -> AnyElement {
    let (container, glyph) = if success {
        (theme.success_container, theme.success)
    } else {
        (theme.critical_container, theme.danger)
    };
    h_flex()
        .gap_3()
        .child(
            div()
                .flex_none()
                .size(px(40.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(container)
                .child(
                    icon(if success { Icon::Check } else { Icon::Warning }, px(22.)).color(glyph),
                ),
        )
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .child(headline.to_owned()),
        )
        .into_any_element()
}

/// The seven emojis as large tiles, four over three, each with its name so
/// they can be read out loud.
fn emoji_grid(emojis: &[diddy_core::EmojiEntry], theme: &Theme) -> AnyElement {
    let tile = |emoji: &diddy_core::EmojiEntry| {
        v_flex()
            .w(relative(0.235))
            .min_w_0()
            .py(px(12.))
            .px(px(4.))
            .items_center()
            .gap_1()
            .rounded(radius::ROW)
            .bg(theme.on_sheet())
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_size(fs(44.))
                    .line_height(fs(52.))
                    .child(emoji.symbol.clone()),
            )
            .child(
                div()
                    .w_full()
                    .text_sm()
                    .text_center()
                    .child(emoji.label().to_owned()),
            )
    };
    v_flex()
        .gap_2()
        .children(emojis.chunks(4).map(|row| {
            h_flex()
                .justify_center()
                .items_stretch()
                .gap_2()
                .children(row.iter().map(tile))
        }))
        .into_any_element()
}

/// The three numbers, for a session that cannot show emojis.
fn decimal_row(decimals: (u16, u16, u16), theme: &Theme) -> AnyElement {
    h_flex()
        .justify_center()
        .gap_3()
        .children([decimals.0, decimals.1, decimals.2].map(|number| {
            div()
                .px(px(16.))
                .py(px(10.))
                .rounded(radius::ROW)
                .bg(theme.on_sheet())
                .border_1()
                .border_color(theme.border)
                .text_2xl()
                .font_family(MONO_FONT)
                .child(number.to_string())
        }))
        .into_any_element()
}

/// The name the recovery key file is offered under.
const KEY_FILE_NAME: &str = "diddy-recovery-key.txt";

fn saved_message(path: &str) -> String {
    diddy_i18n::t!("Saved to {{path}}", path = path)
}

fn save_failure(error: &str) -> String {
    diddy_i18n::t!(
        "Could not save the key ({{error}}). Copy it instead or choose another folder.",
        error = error
    )
}

/// Label, text and colour for each line of the Security panel.
fn status_rows(
    status: &EncryptionStatus,
    good: &Hsla,
    bad: &Hsla,
    neutral: &Hsla,
) -> Vec<(&'static str, &'static str, Hsla)> {
    let session = match status.device {
        DeviceVerification::Verified => (diddy_i18n::t!("Verified"), *good),
        DeviceVerification::Unverified => (diddy_i18n::t!("Not verified"), *bad),
        DeviceVerification::Unknown => (diddy_i18n::t!("Checking…"), *neutral),
    };
    let cross_signing = if status.cross_signing.is_complete() {
        (diddy_i18n::t!("Keys on this session"), *good)
    } else if status.has_identity {
        (diddy_i18n::t!("Keys missing on this session"), *bad)
    } else {
        (diddy_i18n::t!("Not set up"), *neutral)
    };
    let recovery = match status.recovery {
        RecoveryStatus::Enabled => (diddy_i18n::t!("On"), *good),
        RecoveryStatus::Disabled => (diddy_i18n::t!("Off"), *bad),
        RecoveryStatus::Incomplete => (diddy_i18n::t!("On, but this session needs the key"), *bad),
        RecoveryStatus::Unknown => (diddy_i18n::t!("Checking…"), *neutral),
    };
    let backup = match status.backup {
        BackupStatus::Enabled => (diddy_i18n::t!("On"), *good),
        BackupStatus::Downloading => (diddy_i18n::t!("On, restoring keys…"), *good),
        BackupStatus::Busy => (diddy_i18n::t!("Working…"), *neutral),
        BackupStatus::Inactive => (diddy_i18n::t!("Off"), *neutral),
    };
    vec![
        (diddy_i18n::t!("This session"), session.0, session.1),
        (
            diddy_i18n::t!("Cross-signing"),
            cross_signing.0,
            cross_signing.1,
        ),
        (diddy_i18n::t!("Recovery"), recovery.0, recovery.1),
        (diddy_i18n::t!("Key backup"), backup.0, backup.1),
    ]
}

impl Render for SecurityCenter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A verification request outranks whatever dialog is open: it expires
        // on its own and the other side is waiting.
        let flow = {
            let flows = &self.state.read(cx).verifications;
            flows
                .iter()
                .find(|flow| !flow.stage.is_finished())
                .or_else(|| flows.first())
                .cloned()
        };
        if let Some(flow) = flow {
            return self.render_flow(&flow, cx).into_any_element();
        }
        if self.inline_recovery {
            return div().into_any_element();
        }
        match &self.dialog {
            None => div().into_any_element(),
            Some(Dialog::Panel) => self.render_panel(cx).into_any_element(),
            Some(Dialog::VerifyChoice) => self.render_verify_choice(cx).into_any_element(),
            Some(Dialog::EnterKey) => self.render_enter_key(cx).into_any_element(),
            Some(Dialog::Recovered) => self.render_recovered(cx).into_any_element(),
            Some(Dialog::SetupRecovery { after_reset }) => {
                self.render_setup(*after_reset, cx).into_any_element()
            }
            Some(Dialog::ShowKey { key, changed, .. }) => {
                let (key, changed) = (key.clone(), *changed);
                self.render_show_key(&key, changed, cx).into_any_element()
            }
            Some(Dialog::ChangeKey) => self.render_change_key(cx).into_any_element(),
            Some(Dialog::DisableRecovery) => self.render_disable(cx).into_any_element(),
            Some(Dialog::ResetIdentity) => self.render_reset(cx).into_any_element(),
            Some(Dialog::ApproveReset) => self.render_approve_reset(cx).into_any_element(),
            Some(Dialog::Logout) => self.render_logout(cx).into_any_element(),
        }
    }
}

/// A card of the logout dialog about what signing out would cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LogoutNotice {
    title: &'static str,
    text: &'static str,
    /// Setting up recovery would prevent the loss.
    offer_recovery: bool,
}

/// What to warn about before signing out, worst first: the only copy of the
/// keys going away, then, with encrypted rooms, a session that never was
/// verified or an account that cannot verify one. An `expired` session can do
/// neither any more, only save its keys to a file.
fn logout_notice(
    has_encrypted_rooms: bool,
    status: &EncryptionStatus,
    check: Option<LogoutCheck>,
    expired: bool,
) -> Option<LogoutNotice> {
    if expired {
        let kept = status.device == DeviceVerification::Verified
            && status.recovery == RecoveryStatus::Enabled;
        return (has_encrypted_rooms && !kept).then_some(LogoutNotice {
            title: diddy_i18n::t!("Alert"),
            text: diddy_i18n::t!("Export your keys first, or you may lose your encrypted history."),
            offer_recovery: false,
        });
    }
    if check.is_some_and(|check| check.should_warn()) {
        return Some(LogoutNotice {
            title: diddy_i18n::t!("No Recovery"),
            text: diddy_i18n::t!(
                "This is your only session and recovery is not set up. If you sign out, you lose access to your encrypted messages for good."
            ),
            offer_recovery: true,
        });
    }
    // Quiet until the first answer about the keys is there.
    if !has_encrypted_rooms || status.device == DeviceVerification::Unknown {
        return None;
    }
    if !status.has_identity {
        return Some(LogoutNotice {
            title: diddy_i18n::t!("Alert"),
            text: diddy_i18n::t!(
                "Verify this session or export your keys first, or you may lose your encrypted history."
            ),
            offer_recovery: false,
        });
    }
    (status.device == DeviceVerification::Unverified).then_some(LogoutNotice {
        title: diddy_i18n::t!("Unverified Device"),
        text: diddy_i18n::t!(
            "This session is not verified. Verify it first, or you may lose your encrypted history."
        ),
        offer_recovery: false,
    })
}

/// What the dialog says when the server did not end the session.
fn logout_failure(error: &str) -> String {
    diddy_i18n::t!(
        "The server could not end this session ({{error}}). If you remove it from this device anyway, it stays signed in on the server until you remove it under Devices on another device.",
        error = error
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::CrossSigningStatus;
    use gpui::hsla;

    fn colors() -> (Hsla, Hsla, Hsla) {
        (
            hsla(0.3, 1., 0.5, 1.),
            hsla(0.1, 1., 0.5, 1.),
            hsla(0., 0., 0.5, 1.),
        )
    }

    #[test]
    fn rows_describe_a_fresh_unverified_session() {
        let (good, bad, neutral) = colors();
        let status = EncryptionStatus {
            device: DeviceVerification::Unverified,
            recovery: RecoveryStatus::Disabled,
            ..Default::default()
        };
        let rows = status_rows(&status, &good, &bad, &neutral);
        assert_eq!(rows[0], ("This session", "Not verified", bad));
        assert_eq!(rows[1], ("Cross-signing", "Not set up", neutral));
        assert_eq!(rows[2], ("Recovery", "Off", bad));
        assert_eq!(rows[3], ("Key backup", "Off", neutral));
    }

    #[test]
    fn rows_describe_a_fully_set_up_session() {
        let (good, bad, neutral) = colors();
        let status = EncryptionStatus {
            device: DeviceVerification::Verified,
            recovery: RecoveryStatus::Enabled,
            backup: BackupStatus::Enabled,
            has_identity: true,
            cross_signing: CrossSigningStatus {
                has_master: true,
                has_self_signing: true,
                has_user_signing: true,
            },
            other_sessions: false,
            other_unverified: 0,
            requestable_sessions: 0,
        };
        let rows = status_rows(&status, &good, &bad, &neutral);
        assert!(rows.iter().all(|row| row.2 == good));
    }

    #[test]
    fn missing_keys_are_called_out() {
        let (good, bad, neutral) = colors();
        let status = EncryptionStatus {
            device: DeviceVerification::Unverified,
            recovery: RecoveryStatus::Incomplete,
            has_identity: true,
            ..Default::default()
        };
        let rows = status_rows(&status, &good, &bad, &neutral);
        assert_eq!(rows[1].1, "Keys missing on this session");
        assert_eq!(rows[2].1, "On, but this session needs the key");
    }

    #[test]
    fn the_logout_dialog_warns_about_the_worst_thing_first() {
        let status = |device, has_identity| EncryptionStatus {
            device,
            has_identity,
            ..Default::default()
        };
        let last = Some(LogoutCheck {
            last_session: true,
            recovery_enabled: false,
        });
        let fine = Some(LogoutCheck {
            last_session: false,
            recovery_enabled: false,
        });
        let title = |encrypted, status: EncryptionStatus, check| {
            logout_notice(encrypted, &status, check, false).map(|notice| notice.title)
        };
        let unverified = status(DeviceVerification::Unverified, true);
        assert_eq!(title(false, unverified, last), Some("No Recovery"));
        assert!(
            logout_notice(true, &unverified, last, false)
                .unwrap()
                .offer_recovery
        );
        assert_eq!(title(true, unverified, fine), Some("Unverified Device"));
        assert_eq!(title(false, unverified, fine), None);
        assert_eq!(
            title(true, status(DeviceVerification::Unverified, false), None),
            Some("Alert")
        );
        assert_eq!(
            title(true, status(DeviceVerification::Verified, true), fine),
            None
        );
        assert_eq!(
            title(true, status(DeviceVerification::Unknown, false), None),
            None
        );
    }

    /// Verifying and recovery need the server, which refuses the session.
    #[test]
    fn an_expired_session_is_only_told_to_save_its_keys() {
        let status = |device, recovery| EncryptionStatus {
            device,
            recovery,
            has_identity: true,
            ..Default::default()
        };
        let last = Some(LogoutCheck {
            last_session: true,
            recovery_enabled: false,
        });
        let unverified = status(DeviceVerification::Unverified, RecoveryStatus::Incomplete);
        for check in [None, last] {
            let notice = logout_notice(true, &unverified, check, true).unwrap();
            assert!(
                notice
                    .text
                    .starts_with("Export your keys first, or you may lose your encrypted history.")
            );
            assert!(!notice.offer_recovery);
        }
        assert_eq!(logout_notice(false, &unverified, None, true), None);
        let kept = status(DeviceVerification::Verified, RecoveryStatus::Enabled);
        assert_eq!(logout_notice(true, &kept, None, true), None);
    }

    #[test]
    fn a_failed_logout_says_what_removing_anyway_leaves_behind() {
        let text = logout_failure("offline");
        assert!(text.starts_with("The server could not end this session (offline)."));
        assert!(text.contains("stays signed in on the server"));
    }
}
