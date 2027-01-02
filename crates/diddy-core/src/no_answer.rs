//! What is said of a request that got no answer. The SDK's own text is the
//! whole URL of the request, with the server and the ids of rooms and people in
//! it, and then what the socket said. While the homeserver is down, the web
//! server in front of it may answer with a page of its own; the SDK calls that
//! "[502] <non-json bytes>". Once the server has ended the session, every request
//! gets "[401 / M_UNKNOWN_TOKEN]" and the server's English for it.

use anyhow::{Error, anyhow};

/// How `reqwest` begins every error of a request that was not answered.
const NOT_ANSWERED: &str = "error sending request";
/// How the SDK begins every answer that says no.
const ANSWERED: &str = "the server returned an error: [";
/// What it says of an answer that is no JSON, after the status.
const A_PAGE: &str = "] <non-json bytes>";
/// What a homeserver answers once it has ended the session.
const EXPIRED: &str = "the server returned an error: [401 / M_UNKNOWN_TOKEN]";
/// What `reqwest` puts between any error and its URL.
const URL: &str = " for url (";

/// `err` as the user may read it. Its own words go to the log.
pub(crate) fn worded(err: Error) -> Error {
    let own = format!("{err:#}");
    match in_words(&own) {
        Some(words) => {
            tracing::warn!("a request failed: {own}");
            anyhow!(words)
        }
        None => err,
    }
}

/// The text of [`worded`], for an error that is kept and not handed on.
pub(crate) fn text(err: &Error) -> String {
    in_the_words_of_diddy(&format!("{err:#}"))
}

/// The same for an error of which only the text is left.
pub(crate) fn in_the_words_of_diddy(own: &str) -> String {
    in_words(own).unwrap_or_else(|| own.to_owned())
}

/// `None` for an error that is not about a request.
fn in_words(own: &str) -> Option<String> {
    let (what, why) = if let Some((before, _)) = own.split_once(NOT_ANSWERED) {
        let why = diddy_i18n::t!(
            "Diddy can’t reach the server. Check your internet connection and try again."
        );
        (before, why)
    } else if let Some(before) = before_a_gateway(own) {
        let why = diddy_i18n::t!("The server is not available right now. Try again in a moment.");
        (before, why)
    } else if let Some((before, _)) = own.split_once(EXPIRED) {
        let why = diddy_i18n::t!("Your session has expired. Sign out and sign in again.");
        (before, why)
    } else {
        let (before, after) = own.split_once(URL)?;
        let (_, after) = after.split_once(')')?;
        return Some(format!("{before}{after}"));
    };
    let what = what.trim_end().trim_end_matches(':');
    Some(if what.is_empty() {
        why.to_owned()
    } else if what.ends_with(['.', '!', '?', '。']) {
        format!("{what} {why}")
    } else {
        format!("{what}: {why}")
    })
}

/// What stands before the answer of a web server that did not get one from the
/// homeserver: a status of the 500s with a page. The homeserver says what is
/// wrong as JSON, also when it did not get an answer from another server.
fn before_a_gateway(own: &str) -> Option<&str> {
    let (before, answer) = own.split_once(ANSWERED)?;
    let (status, _) = answer.split_once(A_PAGE)?;
    let of_the_server = status.len() == 3 && status.starts_with('5');
    of_the_server.then_some(before)
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    use super::*;

    const WHY: &str = "Diddy can’t reach the server. Check your internet connection and try again.";

    /// The real error, so that this fails should its wording ever change.
    #[cfg(not(target_family = "wasm"))]
    #[allow(clippy::disallowed_methods)]
    #[tokio::test]
    async fn a_request_without_an_answer_says_so_and_no_url() {
        let refused = || async {
            let err =
                reqwest::get("http://127.0.0.1:1/_matrix/client/v3/rooms/!secret:example.org");
            err.await.unwrap_err()
        };
        let own = refused().await.to_string();
        assert!(own.contains("!secret:example.org"), "{own}");
        assert_eq!(worded(refused().await.into()).to_string(), WHY);
        let leaving = Err::<(), _>(refused().await).context("Could not leave the room.");
        let leaving = leaving.unwrap_err();
        assert_eq!(text(&leaving), format!("Could not leave the room. {WHY}"));
        assert_eq!(
            format!("{:#}", worded(leaving)),
            format!("Could not leave the room. {WHY}")
        );
    }

    const DOWN: &str = "The server is not available right now. Try again in a moment.";

    /// The real error here too: nginx and Caddy answer like this while the
    /// homeserver restarts.
    #[tokio::test]
    async fn a_page_instead_of_an_answer_says_that_the_server_is_down() {
        use matrix_sdk::test_utils::wiremock::matchers::any;
        use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate};

        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let page = "<html><h1>502 Bad Gateway</h1></html>";
        Mock::given(any())
            .respond_with(ResponseTemplate::new(502).set_body_string(page))
            .with_priority(1)
            .mount(server.server())
            .await;
        let leaving = client.whoami().await.context("Could not leave the room.");
        let leaving = leaving.unwrap_err();
        assert!(format!("{leaving:#}").contains(A_PAGE), "{leaving:#}");
        assert_eq!(text(&leaving), format!("Could not leave the room. {DOWN}"));
        assert_eq!(
            worded(leaving).to_string(),
            format!("Could not leave the room. {DOWN}")
        );
    }

    #[tokio::test]
    async fn an_ended_session_says_so_whatever_was_tried() {
        use matrix_sdk::test_utils::wiremock::matchers::any;
        use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate};

        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let ended = serde_json::json!({
            "errcode": "M_UNKNOWN_TOKEN",
            "error": "Invalid access token passed.",
            "soft_logout": false,
        });
        Mock::given(any())
            .respond_with(ResponseTemplate::new(401).set_body_json(ended))
            .with_priority(1)
            .mount(server.server())
            .await;
        let err = client.whoami().await.unwrap_err();
        assert_eq!(
            text(&err.into()),
            "Your session has expired. Sign out and sign in again."
        );
    }

    #[test]
    fn what_the_homeserver_says_stays() {
        for own in [
            // About another server.
            "the server returned an error: [502 / M_UNKNOWN] Failed to join via any server",
            "the server returned an error: [500] {}",
            // The file is too large for the web server, which has its own words.
            "the server returned an error: [413] <non-json bytes>",
        ] {
            assert_eq!(in_words(own), None, "{own}");
        }
    }

    #[test]
    fn what_was_tried_stays() {
        assert_eq!(
            in_words("homeserver not found: error sending request for url (https://a/b)").unwrap(),
            format!("homeserver not found: {WHY}")
        );
    }

    #[test]
    fn an_answer_that_cannot_be_read_loses_its_url_alone() {
        assert_eq!(
            in_words("error decoding response body for url (https://a/b): expected value").unwrap(),
            "error decoding response body: expected value"
        );
    }

    #[derive(Debug)]
    struct Full;

    impl std::fmt::Display for Full {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("no room for more")
        }
    }

    impl std::error::Error for Full {}

    #[test]
    fn every_other_error_stays_what_it_is() {
        let err = worded(Error::new(Full).context("Could not save."));
        assert_eq!(format!("{err:#}"), "Could not save.: no room for more");
        assert!(err.downcast_ref::<Full>().is_some());
    }
}
