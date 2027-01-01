//! What no log gets, wherever it goes. A server that wants the person to prove
//! who they are once more answers with a challenge of user-interactive
//! authentication. That is no error, but the SDK logs it as one, with all of
//! it: the session of the challenge and, with an OAuth issuer, the address that
//! approves it, twice a second for as long as Diddy waits for the approval.

/// Whether a line of the log writes out such a challenge. Every line of the SDK
/// that does, whatever it calls an error, is left out. Its other errors, an
/// ordinary refusal of the server included, stay.
pub fn is_auth_challenge(target: &str, message: &str) -> bool {
    // The name of the type in the debug form of the SDK's errors.
    target.starts_with("matrix_sdk") && message.contains("UiaaInfo {")
}

#[cfg(not(target_family = "wasm"))]
pub use output::HideAuthChallenges;

/// The rule for the outputs of a tracing subscriber. The browser client has
/// none and asks [`is_auth_challenge`] from its console logger.
#[cfg(not(target_family = "wasm"))]
mod output {
    use tracing::field::{Field, Visit};
    use tracing::{Event, Metadata};
    use tracing_subscriber::filter::LevelFilter;
    use tracing_subscriber::layer::{Context, Filter};

    use super::is_auth_challenge;

    /// The filter that every output of a tracing subscriber has, whatever else
    /// it lets through: [`is_auth_challenge`] lines never reach it.
    pub struct HideAuthChallenges;

    struct Search<'a> {
        target: &'a str,
        found: bool,
    }

    impl Visit for Search<'_> {
        fn record_debug(&mut self, _: &Field, value: &dyn std::fmt::Debug) {
            self.found |= is_auth_challenge(self.target, &format!("{value:?}"));
        }
    }

    impl<S> Filter<S> for HideAuthChallenges {
        fn enabled(&self, _: &Metadata<'_>, _: &Context<'_, S>) -> bool {
            true
        }

        // It restricts no level, which leaves the hint of the filter beside it.
        fn max_level_hint(&self) -> Option<LevelFilter> {
            Some(LevelFilter::TRACE)
        }

        fn event_enabled(&self, event: &Event<'_>, _: &Context<'_, S>) -> bool {
            let target = event.metadata().target();
            // Only the SDK's lines are worth writing out twice.
            if !target.starts_with("matrix_sdk") {
                return true;
            }
            let mut search = Search {
                target,
                found: false,
            };
            event.record(&mut search);
            !search.found
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::{Arc, Mutex};

    use matrix_sdk::ruma::api::client::uiaa::{UiaaInfo, UiaaResponse};
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use tracing_subscriber::filter::{FilterExt as _, LevelFilter};
    use tracing_subscriber::fmt::MakeWriter;
    use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};

    use super::*;

    #[test]
    fn a_challenge_as_the_sdk_writes_it_is_one() {
        let mut info = UiaaInfo::new(Vec::new());
        info.session = Some("abc".into());
        let line = format!(
            "Error while sending request: {:?}",
            UiaaResponse::AuthResponse(info)
        );
        assert!(is_auth_challenge("matrix_sdk::http_client", &line));
        assert!(is_auth_challenge("matrix_sdk::encryption", &line));
        assert!(!is_auth_challenge(
            "matrix_sdk::http_client",
            "Error while sending request: Reqwest(operation timed out)"
        ));
        assert!(!is_auth_challenge("diddy_core", &line));
    }

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Buffer {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Buffer {
        type Writer = Buffer;
        fn make_writer(&'a self) -> Buffer {
            self.clone()
        }
    }

    /// With the SDK's own request logging, beside an output without the filter
    /// that shows what is hidden.
    #[tokio::test]
    async fn what_the_sdk_logs_of_a_challenge_reaches_no_output() {
        const SESSION: &str = "oFIJVvtEOCKmRUTYKTYIIPHL";
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        server
            .mock_upload_cross_signing_keys()
            .error_uiaa_password()
            .mount()
            .await;

        let (filtered, everything) = (Buffer::default(), Buffer::default());
        let subscriber = tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(filtered.clone())
                    .with_filter(LevelFilter::INFO.and(HideAuthChallenges)),
            )
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(everything.clone())
                    .with_filter(LevelFilter::INFO),
            );
        let _guard = tracing::subscriber::set_default(subscriber);

        client.encryption().reset_cross_signing().await.unwrap();
        assert!(everything.text().contains(SESSION), "{}", everything.text());
        assert!(!filtered.text().contains(SESSION));
        assert!(!filtered.text().contains("UiaaInfo"));

        // A request the server simply refuses is still told.
        assert!(client.whoami().await.is_err());
        assert!(
            filtered.text().contains("Error while sending request"),
            "{}",
            filtered.text()
        );
    }
}
