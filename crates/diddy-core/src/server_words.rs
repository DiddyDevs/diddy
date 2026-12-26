//! What a homeserver said about a request it refused, without the wrapping of
//! the SDK ("the server returned an error: [403 / M_FORBIDDEN] …").

use matrix_sdk::ruma::api::error::{Error as ApiError, ErrorBody};
use matrix_sdk::{Error, HttpError};

/// The server's own words in `error`, if it is a refusal that has any.
pub fn server_words(error: &anyhow::Error) -> Option<String> {
    let refusal = error.chain().find_map(|cause| {
        let sdk = cause.downcast_ref::<Error>();
        sdk.and_then(Error::as_client_api_error).or_else(|| {
            let http = cause.downcast_ref::<HttpError>();
            http.and_then(HttpError::as_client_api_error)
        })
    })?;
    message(refusal)
}

fn message(refusal: &ApiError) -> Option<String> {
    let ErrorBody::Standard(body) = &refusal.body else {
        return None;
    };
    let words = body.message.trim();
    (!words.is_empty()).then(|| words.to_owned())
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use matrix_sdk::reqwest::StatusCode;
    use matrix_sdk::ruma::api::client::uiaa::UiaaResponse;
    use matrix_sdk::ruma::api::error::{ErrorKind, FromHttpResponseError, StandardErrorBody};

    use super::*;

    fn refusal(words: &str) -> HttpError {
        let body = StandardErrorBody::new(ErrorKind::Forbidden, words.to_owned());
        let error = ApiError::new(StatusCode::FORBIDDEN, ErrorBody::Standard(body));
        HttpError::Api(Box::new(FromHttpResponseError::Server(
            UiaaResponse::MatrixError(error),
        )))
    }

    #[test]
    fn a_refusal_is_told_in_the_words_of_the_server() {
        let plain = anyhow::Error::from(refusal(" You may not. "));
        assert_eq!(server_words(&plain).as_deref(), Some("You may not."));

        let wrapped = Err::<(), _>(Error::from(refusal("You may not.")))
            .context("could not pin the message")
            .unwrap_err();
        assert_eq!(server_words(&wrapped).as_deref(), Some("You may not."));
    }

    #[test]
    fn an_error_without_words_of_the_server_has_none() {
        assert_eq!(server_words(&anyhow::Error::from(refusal(" "))), None);
        assert_eq!(server_words(&anyhow::anyhow!("no connection")), None);
    }
}
