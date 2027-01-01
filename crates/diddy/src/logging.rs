//! Log setup: stderr and the log file, the default filter, panics, and what the SDK logs as an error that is none.
//!
//! matrix-sdk logs every failed request at ERROR from `matrix_sdk::http_client`
//! (`Error while sending request: …`), including requests whose failure it
//! handles itself. Accounts without recovery or key backup get 404s for
//! `account_data/m.secret_storage.default_key` and `room_keys/version` on
//! every login, and the SDK turns those into "not set up". The event only has
//! the error's debug text; the request's method, URI and status are fields of
//! the enclosing `send` span. Silencing the whole target would also hide
//! timeouts, connection failures, 5xx and unexpected 4xx, so [`ExpectedNotFound`]
//! drops just the events of requests that [`is_expected_not_found`] accepts.
//! Challenges of user-interactive authentication are dropped as well, by
//! [`HideAuthChallenges`], as they must not be written down.

use std::sync::Mutex;

use diddy_core::log_file::RotatingLog;
use diddy_core::log_filter::HideAuthChallenges;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Record};
use tracing::{Event, Id, Metadata, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::field::RecordFields;
use tracing_subscriber::filter::FilterExt;
use tracing_subscriber::fmt::format::{DefaultFields, Format, Writer};
use tracing_subscriber::fmt::{FormatFields, MakeWriter};
use tracing_subscriber::layer::{Context, Filter, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

/// Target of the SDK's request logging and of its `send` span.
const HTTP_CLIENT: &str = "matrix_sdk::http_client";

/// Used unless `DIDDY_LOG` is set. `matrix_sdk::http_client=info` only turns on
/// the `send` span (its URI and status are what [`ExpectedNotFound`] reads, and
/// the fmt layer prints them in front of a failed request); the module logs
/// nothing else at info or above except real failures.
pub const DEFAULT_LOG_FILTER: &str =
    "info,matrix_sdk=warn,matrix_sdk_ui=warn,matrix_sdk::http_client=info";

/// Paths of resources that are optional for an account: a 404 on a GET means
/// "not set" and the SDK reports `None`. Each one is matched as a substring of
/// the request path (everything after `/_matrix/`).
const OPTIONAL_RESOURCES: &[&str] = &[
    // Global and room account data: secret storage default key, key backup
    // secrets, cross-signing secrets, `m.fully_read`, tags, …
    "/account_data/",
    // No server-side key backup.
    "/room_keys/version",
    // No dehydrated device.
    "/dehydrated_device",
    // Unencrypted rooms have no `m.room.encryption`, rooms without pins no
    // `m.room.pinned_events`.
    "/state/m.room.encryption",
    "/state/m.room.pinned_events",
];

/// Whether a failed request is a 404 the SDK expects: a GET of an optional
/// resource ([`OPTIONAL_RESOURCES`]). Any other method, status or path is a
/// failure worth logging.
///
/// Only the status is checked, not the `M_NOT_FOUND` error code: it is the
/// request that makes the 404 expected, and the code lives in the error's
/// debug text, which is not worth parsing.
fn is_expected_not_found(method: &str, uri: &str, status: u16) -> bool {
    if status != 404 || method != "GET" {
        return false;
    }
    // The SDK strips the query before it records the URI. Everything before
    // `/_matrix/` is scheme, host and an optional proxy prefix.
    let Some((_, path)) = uri.split_once("/_matrix/") else {
        return false;
    };
    OPTIONAL_RESOURCES
        .iter()
        .any(|resource| path.contains(resource))
}

/// The fields of a `send` span that [`is_expected_not_found`] needs. Kept in
/// the span's extensions because they are recorded after the span is created.
#[derive(Default)]
struct Request {
    method: Option<String>,
    uri: Option<String>,
    status: Option<u16>,
}

impl Request {
    fn is_expected_not_found(&self) -> bool {
        match (&self.method, &self.uri, self.status) {
            (Some(method), Some(uri), Some(status)) => is_expected_not_found(method, uri, status),
            _ => false,
        }
    }
}

impl Visit for Request {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "uri" {
            self.uri = Some(value.to_owned());
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "status" {
            self.status = u16::try_from(value).ok();
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        // The SDK records the method with `Debug`, which prints `GET`.
        if field.name() == "method" {
            self.method = Some(format!("{value:?}"));
        }
    }
}

/// Per-layer filter that drops the `matrix_sdk::http_client` events of requests
/// that failed with an expected 404. It has to sit in the same filter as the
/// `EnvFilter` that enables the `send` span; when that span is off (a custom
/// `DIDDY_LOG`), it finds no request and drops nothing.
struct ExpectedNotFound;

impl<S> Filter<S> for ExpectedNotFound
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn enabled(&self, _: &Metadata<'_>, _: &Context<'_, S>) -> bool {
        true
    }

    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, cx: Context<'_, S>) {
        if attrs.metadata().target() != HTTP_CLIENT {
            return;
        }
        if let Some(span) = cx.span(id) {
            // Each output has its own filter, and all of them share the span:
            // only the first one stores the request.
            let mut extensions = span.extensions_mut();
            if extensions.get_mut::<Request>().is_none() {
                let mut request = Request::default();
                attrs.record(&mut request);
                extensions.insert(request);
            }
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, cx: Context<'_, S>) {
        if let Some(span) = cx.span(id)
            && let Some(request) = span.extensions_mut().get_mut::<Request>()
        {
            values.record(request);
        }
    }

    fn event_enabled(&self, event: &Event<'_>, cx: &Context<'_, S>) -> bool {
        if event.metadata().target() != HTTP_CLIENT {
            return true;
        }
        let Some(scope) = cx.event_scope(event) else {
            return true;
        };
        // The innermost span that carries a request is the one that failed.
        for span in scope {
            if let Some(request) = span.extensions().get::<Request>() {
                return !request.is_expected_not_found();
            }
        }
        true
    }
}

/// The filter of one output. `DIDDY_LOG` replaces the default filter
/// entirely, including the 404 filtering: whoever sets it asked to see
/// everything it lets through, except what no log may hold.
fn filter<S>() -> impl Filter<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let (env, custom) = match EnvFilter::try_from_env("DIDDY_LOG") {
        Ok(env) => (env, true),
        Err(_) => (EnvFilter::new(DEFAULT_LOG_FILTER), false),
    };
    env.and(HideAuthChallenges)
        .and((!custom).then_some(ExpectedNotFound))
}

/// Installs the global subscriber: stderr, and the log file of
/// [`diddy_core::log_file`] (a packaged app has no terminal), with the same
/// filter. Panics go to the log too.
pub fn init() {
    let file = match RotatingLog::open() {
        Ok(file) => Some(file),
        Err(err) => {
            eprintln!("Diddy cannot write its log file: {err}");
            None
        }
    };
    let file_layer = file.map(|file| file_layer(Mutex::new(file)).with_filter(filter()));
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(filter()))
        .with(file_layer)
        .init();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        "---- Diddy started ----"
    );
    log_panics();
}

