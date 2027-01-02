//! A stateless Matrix HTTP push gateway for the browser client, run as
//! `diddy-browser-server --push-gateway`. It tells a browser's push service that something
//! happened: no Matrix access token, notification text, account, room or event identifier
//! is sent there.
//!
//! `GET /push/config` answers with the public key browsers subscribe with, and
//! `POST /_matrix/push/v1/notify` takes a homeserver's notification.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64;
use bytes::Bytes;
use futures_util::{StreamExt as _, stream};
use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use hyper::body::Body;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::Generate as _;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use web_push_native::WebPushBuilder;

/// The app ID the browser client registers its pusher with.
const APP_ID: &str = "zip.diddy.web";
/// All a push service gets to carry: the client's service worker words the notification.
const PAYLOAD: &str = "activity";
/// How long a push service keeps a push for a browser that is not running.
const TTL: Duration = Duration::from_secs(300);
/// How long the signature of a request is good for; push services take at most a day.
const SIGNATURE_LIFE: Duration = Duration::from_secs(12 * 60 * 60);
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 65_536;
const MAX_DEVICES: usize = 32;
const SENDS_PER_REQUEST: usize = 4;
const MAX_REQUESTS: usize = 16;

/// Where to push, and what to encrypt for.
#[derive(Debug)]
struct Subscription {
    endpoint: reqwest::Url,
    public: p256::PublicKey,
    auth: [u8; 16],
}

/// Whether `url` is one of the push services of the browsers. A homeserver's user chooses
/// this address, so nothing else is ever asked.
fn is_push_service(url: &reqwest::Url) -> bool {
    let plain = url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= 4096;
    let path = url.path();
    plain
        && match url.host_str() {
            Some("fcm.googleapis.com") => path.starts_with("/fcm/send/"),
            Some("updates.push.services.mozilla.com") => path.starts_with("/wpush/"),
            Some("web.push.apple.com") => true,
            Some(host) if host.ends_with(".notify.windows.com") => path.starts_with("/w/"),
            _ => false,
        }
}

/// The subscription of a device of a notification, when it is one of the browser client's.
fn subscription(device: &Value) -> Option<Subscription> {
    if device.get("app_id")?.as_str()? != APP_ID {
        return None;
    }
    device.get("pushkey")?.as_str()?;
    let subscription = device.pointer("/data/subscription")?;
    let endpoint = reqwest::Url::parse(subscription.get("endpoint")?.as_str()?).ok()?;
    if !is_push_service(&endpoint) {
        return None;
    }
    let key = |name: &str| {
        BASE64
            .decode(subscription.get("keys")?.get(name)?.as_str()?)
            .ok()
    };
    Some(Subscription {
        endpoint,
        public: p256::PublicKey::from_sec1_bytes(&key("p256dh")?).ok()?,
        auth: key("auth")?.try_into().ok()?,
    })
}

/// What a push service did with a push.
#[derive(Debug)]
enum Delivery {
    Sent,
    /// The subscription is over.
    Gone,
}

/// Pushes to the devices of a notification and returns the push keys the homeserver should
/// forget. Fails when a push service does, so that the homeserver tries again.
async fn notify<Sending>(
    notification: &Value,
    devices: &[Value],
    send: impl Fn(Subscription) -> Sending,
) -> anyhow::Result<Vec<String>>
where
    Sending: Future<Output = anyhow::Result<Delivery>>,
{
    let mut rejected = Vec::new();
    // Homeservers also push new unread counts, e.g. after reading on another device. Those
    // name no event and are no activity.
    let event = notification.get("event_id").and_then(Value::as_str);
    if event.is_none_or(str::is_empty) {
        return Ok(rejected);
    }
    // Overlap slow sends while keeping rejected keys in the homeserver's order.
    let deliveries = (0..devices.len()).map(|index| {
        let sending = subscription(&devices[index]).map(&send);
        async move {
            let result = match sending {
                Some(sending) => sending.await,
                None => Ok(Delivery::Gone),
            };
            (index, result)
        }
    });
    let mut deliveries = stream::iter(deliveries).buffered(SENDS_PER_REQUEST);
    let mut failures = Vec::new();
    while let Some((index, result)) = deliveries.next().await {
        let key = devices[index].get("pushkey").and_then(Value::as_str);
        match (key, result) {
            (Some(key), Ok(Delivery::Gone)) => rejected.push(key.to_owned()),
            (_, Err(error)) => failures.push(format!("{error:#}")),
            _ => {}
        }
    }
    // A retry covers the whole notification. Finish every send before requesting it.
    ensure!(failures.is_empty(), "{}", failures.join("; "));
    Ok(rejected)
}

