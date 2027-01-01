//! Verifying the person on the card: what the card knows about it, the notice
//! about an identity that changed, and the dialogs that ask before anything is
//! sent or taken back.

use diddy_core::{AskPerson, DeviceVerification, PersonTrust};
use gpui::prelude::*;
use gpui::{Action as _, AnyElement, Context, SharedString, Window, div, px};

use super::dialogs::{CardDialog, notice_box, notice_title};
use super::{ProfileCard, ProfileCardEvent};
use crate::components::{Button, Modal, Spinner, h_flex, v_flex};
use crate::profile_card_model::verification_open;
use crate::theme::{Theme, font_size, fs};
use crate::views::VerifySession;
use crate::views::settings::OpenDevicesSettings;

impl ProfileCard {
    /// Reads whether the person is verified; a newer read drops an older one.
    /// Without an answer the card says nothing about it.
    pub(super) fn load_verification(&mut self, cx: &mut Context<Self>) {
        let task = self
            .state
            .read(cx)
            .core()
            .person_verification(self.user.id.clone());
        self.verification_read = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(verification) => this.verification = Some(verification),
                    Err(err) => tracing::debug!("no verification facts: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Reads again once a verification with the person is over.
    pub(super) fn follow_verification(&mut self, cx: &mut Context<Self>) {
        let open = self.flow_with_person(cx);
        if self.flow_open && !open {
            self.load_verification(cx);
        }
        self.flow_open = open;
    }

    /// Whether a verification with the person is under way, which another one
    /// waits for.
    pub(super) fn flow_with_person(&self, cx: &Context<Self>) -> bool {
        verification_open(&self.state.read(cx).verifications, &self.user.id)
    }

    pub(super) fn trust(&self) -> Option<PersonTrust> {
        self.verification.map(|verification| verification.trust)
    }

    /// "Verify…" and "Verify Again": says what it is for before anything is
    /// sent.
    pub(super) fn open_verify_person(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = Some(CardDialog::Verify {
            busy: false,
            error: None,
        });
        self.focus.focus(window, cx);
        // Whether they can be asked may have changed since the card opened.
        self.load_verification(cx);
        cx.notify();
    }

    fn open_unverify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = Some(CardDialog::Unverify {
            busy: false,
            error: None,
        });
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn send_verification_request(&mut self, cx: &mut Context<Self>) {
        let Some(CardDialog::Verify { busy, error }) = &mut self.dialog else {
            return;
        };
        if *busy {
            return;
        }
        *busy = true;
        *error = None;
        let task = self
            .state
            .read(cx)
            .core()
            .request_person_verification(self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    // The verification dialog takes over, as for a request
                    // that comes in.
                    Ok(()) => {
                        this.dialog = None;
                        cx.emit(ProfileCardEvent::Close);
                    }
                    Err(err) => {
                        let text: SharedString = format!("{err:#}").into();
                        match &mut this.dialog {
                            Some(CardDialog::Verify { busy, error }) => {
                                *busy = false;
                                *error = Some(text);
                            }
                            _ => this.error = Some(text),
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn remove_verification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(CardDialog::Unverify { busy, error }) = &mut self.dialog else {
            return;
        };
        if *busy {
            return;
        }
        *busy = true;
        *error = None;
        let task = self
            .state
            .read(cx)
            .core()
            .withdraw_person_verification(self.user.id.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        if matches!(this.dialog, Some(CardDialog::Unverify { .. })) {
                            this.close_dialog(window, cx);
                        }
                        this.load_verification(cx);
                    }
                    Err(err) => {
                        let text: SharedString = format!("{err:#}").into();
                        match &mut this.dialog {
                            Some(CardDialog::Unverify { busy, error }) => {
                                *busy = false;
                                *error = Some(text);
                            }
                            _ => this.error = Some(text),
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Leads to where this session gets verified: by another one, or in the
    /// settings if it is verified and only lacks the key that signs people.
    fn verify_own_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let verified = self.state.read(cx).encryption.device == DeviceVerification::Verified;
        let action = if verified {
            OpenDevicesSettings.boxed_clone()
        } else {
            VerifySession.boxed_clone()
        };
        // While the card is still there to be dispatched from.
        window.dispatch_action(action, cx);
        self.dialog = None;
        cx.emit(ProfileCardEvent::Close);
    }

    /// The red notice about somebody whose verification does not hold any more.
    pub(super) fn identity_notice(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.trust() != Some(PersonTrust::Changed) {
            return None;
        }
        let name = self.display_name(cx);
        let again = Button::new("profile-verify-again", diddy_i18n::t!("Verify Again"))
            .primary()
            .disabled(self.flow_with_person(cx))
            .on_click(cx.listener(|this, _, window, cx| this.open_verify_person(window, cx)));
        let remove = Button::new("profile-unverify", diddy_i18n::t!("Remove Verification…"))
            .secondary()
            .on_click(cx.listener(|this, _, window, cx| this.open_unverify(window, cx)));
        Some(
            notice_box(false, theme)
                .child(notice_title(diddy_i18n::t!("Identity changed"), None))
                .child(div().text_size(fs(font_size::CAPTION)).child(diddy_i18n::t!(
                    "{{name}} is not verified any more. They may have a new identity, or you may have reset yours. If neither of you did, someone may be pretending to be them.",
                    name = name
                )))
                .child(v_flex().gap_1().child(again).child(remove))
                .into_any_element(),
        )
    }

    /// What "Verify…" says: what can be done about it from here.
    pub(super) fn verify_dialog(
        &self,
        busy: bool,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> Modal {
        let name = self.display_name(cx);
        let cancel = Button::new("profile-dialog-cancel", diddy_i18n::t!("Cancel"))
            .secondary()
            .disabled(busy)
            .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)));
        let modal = Modal::new(
            "profile-verify",
            diddy_i18n::t!("Verify {{name}}", name = name),
        )
        .width(px(400.))
        .error(error);
        match self.verification.map(|verification| verification.ask) {
            Some(AskPerson::Yes) => modal
                // A request leaves with a click, not with a key still held.
                .click_to_confirm()
                .child(div().child(diddy_i18n::t!(
                    "Verifying makes sure that you are talking to {{name}} and that nobody is in between. You compare emojis together, so you both have to be in touch now, on a call or in person. A request goes to your direct chat.",
                    name = name
                )))
                .footer(cancel)
                .footer(
                    Button::new("profile-dialog-confirm", diddy_i18n::t!("Send Request"))
                        .primary()
                        .loading(busy)
                        .disabled(self.flow_with_person(cx))
                        .on_click(cx.listener(|this, _, _, cx| this.send_verification_request(cx))),
                ),
            Some(AskPerson::VerifyYourselfFirst) => modal
                .child(div().child(diddy_i18n::t!(
                    "Verify this session first. Only a verified session can vouch for somebody else."
                )))
                .footer(cancel)
                .footer(
                    Button::new("profile-dialog-confirm", diddy_i18n::t!("Verify this session"))
                        .primary()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.verify_own_session(window, cx)),
                        ),
                ),
            Some(AskPerson::NoChat) => modal
                .child(div().child(diddy_i18n::t!(
                    "Start a chat with them first. They have to join it."
                )))
                .footer(cancel)
                .footer(
                    Button::new("profile-dialog-confirm", diddy_i18n::t!("Message"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            this.message(cx);
                        })),
                ),
            None => modal
                .child(h_flex().justify_center().child(Spinner::new()))
                .footer(cancel),
        }
    }

    /// "Remove Verification…", which asks first.
    pub(super) fn unverify_dialog(
        &self,
        busy: bool,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> Modal {
        Modal::new(
            "profile-unverify-dialog",
            diddy_i18n::t!("Remove Verification"),
        )
        .width(px(400.))
        .error(error)
        .child(div().child(diddy_i18n::t!(
            "Their messages will no longer be marked. Only do this if you know why their identity changed."
        )))
        .footer(
            Button::new("profile-dialog-cancel", diddy_i18n::t!("Cancel"))
                .secondary()
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))),
        )
        .footer(
            Button::new("profile-dialog-confirm", diddy_i18n::t!("Remove Verification"))
                .danger()
                .loading(busy)
                .on_click(cx.listener(|this, _, window, cx| this.remove_verification(window, cx))),
        )
    }
}