/// The log file's output: plain text, and its own [`PlainFields`].
fn file_layer<S, W>(writer: W) -> tracing_subscriber::fmt::Layer<S, PlainFields, Format, W>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'w> MakeWriter<'w> + 'static,
{
    tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .fmt_fields(PlainFields::default())
        .with_writer(writer)
}

/// [`DefaultFields`] under another type. A fmt layer keeps a span's formatted
/// fields in the span, keyed by the field formatter's type; with the same type
/// the file would get stderr's colour codes, and each field twice.
#[derive(Default)]
struct PlainFields(DefaultFields);

impl<'w> FormatFields<'w> for PlainFields {
    fn format_fields<R: RecordFields>(&self, writer: Writer<'w>, fields: R) -> std::fmt::Result {
        self.0.format_fields(writer, fields)
    }
}

/// Logs panics (place and message) before the default hook prints them, so
/// they end up in the log file.
fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map_or_else(
            || "unknown".to_owned(),
            |l| format!("{}:{}", l.file(), l.line()),
        );
        tracing::error!("PANIC at {place}: {}", panic_message(info.payload()));
        previous(info);
    }));
}

/// The text a panic was raised with.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::{Arc, Mutex};
    use tracing::field::{Empty, debug};
    use tracing_subscriber::fmt::MakeWriter;

    const BASE: &str = "https://hs.example/_matrix/client/v3";

    #[test]
    fn expects_the_optional_resources_of_an_account_without_recovery() {
        for path in [
            "/user/@a:hs.example/account_data/m.secret_storage.default_key",
            "/user/%40a%3Ahs.example/account_data/m.megolm_backup.v1",
            "/user/@a:hs.example/rooms/!r:hs.example/account_data/m.fully_read",
            "/room_keys/version",
            "/rooms/!r:hs.example/state/m.room.encryption",
            "/rooms/!r:hs.example/state/m.room.pinned_events",
        ] {
            assert!(
                is_expected_not_found("GET", &format!("{BASE}{path}"), 404),
                "{path}"
            );
        }
        assert!(is_expected_not_found(
            "GET",
            "https://hs.example/_matrix/client/unstable/org.matrix.msc3814.v1/dehydrated_device",
            404
        ));
    }

    #[test]
    fn reports_other_statuses_on_optional_resources() {
        let uri = format!("{BASE}/room_keys/version");
        for status in [400, 401, 403, 429, 500, 502, 503] {
            assert!(!is_expected_not_found("GET", &uri, status), "{status}");
        }
        assert!(!is_expected_not_found("GET", &uri, 200));
    }

    #[test]
    fn reports_404_on_anything_else() {
        for path in [
            "/sync",
            "/login",
            "/rooms/!r:hs.example/messages",
            "/rooms/!r:hs.example/state/m.room.name",
            "/keys/query",
            "/user/@a:hs.example/filter/1",
        ] {
            assert!(
                !is_expected_not_found("GET", &format!("{BASE}{path}"), 404),
                "{path}"
            );
        }
        // Not a Matrix API path at all, even if it looks like one.
        assert!(!is_expected_not_found(
            "GET",
            "https://hs.example/account_data/x",
            404
        ));
    }

    #[test]
    fn reports_writes_to_optional_resources() {
        let uri = format!("{BASE}/user/@a:hs.example/account_data/m.direct");
        for method in ["PUT", "POST", "DELETE"] {
            assert!(!is_expected_not_found(method, &uri, 404), "{method}");
        }
    }

    #[test]
    fn panic_messages_are_read_from_either_payload() {
        assert_eq!(panic_message(&"static"), "static");
        assert_eq!(panic_message(&String::from("formatted")), "formatted");
        assert_eq!(panic_message(&42), "(no message)");
    }

    #[test]
    fn default_log_filter_parses() {
        EnvFilter::try_new(DEFAULT_LOG_FILTER).expect("the default filter is valid");
    }

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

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

    /// Logs the way the SDK does for one failed request (a `send` span whose
    /// fields are recorded as the request goes, then an error event inside it)
    /// and returns what the app's fmt layer would print.
    fn log_failed_request(
        filter: &str,
        active: bool,
        method: &str,
        path: &str,
        status: Option<u16>,
    ) -> String {
        // Two outputs with their own filters, as stderr and the log file.
        let buffer = Buffer::default();
        let file = Buffer::default();
        // A function, not a closure: each output's filter has its own subscriber type.
        fn output_filter<S>(spec: &str, active: bool) -> impl Filter<S> + use<S>
        where
            S: Subscriber + for<'a> LookupSpan<'a>,
        {
            EnvFilter::new(spec).and(active.then_some(ExpectedNotFound))
        }
        let subscriber = tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(buffer.clone())
                    .with_ansi(false)
                    .with_filter(output_filter(filter, active)),
            )
            .with(file_layer(file.clone()).with_filter(output_filter(filter, active)));
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!(
                target: "matrix_sdk::http_client",
                "send",
                uri = Empty,
                method = Empty,
                status = Empty,
            );
            // The SDK records an `http::Method`, whose Debug is the bare name.
            span.record("method", debug(format_args!("{method}")))
                .record("uri", format!("{BASE}{path}").as_str());
            let _guard = span.enter();
            if let Some(status) = status {
                span.record("status", status);
            }
            tracing::error!(target: "matrix_sdk::http_client", "Error while sending request: boom");
            tracing::error!(target: "diddy_core", "unrelated");
        });
        let bytes = buffer.0.lock().unwrap().clone();
        let log = String::from_utf8(bytes).unwrap();
        let file = String::from_utf8(file.0.lock().unwrap().clone()).unwrap();
        // Same lines; the timestamps may differ.
        let strip = |log: &str| -> Vec<String> {
            log.lines()
                .map(|line| {
                    line.split_once(' ')
                        .map_or(line, |(_, rest)| rest)
                        .to_owned()
                })
                .collect()
        };
        assert_eq!(strip(&log), strip(&file), "both outputs log the same");
        log
    }

    const KEY: &str = "/user/@a:hs.example/account_data/m.secret_storage.default_key";

    #[test]
    fn drops_only_the_expected_404_from_the_default_log() {
        let log = log_failed_request(DEFAULT_LOG_FILTER, true, "GET", KEY, Some(404));
        assert!(!log.contains("Error while sending request"), "{log}");
        assert!(log.contains("unrelated"), "{log}");
    }

    #[test]
    fn keeps_real_failures_in_the_default_log() {
        for (method, path, status) in [
            ("GET", KEY, Some(500)),
            ("GET", KEY, Some(403)),
            // Timeout or refused connection: no response, no status.
            ("GET", KEY, None),
            ("GET", "/sync", Some(404)),
            ("PUT", KEY, Some(404)),
        ] {
            let log = log_failed_request(DEFAULT_LOG_FILTER, true, method, path, status);
            assert!(
                log.contains("Error while sending request"),
                "{method} {path} {status:?}: {log}"
            );
            assert!(log.contains(path), "the failed URI is logged: {log}");
        }
    }

    #[test]
    fn the_apps_outputs_leave_out_authentication_challenges() {
        let buffer = Buffer::default();
        let subscriber =
            tracing_subscriber::registry().with(file_layer(buffer.clone()).with_filter(filter()));
        tracing::subscriber::with_default(subscriber, || {
            tracing::error!(
                target: "matrix_sdk::http_client",
                "Error while sending request: {}",
                r#"Api(Server(AuthResponse(UiaaInfo { session: Some("abc") })))"#
            );
            tracing::error!(target: "matrix_sdk::http_client", "Error while sending request: boom");
        });
        let log = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        assert!(!log.contains("UiaaInfo"), "{log}");
        assert!(log.contains("boom"), "{log}");
    }

    #[test]
    fn without_the_send_span_nothing_is_dropped() {
        // `matrix_sdk=warn` alone leaves the span off, so no request is known.
        let log = log_failed_request("info,matrix_sdk=warn", true, "GET", KEY, Some(404));
        assert!(log.contains("Error while sending request"), "{log}");
    }
}