/// The key pair push services know this gateway by (VAPID, RFC 8292).
struct Vapid {
    key: SigningKey,
    /// The public key as browsers take it.
    public: String,
    /// Where push services reach the operator.
    contact: String,
}

fn public_text(key: &SigningKey) -> String {
    BASE64.encode(key.verifying_key().to_sec1_point(false).as_bytes())
}

impl Vapid {
    fn new(contact: &str, public: &str, private: &str) -> anyhow::Result<Self> {
        ensure!(
            contact.starts_with("mailto:") || contact.starts_with("https:"),
            "VAPID_CONTACT must be a mailto: or https: address"
        );
        let private = BASE64
            .decode(private)
            .context("VAPID_PRIVATE_KEY is not unpadded base64url")?;
        let key = SigningKey::from_slice(&private).context("VAPID_PRIVATE_KEY is not a key")?;
        ensure!(
            public_text(&key) == public,
            "VAPID_PUBLIC_KEY does not belong to VAPID_PRIVATE_KEY"
        );
        Ok(Self {
            key,
            public: public.to_owned(),
            contact: contact.to_owned(),
        })
    }

    /// The `Authorization` of a request to `endpoint`: a token signed for its origin.
    fn authorization(&self, endpoint: &reqwest::Url, now: SystemTime) -> String {
        let since_1970 = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let claims = json!({
            "aud": endpoint.origin().ascii_serialization(),
            "exp": (since_1970 + SIGNATURE_LIFE).as_secs(),
            "sub": self.contact,
        });
        let token = format!(
            "{}.{}",
            BASE64.encode(r#"{"typ":"JWT","alg":"ES256"}"#),
            BASE64.encode(claims.to_string())
        );
        let signature: Signature = self.key.sign(token.as_bytes());
        let signature = BASE64.encode(signature.to_bytes());
        format!("vapid t={token}.{signature}, k={}", self.public)
    }
}

/// The lines of a new key pair, as the gateway's environment takes them.
pub fn new_keys() -> String {
    let key = SigningKey::from(p256::SecretKey::generate());
    format!(
        "VAPID_PUBLIC_KEY={}\nVAPID_PRIVATE_KEY={}",
        public_text(&key),
        BASE64.encode(key.to_bytes())
    )
}

pub struct Gateway {
    vapid: Vapid,
    client: reqwest::Client,
    requests: Semaphore,
}

impl Gateway {
    pub fn new(contact: &str, public: &str, private: &str) -> anyhow::Result<Self> {
        Ok(Self {
            vapid: Vapid::new(contact, public, private)?,
            // A redirect could lead anywhere.
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(SEND_TIMEOUT)
                .build()
                .context("cannot make an HTTPS client")?,
            requests: Semaphore::new(MAX_REQUESTS),
        })
    }

