//! What is typed or configured as the homeserver.

/// The default when the server's `config.json` names none.
pub const DEFAULT: &str = "matrix.org";

/// What the sign-in asks for: the input without spaces around it and without
/// trailing slashes. A server name stays a name (it is looked up through
/// `.well-known`), a URL stays a URL. `None` if nothing is left.
pub fn normalize(input: &str) -> Option<String> {
    let input = input.trim();
    let host = strip_scheme(input).trim_end_matches('/');
    (!host.is_empty() && !host.chars().any(char::is_whitespace))
        .then(|| input.trim_end_matches('/').to_owned())
}

fn strip_scheme(input: &str) -> &str {
    ["https://", "http://"]
        .iter()
        .find_map(|scheme| {
            input
                .get(..scheme.len())
                .filter(|head| head.eq_ignore_ascii_case(scheme))
                .map(|_| &input[scheme.len()..])
        })
        .unwrap_or(input)
}

/// The server as a person reads it: without scheme and trailing slash.
pub fn label(input: &str) -> &str {
    strip_scheme(input.trim()).trim_end_matches('/')
}

/// The homeserver to prefill from the server's `config.json`,
/// `{"homeserver": "example.org"}`. Anything else, and no file at all, gives
/// [`DEFAULT`].
pub fn from_config(config: Option<&str>) -> String {
    config
        .and_then(|config| serde_json::from_str::<serde_json::Value>(config).ok())
        .and_then(|config| normalize(config.get("homeserver")?.as_str()?))
        .unwrap_or_else(|| DEFAULT.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_and_trailing_slashes_go() {
        assert_eq!(normalize(" matrix.org/ ").as_deref(), Some("matrix.org"));
        assert_eq!(
            normalize("http://192.168.0.2:8008//").as_deref(),
            Some("http://192.168.0.2:8008")
        );
        assert_eq!(normalize("  "), None);
        assert_eq!(normalize("https://"), None);
        assert_eq!(normalize("my server"), None);
    }

    #[test]
    fn the_label_has_no_scheme() {
        assert_eq!(label("HTTPS://example.org/"), "example.org");
        assert_eq!(label("example.org"), "example.org");
        // Not a scheme, and no panic on characters of several bytes.
        assert_eq!(label("ééééé"), "ééééé");
    }

    #[test]
    fn the_config_prefills_and_a_missing_one_is_no_error() {
        assert_eq!(
            from_config(Some(r#"{"homeserver":"example.org"}"#)),
            "example.org"
        );
        for config in [
            None,
            Some(r#"{"homeserver":null}"#),
            Some(r#"{"homeserver":" "}"#),
            Some("<!doctype html>"),
            Some("{}"),
        ] {
            assert_eq!(from_config(config), DEFAULT, "{config:?}");
        }
    }
}
