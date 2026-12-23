//! What the sign-up form asks for and when it may be sent. The rules are
//! plain functions so they are tested without a homeserver;
//! `views/register.rs` only draws them.

use diddy_core::{EmailField, RegistrationForm, email_problem};

/// Which part of a sign-in form something is wrong with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Server,
    Username,
    Password,
    Confirmation,
    Email,
    Token,
    Terms,
    /// Not one field's fault.
    Form,
}

/// What the person typed and ticked.
pub struct FormInput<'a> {
    pub homeserver: &'a str,
    pub password: &'a str,
    pub confirmation: &'a str,
    pub token: &'a str,
    pub email: &'a str,
    pub accepted_terms: bool,
}

/// Why the form cannot be sent yet and which field says so, in the order the
/// fields are laid out. The username has its own, earlier message (see
/// `normalize_registration_username`).
pub fn form_problem(form: &RegistrationForm, input: &FormInput) -> Option<(Field, &'static str)> {
    if input.homeserver.trim().is_empty() {
        return Some((Field::Server, diddy_i18n::t!("Enter a homeserver.")));
    }
    if input.password.is_empty() {
        return Some((Field::Password, diddy_i18n::t!("Choose a password.")));
    }
    if input.confirmation.is_empty() {
        return Some((
            Field::Confirmation,
            diddy_i18n::t!("Enter the password again."),
        ));
    }
    if input.password != input.confirmation {
        return Some((
            Field::Confirmation,
            diddy_i18n::t!("The passwords do not match."),
        ));
    }
    if form.token && input.token.trim().is_empty() {
        return Some((
            Field::Token,
            diddy_i18n::t!("Enter the registration token."),
        ));
    }
    if let Some(address) = email_to_send(form, input.email) {
        if let Some(problem) = email_problem(&address) {
            return Some((Field::Email, problem));
        }
    } else if form.email == EmailField::Required {
        return Some((Field::Email, diddy_i18n::t!("Enter your email address.")));
    }
    if !form.terms.is_empty() && !input.accepted_terms {
        return Some((
            Field::Terms,
            diddy_i18n::t!("Accept the server Terms and Conditions to continue."),
        ));
    }
    None
}

/// The stages a sign-up goes through, for the "Step 1 of 2" line: the form,
/// then whatever has to be done outside it.
pub fn registration_stages(form: &RegistrationForm, email_typed: bool) -> Vec<Stage> {
    let mut stages = vec![Stage::Account];
    if form.captcha {
        stages.push(Stage::Captcha);
    }
    if form.email == EmailField::Required || (form.email == EmailField::Optional && email_typed) {
        stages.push(Stage::Email);
    }
    stages
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Account,
    Captcha,
    Email,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Account => diddy_i18n::t!("Your account"),
            Self::Captcha => diddy_i18n::t!("CAPTCHA"),
            Self::Email => diddy_i18n::t!("Verify your email"),
        }
    }
}

/// The address to verify: what was typed into the email field, if the form
/// has one and it is not blank.
pub fn email_to_send(form: &RegistrationForm, email: &str) -> Option<String> {
    let email = email.trim();
    (form.email != EmailField::None && !email.is_empty()).then(|| email.to_owned())
}

/// What happens in the browser after the form is sent, said before so it does
/// not come as a surprise. A CAPTCHA cannot be solved here; the email address
/// is verified in the app (#598).
pub fn browser_notice(form: &RegistrationForm) -> Option<&'static str> {
    form.captcha.then_some(diddy_i18n::t!(
        "You will solve a CAPTCHA in the browser after this."
    ))
}

/// The text of the step that waits for the mail link, as in the previous
/// client.
pub fn email_sent_message(address: &str) -> String {
    diddy_i18n::t!(
        "Please check your email \"{{address}}\" and validate before continuing further.",
        address = address
    )
}

#[cfg(test)]
mod tests {
    use diddy_core::RegistrationPolicy;

    use super::*;

