//! What is said of a request that got no answer. The SDK's own text is the
//! whole URL of the request, with the server and the ids of rooms and people in
//! it, and then what the socket said.

use anyhow::{Error, anyhow};

/// How `reqwest` begins every error of a request that was not answered.
const NOT_ANSWERED: &str = "error sending request";
/// What it puts between any error and its URL.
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
    let own = format!("{err:#}");
    in_words(&own).unwrap_or(own)
}

/// `None` for an error that is not about a request.
fn in_words(own: &str) -> Option<String> {
    let Some((before, _)) = own.split_once(NOT_ANSWERED) else {
        let (before, after) = own.split_once(URL)?;
        let (_, after) = after.split_once(')')?;
        return Some(format!("{before}{after}"));
    };
    let why = diddy_i18n::t!(
        "Diddy can’t reach the server. Check your internet connection and try again."
    );
    let what = before.trim_end().trim_end_matches(':');
    Some(if what.is_empty() {
        why.to_owned()
    } else if what.ends_with(['.', '!', '?', '。']) {
        format!("{what} {why}")
    } else {
        format!("{what}: {why}")
    })
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    use super::*;

    const WHY: &str = "Diddy can’t reach the server. Check your internet connection and try again.";

    /// The real error, so that this fails should its wording ever change.
    #[cfg(not(target_family = "wasm"))]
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
