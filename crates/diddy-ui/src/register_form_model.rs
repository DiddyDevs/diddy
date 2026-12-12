//! What the sign-up form asks for and when it may be sent. The rules are
//! plain functions so they are tested without a homeserver;
//! `views/register.rs` only draws them.

use diddy_core::RegistrationForm;

/// What the person typed and ticked.
pub struct FormInput<'a> {
    pub homeserver: &'a str,
    pub password: &'a str,
    pub confirmation: &'a str,
    pub token: &'a str,
    pub accepted_terms: bool,
}

/// Why the form cannot be sent yet, in the order the fields are laid out. The
/// username has its own, earlier message (see `normalize_registration_username`).
pub fn form_problem(form: &RegistrationForm, input: &FormInput) -> Option<&'static str> {
    if input.homeserver.trim().is_empty()
        || input.password.is_empty()
        || input.confirmation.is_empty()
    {
        return Some("Please fill in all fields.");
    }
    if input.password != input.confirmation {
        return Some("The passwords do not match.");
    }
    if form.token && input.token.trim().is_empty() {
        return Some("Enter the registration token.");
    }
    if !form.terms.is_empty() && !input.accepted_terms {
        return Some("Accept the server Terms and Conditions to continue.");
    }
    None
}

/// What happens in the browser after the form is sent, said before so it does
/// not come as a surprise. CAPTCHA and email checks cannot be answered here.
pub fn browser_notice(form: &RegistrationForm) -> Option<&'static str> {
    match (form.captcha, form.email) {
        (true, true) => Some(
            "You will solve a CAPTCHA and verify your email address in the browser after this.",
        ),
        (true, false) => Some("You will solve a CAPTCHA in the browser after this."),
        (false, true) => Some("You will verify your email address in the browser after this."),
        (false, false) => None,
    }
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
            Some("Please fill in all fields.")
        );
        let mut other = input();
        other.confirmation = "hunter3";
        assert_eq!(
            form_problem(&form, &other),
            Some("The passwords do not match.")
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
            Some("Enter the registration token.")
        );
        let mut typed = input();
        typed.token = "  ";
        assert_eq!(
            form_problem(&form, &typed),
            Some("Enter the registration token.")
        );
        typed.token = "abc";
        assert_eq!(
            form_problem(&form, &typed),
            Some("Accept the server Terms and Conditions to continue.")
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
        form.captcha = true;
        assert!(browser_notice(&form).unwrap().contains("CAPTCHA in the"));
        form.email = true;
        assert!(browser_notice(&form).unwrap().contains("and verify"));
        form.captcha = false;
        assert!(browser_notice(&form).unwrap().contains("email address"));
    }
}
