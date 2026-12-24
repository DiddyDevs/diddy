//! The sign-in form: what is missing and what a failure means. The words are
//! those of the desktop sign-in (`diddy-ui/src/views/auth.rs`).

use super::homeserver;

/// Where a problem is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Server,
    Username,
    Password,
    /// Under the form, above the button.
    Form,
}

/// Something wrong with the form, in plain words, and where to say so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub field: Field,
    pub message: String,
}

impl Problem {
    fn new(field: Field, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// What is signed in with. No `Debug`: it holds the password.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub homeserver: String,
    pub username: String,
    pub password: String,
}

/// The request for what is in the fields, or the first field left empty.
pub fn request(server: &str, username: &str, password: &str) -> Result<Request, Problem> {
    let Some(homeserver) = homeserver::normalize(server) else {
        return Err(Problem::new(
            Field::Server,
            diddy_i18n::t!("Enter a homeserver."),
        ));
    };
    if username.trim().is_empty() {
        return Err(Problem::new(
            Field::Username,
            diddy_i18n::t!("Enter your username."),
        ));
    }
    if password.is_empty() {
        return Err(Problem::new(
            Field::Password,
            diddy_i18n::t!("Enter your password."),
        ));
    }
    Ok(Request {
        homeserver,
        username: username.trim().to_owned(),
        password: password.to_owned(),
    })
}

/// What a failed sign-in to `server` means, from the SDK's error text. In the
/// browser a server that cannot be reached, a refused cross-origin request and
/// a blocked plain-HTTP request all read alike.
pub fn problem(error: &str, server: &str) -> Problem {
    let server = homeserver::label(server);
    if error.contains("M_USER_DEACTIVATED") {
        Problem::new(
            Field::Username,
            diddy_i18n::t!("This account is deactivated. Ask the server’s administrator."),
        )
    } else if error.contains("M_FORBIDDEN") {
        Problem::new(
            Field::Password,
            diddy_i18n::t!("Wrong username or password. Try again or reset your password."),
        )
    } else if error.contains("M_LIMIT_EXCEEDED") {
        Problem::new(
            Field::Form,
            diddy_i18n::t!("Too many attempts. Wait a moment, then try again."),
        )
    } else if error.contains("homeserver not found") {
        Problem::new(
            Field::Server,
            diddy_i18n::t!(
                "No Matrix server found at {{server}}. Check the spelling, for example matrix.org.",
                server = server
            ),
        )
    } else if error.contains("error sending request") {
        Problem::new(
            Field::Server,
            diddy_i18n::t!(
                "Diddy can’t reach the server. Check your internet connection and try again."
            ),
        )
    } else {
        Problem::new(Field::Form, error.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field_of(server: &str, username: &str, password: &str) -> Option<Field> {
        request(server, username, password)
            .err()
            .map(|problem| problem.field)
    }

    #[test]
    fn the_first_empty_field_is_named() {
        assert_eq!(field_of(" ", "", ""), Some(Field::Server));
        assert_eq!(field_of("a", " ", ""), Some(Field::Username));
        assert_eq!(field_of("a", "b", ""), Some(Field::Password));
        assert_eq!(field_of("a", "b", "c"), None);
    }

    #[test]
    fn the_request_is_trimmed_but_the_password_is_as_typed() {
        let request = request(" x.org/ ", " ava ", " p w ").ok();
        let request = request.map(|r| (r.homeserver, r.username, r.password));
        assert_eq!(
            request,
            Some(("x.org".into(), "ava".into(), " p w ".into()))
        );
    }

    #[test]
    fn failures_are_said_where_they_belong() {
        let refused = problem(
            "the server returned an error: [403 / M_FORBIDDEN] Invalid username or password",
            "example.org",
        );
        assert_eq!(refused.field, Field::Password);
        assert!(refused.message.starts_with("Wrong username or password."));
        assert_eq!(
            problem("[403 / M_USER_DEACTIVATED]", "a").field,
            Field::Username
        );
        let missing = problem("homeserver not found: nope", "https://exmaple.org/");
        assert_eq!(missing.field, Field::Server);
        assert!(missing.message.contains("at exmaple.org."));
        assert_eq!(
            problem("error sending request for url (x)", "a").field,
            Field::Server
        );
        assert_eq!(problem("boom", "a").message, "boom");
    }
}