    /// The encrypted and signed request that pushes to `to`.
    fn request(
        &self,
        to: &Subscription,
        now: SystemTime,
    ) -> anyhow::Result<hyper::http::Request<Vec<u8>>> {
        let endpoint = to.endpoint.as_str().parse().context("endpoint")?;
        let mut request = WebPushBuilder::new(endpoint, to.public, to.auth)
            .with_valid_duration(TTL)
            .build(PAYLOAD)
            .context("cannot encrypt the push")?;
        let authorization = self.vapid.authorization(&to.endpoint, now);
        request.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&authorization).context("authorization")?,
        );
        Ok(request)
    }

    async fn send(&self, to: Subscription) -> anyhow::Result<Delivery> {
        let request = self.request(&to, SystemTime::now())?;
        // The address itself is what allows pushing to this browser: it is not logged.
        let service = to.endpoint.host_str().unwrap_or_default();
        let response = self
            .client
            .execute(request.try_into()?)
            .await
            .map_err(reqwest::Error::without_url)
            .with_context(|| format!("cannot reach {service}"))?;
        match response.status() {
            status if status.is_success() => Ok(Delivery::Sent),
            StatusCode::NOT_FOUND | StatusCode::GONE => Ok(Delivery::Gone),
            status => bail!("{service} answered {status}"),
        }
    }

    pub async fn respond<B>(&self, request: Request<B>) -> Response<Full<Bytes>>
    where
        B: Body,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let path = request.uri().path();
        match (request.method(), path) {
            (&Method::GET, "/healthz") => answer(StatusCode::OK, "ok".into()),
            (&Method::GET, "/push/config") => answer(
                StatusCode::OK,
                json!({ "publicKey": self.vapid.public }).to_string(),
            ),
            (&Method::POST, "/_matrix/push/v1/notify") => {
                match self.notified(request.into_body()).await {
                    Ok(rejected) => {
                        answer(StatusCode::OK, json!({ "rejected": rejected }).to_string())
                    }
                    Err(status) => answer(status, String::new()),
                }
            }
            _ => answer(StatusCode::NOT_FOUND, String::new()),
        }
    }

    /// Handles the body of a notification; `Err` is the status to refuse it with.
    async fn notified<B>(&self, body: B) -> Result<Vec<String>, StatusCode>
    where
        B: Body,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let _request = self
            .requests
            .try_acquire()
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
        let body = Limited::new(body, MAX_BODY_BYTES).collect();
        let body = tokio::time::timeout(BODY_TIMEOUT, body)
            .await
            .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
            .map_err(|error| {
                if error.is::<LengthLimitError>() {
                    StatusCode::PAYLOAD_TOO_LARGE
                } else {
                    StatusCode::BAD_REQUEST
                }
            })?
            .to_bytes();
        let body: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
        let notification = body.get("notification").ok_or(StatusCode::BAD_REQUEST)?;
        let devices = notification
            .get("devices")
            .and_then(Value::as_array)
            .filter(|devices| devices.len() <= MAX_DEVICES)
            .ok_or(StatusCode::BAD_REQUEST)?;
        notify(notification, devices, |to| self.send(to))
            .await
            .map_err(|error| {
                tracing::warn!("cannot push: {error:#}");
                StatusCode::BAD_GATEWAY
            })
    }
}