    fn input() -> FormInput<'static> {
        FormInput {
            homeserver: "example.org",
            password: "hunter2",
            confirmation: "hunter2",
            token: "",
            email: "",
            accepted_terms: false,
        }
    }

    fn terms() -> Vec<RegistrationPolicy> {
        vec![RegistrationPolicy {
            name: "Privacy Policy".into(),
            url: "https://example.org/privacy".into(),
        }]
    }

    #[test]
    fn an_open_server_needs_only_the_account_details() {
        let form = RegistrationForm::default();
        assert_eq!(form_problem(&form, &input()), None);
        let mut empty = input();
        empty.confirmation = "";
        assert_eq!(
            form_problem(&form, &empty),
            Some((Field::Confirmation, "Enter the password again."))
        );
        let mut other = input();
        other.confirmation = "hunter3";
        assert_eq!(
            form_problem(&form, &other),
            Some((Field::Confirmation, "The passwords do not match."))
        );
    }

    #[test]
    fn token_and_terms_are_only_asked_for_when_the_server_wants_them() {
        let form = RegistrationForm {
            token: true,
            terms: terms(),
            ..Default::default()
        };
        assert_eq!(
            form_problem(&form, &input()),
            Some((Field::Token, "Enter the registration token."))
        );
        let mut typed = input();
        typed.token = "  ";
        assert_eq!(
            form_problem(&form, &typed),
            Some((Field::Token, "Enter the registration token."))
        );
        typed.token = "abc";
        assert_eq!(
            form_problem(&form, &typed),
            Some((
                Field::Terms,
                "Accept the server Terms and Conditions to continue."
            ))
        );
        typed.accepted_terms = true;
        assert_eq!(form_problem(&form, &typed), None);
        // A token typed for a server that wants none is ignored, not an error.
        let mut stray = input();
        stray.token = "abc";
        assert_eq!(form_problem(&RegistrationForm::default(), &stray), None);
    }

    #[test]
    fn the_browser_steps_are_announced() {
        let mut form = RegistrationForm::default();
        assert_eq!(browser_notice(&form), None);
        // The address is verified in the app, so it is not announced.
        form.email = EmailField::Required;
        assert_eq!(browser_notice(&form), None);
        form.captcha = true;
        assert_eq!(
            browser_notice(&form),
            Some("You will solve a CAPTCHA in the browser after this.")
        );
    }

    #[test]
    fn an_optional_address_is_sent_only_when_typed() {
        let form = RegistrationForm {
            email: EmailField::Optional,
            ..Default::default()
        };
        assert_eq!(form_problem(&form, &input()), None);
        assert_eq!(email_to_send(&form, "   "), None);
        assert_eq!(
            email_to_send(&form, " alice@example.org "),
            Some("alice@example.org".into())
        );
        let mut typed = input();
        typed.email = "alice";
        assert_eq!(
            form_problem(&form, &typed),
            Some((Field::Email, "Enter a valid email address."))
        );
        typed.email = "alice@example.org";
        assert_eq!(form_problem(&form, &typed), None);
        // A server without an email stage gets no address.
        assert_eq!(
            email_to_send(&RegistrationForm::default(), "alice@example.org"),
            None
        );
    }

    #[test]
    fn a_required_address_must_be_typed() {
        let form = RegistrationForm {
            token: true,
            email: EmailField::Required,
            terms: terms(),
            ..Default::default()
        };
        let mut typed = input();
        typed.token = "abc";
        // In the order of the fields: token, email, terms.
        assert_eq!(
            form_problem(&form, &typed),
            Some((Field::Email, "Enter your email address."))
        );
        typed.email = "alice@example.org";
        assert_eq!(
            form_problem(&form, &typed),
            Some((
                Field::Terms,
                "Accept the server Terms and Conditions to continue."
            ))
        );
    }

    #[test]
    fn the_waiting_step_names_the_address() {
        assert_eq!(
            email_sent_message("alice@example.org"),
            "Please check your email \"alice@example.org\" and validate before continuing further."
        );
    }

    #[test]
    fn the_stages_follow_what_the_server_asks() {
        let mut form = RegistrationForm::default();
        assert_eq!(registration_stages(&form, false), [Stage::Account]);
        form.email = EmailField::Optional;
        assert_eq!(registration_stages(&form, false), [Stage::Account]);
        assert_eq!(
            registration_stages(&form, true),
            [Stage::Account, Stage::Email]
        );
        form.email = EmailField::Required;
        form.captcha = true;
        assert_eq!(
            registration_stages(&form, false),
            [Stage::Account, Stage::Captcha, Stage::Email]
        );
    }
}
