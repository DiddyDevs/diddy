//! Posts every event to the addresses of `diddy serve --webhook`, one after another.

use std::time::Duration;

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::Sha256;
use tokio::sync::mpsc;

use crate::events::Event;
use crate::failure::Outcome;

/// How long the other side may take.
const TIMEOUT: Duration = Duration::from_secs(15);
/// How often an event is tried, with longer and longer pauses: half an hour in all.
const TRIES: u32 = 10;

/// The signature of a body: its HMAC-SHA256 as hex, so that the other side knows who posted it.
pub fn signature(secret: &str, body: &[u8]) -> String {
    // Any length of key will do.
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("a key of any length");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// The pause after a failed try, the first one being 0.
fn pause(tries: u32) -> Duration {
    Duration::from_secs(2_u64.saturating_pow(tries + 1).min(600))
}

/// Whether it makes sense to post the same again after this answer.
fn may_pass(status: u16) -> bool {
    status >= 500 || matches!(status, 408 | 425 | 429)
}

/// Posts until there are no more events.
pub async fn post(url: String, secret: Option<String>, mut events: mpsc::Receiver<Outcome<Event>>) {
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build();
    let client = match client {
        Ok(client) => client,
        Err(err) => {
            tracing::error!("webhooks do not work here: {err}");
            return;
        }
    };
    while let Some(event) = events.recv().await {
        let event = match event {
            Ok(event) => event,
            Err(err) => {
                tracing::error!("no more events for the webhook: {err}");
                return;
            }
        };
        let body = serde_json::to_vec(&event).unwrap_or_default();
        for tries in 0..TRIES {
            let mut request = client
                .post(&url)
                .header("content-type", "application/json")
                .header("x-diddy-event", event.cursor.as_str())
                .body(body.clone());
            if let Some(secret) = &secret {
                request = request.header("x-diddy-signature", signature(secret, &body));
            }
            // The address may have a token in it, so it stays out of the log.
            let why = match request.send().await {
                Ok(answer) if answer.status().is_success() => break,
                Ok(answer) if !may_pass(answer.status().as_u16()) => {
                    tracing::warn!("a webhook refused an event: {}", answer.status());
                    break;
                }
                Ok(answer) => answer.status().to_string(),
                Err(err) => err.without_url().to_string(),
            };
            if tries + 1 == TRIES {
                tracing::error!("a webhook does not take an event, it is given up: {why}");
            } else {
                tracing::warn!("a webhook does not answer, it is tried again: {why}");
                tokio::time::sleep(pause(tries)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_is_the_one_others_compute() {
        // printf 'hello' | openssl dgst -sha256 -hmac secret
        assert_eq!(
            signature("secret", b"hello"),
            "sha256=88aab3ede8d3adf94d26ab90d3bafd4a2083070c3bcce9c014ee04a443847c0b"
        );
    }

    #[test]
    fn it_is_tried_again_only_if_that_can_help() {
        assert!(may_pass(503) && may_pass(429));
        assert!(!may_pass(404) && !may_pass(301));
        assert!(pause(0) < pause(3) && pause(40) == Duration::from_secs(600));
    }
}