fn answer(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;

    use p256::ecdsa::VerifyingKey;
    use p256::ecdsa::signature::Verifier as _;

    use super::*;

    const AUTH: [u8; 16] = [7; 16];

    fn browser() -> p256::SecretKey {
        p256::SecretKey::generate()
    }

    fn device(endpoint: &str, browser: &p256::SecretKey) -> Value {
        let public = SigningKey::from(browser.clone());
        json!({
            "app_id": APP_ID,
            "pushkey": "key",
            "data": { "subscription": {
                "endpoint": endpoint,
                "keys": { "auth": BASE64.encode(AUTH), "p256dh": public_text(&public) },
            } },
        })
    }

    pub(crate) fn gateway() -> Gateway {
        let keys = new_keys();
        let value = |name: &str| {
            keys.lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                .expect("key")
        };
        Gateway::new(
            "mailto:operator@example.org",
            value("VAPID_PUBLIC_KEY"),
            value("VAPID_PRIVATE_KEY"),
        )
        .expect("gateway")
    }

    const FCM: &str = "https://fcm.googleapis.com/fcm/send/test";

    #[test]
    fn a_subscription_cannot_direct_a_request_to_another_host() {
        let browser = browser();
        for url in [
            FCM,
            "https://updates.push.services.mozilla.com/wpush/v2/x",
            "https://web.push.apple.com/x",
            "https://wns2-par02p.notify.windows.com/w/?token=x",
        ] {
            assert!(subscription(&device(url, &browser)).is_some(), "{url}");
        }
        for url in [
            "https://127.0.0.1/",
            "http://web.push.apple.com/x",
            "https://fcm.googleapis.com.attacker.test/fcm/send/x",
            "https://web.push.apple.com@localhost/",
            "https://user:pass@web.push.apple.com/x",
            "https://web.push.apple.com:9443/x",
            "https://web.push.apple.com/x#y",
            "https://fcm.googleapis.com/not-push",
            "https://fcm.googleapis.com/fcm/send/../../not-push",
            "https://notify.windows.com/w/x",
            "https://evil.notify.windows.com.attacker.test/w/x",
        ] {
            assert!(subscription(&device(url, &browser)).is_none(), "{url}");
        }
        let mut other = device(FCM, &browser);
        other["app_id"] = "another.app".into();
        assert!(subscription(&other).is_none());
    }

    #[tokio::test]
    async fn expired_and_foreign_push_keys_are_rejected() {
        let devices = [device(FCM, &browser())];
        let event = json!({ "event_id": "$e" });
        let gone = notify(&event, &devices, |_| async { Ok(Delivery::Gone) }).await;
        assert_eq!(gone.expect("rejected"), ["key"]);
        let sent = notify(&event, &devices, |_| async { Ok(Delivery::Sent) }).await;
        assert!(sent.expect("sent").is_empty());
        let failed = notify(&event, &devices, |_| async { bail!("503") }).await;
        assert!(failed.is_err());

        let foreign = [json!({ "app_id": "another.app", "pushkey": "theirs" })];
        let rejected = notify(&event, &foreign, |_| async { bail!("sent") }).await;
        assert_eq!(rejected.expect("rejected"), ["theirs"]);
    }

    #[tokio::test]
    async fn a_failed_push_does_not_skip_later_devices() {
        let browser = browser();
        let mut expected = (0..=SENDS_PER_REQUEST)
            .map(|i| format!("{FCM}/{i}"))
            .collect::<Vec<_>>();
        let devices = expected
            .iter()
            .map(|url| device(url, &browser))
            .collect::<Vec<_>>();
        let attempted = RefCell::new(Vec::new());
        let result = notify(&json!({ "event_id": "$e" }), &devices, |to| {
            let attempted = &attempted;
            async move {
                attempted.borrow_mut().push(to.endpoint.to_string());
                ensure!(!to.endpoint.path().ends_with("/0"), "503");
                Ok(Delivery::Sent)
            }
        })
        .await;
        assert!(result.is_err());
        let mut attempted = attempted.into_inner();
        attempted.sort();
        expected.sort();
        assert_eq!(attempted, expected);
    }

    #[tokio::test]
    async fn expired_subscriptions_do_not_mask_multiple_failures() {
        let browser = browser();
        let devices = ["busy", "expired", "unavailable"]
            .map(|name| device(&format!("{FCM}/{name}"), &browser));
        let expired = RefCell::new(false);
        let error = notify(&json!({ "event_id": "$e" }), &devices, |to| {
            let expired = &expired;
            async move {
                match to.endpoint.path() {
                    "/fcm/send/test/busy" => bail!("429"),
                    "/fcm/send/test/unavailable" => bail!("503"),
                    _ => {
                        *expired.borrow_mut() = true;
                        Ok(Delivery::Gone)
                    }
                }
            }
        })
        .await
        .expect_err("retry")
        .to_string();
        assert!(expired.into_inner());
        assert!(error.contains("429") && error.contains("503"));
    }

    #[tokio::test]
    async fn a_changed_unread_count_is_no_activity() {
        let devices = [device(FCM, &browser())];
        let sent = RefCell::new(0);
        for notification in [
            json!({ "counts": { "unread": 0 } }),
            json!({ "event_id": "" }),
        ] {
            let rejected = notify(&notification, &devices, |_| {
                *sent.borrow_mut() += 1;
                async { Ok(Delivery::Sent) }
            });
            assert!(rejected.await.expect("nothing").is_empty());
        }
        assert_eq!(sent.into_inner(), 0);
    }

    /// What a push service and then the browser do with a request.
    #[test]
    fn only_the_browser_can_read_a_push_and_the_service_can_check_who_sent_it() {
        let gateway = gateway();
        let browser = browser();
        let to = subscription(&device(FCM, &browser)).expect("subscription");
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let request = gateway.request(&to, now).expect("request");

        assert_eq!(request.method(), Method::POST);
        assert_eq!(request.uri(), FCM);
        assert_eq!(request.headers()["ttl"], "300");
        assert_eq!(request.headers()[header::CONTENT_ENCODING], "aes128gcm");
        let read = web_push_native::decrypt(request.body().clone(), &browser, &AUTH);
        assert_eq!(read.expect("readable"), PAYLOAD.as_bytes());

        let authorization = request.headers()[header::AUTHORIZATION]
            .to_str()
            .expect("text");
        let (token, key) = authorization
            .strip_prefix("vapid t=")
            .and_then(|rest| rest.split_once(", k="))
            .expect("vapid");
        let (signed, signature) = token.rsplit_once('.').expect("signature");
        let key = VerifyingKey::from_sec1_bytes(&BASE64.decode(key).expect("key")).expect("key");
        let signature = Signature::from_slice(&BASE64.decode(signature).expect("signature"));
        key.verify(signed.as_bytes(), &signature.expect("signature"))
            .expect("signed with the key");
        let (_, claims) = signed.split_once('.').expect("claims");
        let claims: Value =
            serde_json::from_slice(&BASE64.decode(claims).expect("claims")).expect("JSON");
        assert_eq!(
            claims,
            json!({
                "aud": "https://fcm.googleapis.com",
                "exp": 1_800_000_000_u64 + 12 * 60 * 60,
                "sub": "mailto:operator@example.org",
            })
        );
    }

    #[test]
    fn a_wrong_setting_stops_the_gateway_at_the_start() {
        let keys = new_keys();
        let mut values = keys.lines().filter_map(|line| line.split_once('='));
        let (_, public) = values.next().expect("public");
        let (_, private) = values.next().expect("private");
        assert!(Gateway::new("https://example.org", public, private).is_ok());
        assert!(Gateway::new("operator@example.org", public, private).is_err());
        assert!(Gateway::new("https://example.org", public, "").is_err());
        let other = gateway().vapid.public;
        assert!(Gateway::new("https://example.org", &other, private).is_err());
    }

    #[tokio::test]
    async fn answers_over_http() {
        let gateway = gateway();
        let ask = async |method: Method, path: &str, body: String| {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .body(Full::new(Bytes::from(body)))
                .expect("request");
            let response = gateway.respond(request).await;
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let status = response.status().as_u16();
            let body = response.into_body().collect().await.expect("body");
            (
                status,
                String::from_utf8_lossy(&body.to_bytes()).into_owned(),
            )
        };
        let (status, config) = ask(Method::GET, "/push/config", String::new()).await;
        assert_eq!(status, 200);
        assert_eq!(
            config,
            format!(r#"{{"publicKey":"{}"}}"#, gateway.vapid.public)
        );
        assert_eq!(ask(Method::GET, "/healthz", String::new()).await.0, 200);
        let notify = "/_matrix/push/v1/notify";
        assert_eq!(ask(Method::GET, notify, String::new()).await.0, 404);
        assert_eq!(ask(Method::GET, "/", String::new()).await.0, 404);
        let post = async |body: String| ask(Method::POST, notify, body).await;
        for body in ["", "null", "{}", r#"{"notification":{"devices":1}}"#] {
            assert_eq!(post(body.to_owned()).await.0, 400, "{body}");
        }
        let many = json!({ "notification": { "devices": vec![json!({}); MAX_DEVICES + 1] } });
        assert_eq!(post(many.to_string()).await.0, 400);
        assert_eq!(post(" ".repeat(MAX_BODY_BYTES + 1)).await.0, 413);
        // A device of another app: nothing is sent.
        let foreign = json!({ "notification": {
            "event_id": "$e",
            "devices": [{ "app_id": "another.app", "pushkey": "theirs" }],
        } });
        assert_eq!(
            post(foreign.to_string()).await,
            (200, r#"{"rejected":["theirs"]}"#.to_owned())
        );
    }
}
