//! Telling from an error that the server has ended the session.

use matrix_sdk::authentication::oauth::error::{
    BasicErrorResponseType, OAuthError, RequestTokenError,
};
use matrix_sdk::reqwest::StatusCode;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::{HttpError, RefreshTokenError};

/// Whether `error` says that the server does not know the session any more.
///
/// A rejected access token says so only as far as it cannot be renewed. The
/// SDK renews it before it gives up, and when the server refuses that, the
/// request fails with the refusal, in which
/// [`HttpError::client_api_error_kind`] finds no `M_UNKNOWN_TOKEN`. A renewal
/// that merely did not get through says nothing about the session.
pub(crate) fn server_ended_session(error: &HttpError) -> bool {
    match error {
        HttpError::RefreshToken(refresh) => refresh_rejected(refresh),
        HttpError::Cached(inner) => server_ended_session(inner),
        _ => matches!(
            error.client_api_error_kind(),
            Some(ErrorKind::UnknownToken(_))
        ),
    }
}

/// The SDK's `RefreshTokenError::session_rejection`, which it keeps to itself.
fn refresh_rejected(error: &RefreshTokenError) -> bool {
    match error {
        // There is no refresh token, and trying again will not find one.
        RefreshTokenError::RefreshTokenRequired => true,
        RefreshTokenError::MatrixAuth(error) => {
            error
                .as_client_api_error()
                .is_some_and(|error| error.status_code == StatusCode::UNAUTHORIZED)
                && matches!(
                    error.client_api_error_kind(),
                    Some(ErrorKind::UnknownToken(_))
                )
        }
        RefreshTokenError::OAuth(error) => matches!(
            &**error,
            OAuthError::RefreshToken(RequestTokenError::ServerResponse(response))
                if *response.error() == BasicErrorResponseType::InvalidGrant
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use matrix_sdk::authentication::oauth::error::BasicErrorResponse;
    use matrix_sdk::ruma::api::client::uiaa::UiaaResponse;
    use matrix_sdk::ruma::api::error::{
        Error, ErrorBody, FromHttpResponseError, StandardErrorBody, UnknownTokenErrorData,
    };

    use super::*;

    fn answer(status: StatusCode, kind: ErrorKind) -> HttpError {
        let body = ErrorBody::Standard(StandardErrorBody::new(kind, "no".to_owned()));
        let error = UiaaResponse::MatrixError(Error::new(status, body));
        HttpError::Api(Box::new(FromHttpResponseError::Server(error)))
    }

    fn unknown_token() -> HttpError {
        answer(
            StatusCode::UNAUTHORIZED,
            ErrorKind::UnknownToken(UnknownTokenErrorData::new()),
        )
    }

    fn matrix_refresh(error: HttpError) -> HttpError {
        HttpError::RefreshToken(RefreshTokenError::MatrixAuth(Arc::new(error)))
    }

    fn oauth_refresh(response: BasicErrorResponseType) -> HttpError {
        let response = BasicErrorResponse::new(response, None, None);
        let error = OAuthError::RefreshToken(RequestTokenError::ServerResponse(response));
        HttpError::RefreshToken(RefreshTokenError::OAuth(Arc::new(error)))
    }

    #[test]
    fn a_refused_token_or_refresh_ends_the_session() {
        assert!(server_ended_session(&unknown_token()));
        assert!(server_ended_session(&matrix_refresh(unknown_token())));
        assert!(server_ended_session(&HttpError::RefreshToken(
            RefreshTokenError::RefreshTokenRequired
        )));
        assert!(server_ended_session(&oauth_refresh(
            BasicErrorResponseType::InvalidGrant
        )));
        assert!(server_ended_session(&HttpError::Cached(Arc::new(
            matrix_refresh(unknown_token())
        ))));
    }

    #[test]
    fn a_request_that_failed_otherwise_does_not() {
        let server_error = || answer(StatusCode::BAD_GATEWAY, ErrorKind::Unknown);
        assert!(!server_ended_session(&server_error()));
        assert!(!server_ended_session(&matrix_refresh(server_error())));
        // Only a 401 refuses a refresh, as the SDK reads it.
        assert!(!server_ended_session(&matrix_refresh(answer(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorKind::UnknownToken(UnknownTokenErrorData::new()),
        ))));
        assert!(!server_ended_session(&matrix_refresh(answer(
            StatusCode::UNAUTHORIZED,
            ErrorKind::Forbidden
        ))));
        assert!(!server_ended_session(&oauth_refresh(
            BasicErrorResponseType::InvalidRequest
        )));
        let unreachable =
            OAuthError::RefreshToken(RequestTokenError::Other("unreachable".to_owned()));
        assert!(!server_ended_session(&HttpError::RefreshToken(
            RefreshTokenError::OAuth(Arc::new(unreachable))
        )));
    }
}
