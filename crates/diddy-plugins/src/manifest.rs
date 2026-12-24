//! `plugin.json`: what a plugin is, who wrote it and what it may do.
//!
//! The manifest is the only part of a plugin the user reads before installing
//! it, so everything that makes the plugin more powerful (permissions, the
//! entry file it will run) is validated strictly and rejected rather than
//! guessed at.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::settings::{SettingSpec, validate_settings};

/// File name of the manifest at the root of a plugin folder or archive.
pub const MANIFEST_FILE: &str = "plugin.json";

/// The host API version this build implements (`diddy:plugin@1.x`).
pub const API_VERSION: u32 = 1;

/// A manifest larger than this is not a manifest.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

const MAX_ID_LEN: usize = 48;
const MAX_NAME_CHARS: usize = 64;
const MAX_AUTHOR_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 280;
const MAX_ENTRY_LEN: usize = 128;

/// A plugin's call events are this followed by its id, or names below that.
const EVENT_NAMESPACE: &str = "app.diddy.plugin.";

/// The built-in plugins and the names they had before [`EVENT_NAMESPACE`]; installed clients
/// speak them.
const BUILTIN_EVENT_TYPES: [(&str, &str); 2] = [
    ("games", "app.diddy.games"),
    ("watch-together", "app.diddy.watch_together"),
];

/// Names Windows refuses for files and folders, whatever the extension.
const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Something a plugin may be allowed to do. The manifest lists what it asks
/// for; the host function behind each one refuses the call without the grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
    /// Receive the messages of rooms the user opens.
    ReadMessages,
    /// Register and handle slash commands.
    Commands,
    /// Send messages to the room a call is about.
    SendMessages,
    /// Show notifications.
    Notifications,
    /// Keep a small private key-value store.
    Storage,
    /// Read the user's own Matrix id.
    UserId,
    /// Know who is in the user's call and exchange to-device messages of the
    /// manifest's `call-events` with their devices.
    Call,
    /// Fetch from the manifest's `hosts` over HTTPS.
    Network,
    /// Show a web page of its own in the call view, which may embed the
    /// manifest's `frame-hosts`.
    Page,
}

impl Permission {
    pub const ALL: [Permission; 9] = [
        Permission::ReadMessages,
        Permission::Commands,
        Permission::SendMessages,
        Permission::Notifications,
        Permission::Storage,
        Permission::UserId,
        Permission::Call,
        Permission::Network,
        Permission::Page,
    ];

    /// The identifier used in `plugin.json`.
    pub fn id(self) -> &'static str {
        match self {
            Permission::ReadMessages => "read-messages",
            Permission::Commands => "commands",
            Permission::SendMessages => "send-messages",
            Permission::Notifications => "notifications",
            Permission::Storage => "storage",
            Permission::UserId => "user-id",
            Permission::Call => "call",
            Permission::Network => "network",
            Permission::Page => "page",
        }
    }

    /// What the install dialog shows. Worded as what the plugin can do, not as
    /// an API name, because the reader decides on this text alone.
    pub fn description(self) -> &'static str {
        match self {
            Permission::ReadMessages => "Read the messages of rooms you open",
            Permission::Commands => "Add slash commands to the message box",
            Permission::SendMessages => "Send messages as you",
            Permission::Notifications => "Show notifications",
            Permission::Storage => "Store its own data on this device",
            Permission::UserId => "See your Matrix ID",
            Permission::Call => "See who is in your calls and send messages to their devices",
            Permission::Network => "Connect to the web sites it names",
            Permission::Page => "Add its own button, panel and web page to your calls",
        }
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// The parsed and validated `plugin.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Stable identifier and folder name: lower-case letters, digits, `-` and `_`.
    pub id: String,
    pub name: String,
    /// Semantic version of the plugin.
    pub version: String,
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    /// Path of the WebAssembly component inside the plugin folder, with `/`.
    pub entry: String,
    /// Version of the host API the plugin was built against.
    #[serde(default = "default_api_version")]
    pub api_version: u32,
    /// To-device event types the plugin sends and receives in calls (permission `call`):
    /// `app.diddy.plugin.<id>` and names below it (see [`may_use_event_type`]).
    #[serde(default, rename = "call-events", skip_serializing_if = "Vec::is_empty")]
    pub call_events: Vec<String>,
    /// Host names the plugin may fetch from (permission `network`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// Host names whose pages the plugin's page may embed in frames, over
    /// HTTPS (permission `page`), e.g. `www.youtube-nocookie.com`.
    #[serde(default, rename = "frame-hosts", skip_serializing_if = "Vec::is_empty")]
    pub frame_hosts: Vec<String>,
    /// What the user can set for the plugin (see `settings`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingSpec>,
}

fn default_api_version() -> u32 {
    API_VERSION
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// Not JSON, a missing field or an unknown permission.
    Malformed(String),
    TooLarge,
    InvalidId(String),
    InvalidField {
        field: &'static str,
        reason: String,
    },
    InvalidEntry(String),
    DuplicatePermission(Permission),
    UnsupportedApi(u32),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Malformed(reason) => write!(f, "{MANIFEST_FILE} is invalid: {reason}"),
            ManifestError::TooLarge => write!(f, "{MANIFEST_FILE} is too large"),
            ManifestError::InvalidId(reason) => write!(f, "invalid plugin id: {reason}"),
            ManifestError::InvalidField { field, reason } => {
                write!(f, "invalid {field}: {reason}")
            }
            ManifestError::InvalidEntry(reason) => write!(f, "invalid entry: {reason}"),
            ManifestError::DuplicatePermission(permission) => {
                write!(f, "permission {permission} is listed twice")
            }
            ManifestError::UnsupportedApi(version) => write!(
                f,
                "the plugin needs host API version {version}, this Diddy supports {API_VERSION}"
            ),
        }
    }
}

impl std::error::Error for ManifestError {}

impl Manifest {
    /// Parses and validates a manifest.
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let manifest: Manifest = serde_json::from_slice(bytes)
            .map_err(|err| ManifestError::Malformed(err.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// What stands for an installed plugin whose manifest cannot be used, so that it can
    /// still be shown, removed and updated. Its texts are those of `bytes` where they would
    /// be accepted; it asks for nothing, so it can do nothing.
    pub fn stand_in(id: &str, bytes: &[u8]) -> Self {
        let json: serde_json::Value = serde_json::from_slice(bytes).unwrap_or_default();
        let text = |field: &'static str, max_chars: usize| {
            json.get(field)
                .and_then(|value| value.as_str())
                .filter(|value| validate_text(field, value, max_chars, true).is_ok())
                .map(str::to_owned)
        };
        Self {
            id: id.to_owned(),
            name: text("name", MAX_NAME_CHARS).unwrap_or_else(|| id.to_owned()),
            version: json
                .get("version")
                .and_then(|value| value.as_str())
                .filter(|value| semver::Version::parse(value).is_ok())
                .unwrap_or_default()
                .to_owned(),
            author: text("author", MAX_AUTHOR_CHARS).unwrap_or_default(),
            description: text("description", MAX_DESCRIPTION_CHARS).unwrap_or_default(),
            permissions: Vec::new(),
            entry: "broken.wasm".to_owned(),
            api_version: API_VERSION,
            call_events: Vec::new(),
            hosts: Vec::new(),
            frame_hosts: Vec::new(),
            settings: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        validate_id(&self.id)?;
        validate_text("name", &self.name, MAX_NAME_CHARS, true)?;
        validate_text("author", &self.author, MAX_AUTHOR_CHARS, true)?;
        validate_text(
            "description",
            &self.description,
            MAX_DESCRIPTION_CHARS,
            false,
        )?;
        semver::Version::parse(&self.version).map_err(|err| ManifestError::InvalidField {
            field: "version",
            reason: err.to_string(),
        })?;
        validate_entry(&self.entry)?;
        for (index, permission) in self.permissions.iter().enumerate() {
            if self.permissions[..index].contains(permission) {
                return Err(ManifestError::DuplicatePermission(*permission));
            }
        }
        if self.api_version != API_VERSION {
            return Err(ManifestError::UnsupportedApi(self.api_version));
        }
        if let Some(other) = self
            .call_events
            .iter()
            .find(|event_type| !may_use_event_type(&self.id, event_type))
        {
            return Err(ManifestError::InvalidField {
                field: "call-events",
                reason: format!(
                    "{other:?} is not allowed: this plugin may use \"{EVENT_NAMESPACE}{}\" \
                     and names below it",
                    self.id
                ),
            });
        }
        validate_list("call-events", &self.call_events, validate_event_type)?;
        validate_list("hosts", &self.hosts, validate_host)?;
        validate_list("frame-hosts", &self.frame_hosts, validate_host)?;
        validate_settings(&self.settings).map_err(|reason| ManifestError::InvalidField {
            field: "settings",
            reason,
        })?;
        Ok(())
    }

    pub fn has_permission(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission)
    }
}

/// Plugin ids become folder names, so they must be valid ones on every
/// platform and cannot climb out of the plugins folder.
pub fn validate_id(id: &str) -> Result<(), ManifestError> {
    let invalid = |reason: &str| Err(ManifestError::InvalidId(reason.to_owned()));
    if id.is_empty() || id.len() > MAX_ID_LEN {
        return invalid("must be 1 to 48 characters");
    }
    let mut chars = id.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return invalid("must start with a letter or digit");
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || c == '-' || c == '_')
    {
        return invalid("only lower-case letters, digits, '-' and '_' are allowed");
    }
    if RESERVED_WINDOWS_NAMES.contains(&id) {
        return invalid("reserved name");
    }
    Ok(())
}

fn validate_text(
    field: &'static str,
    value: &str,
    max_chars: usize,
    required: bool,
) -> Result<(), ManifestError> {
    let fail = |reason: &str| {
        Err(ManifestError::InvalidField {
            field,
            reason: reason.to_owned(),
        })
    };
    if required && value.trim().is_empty() {
        return fail("must not be empty");
    }
    if value.chars().count() > max_chars {
        return fail("too long");
    }
    // These strings are drawn in the install dialog; control characters could
    // fake a line break or hide text.
    if value.chars().any(char::is_control) {
        return fail("must not contain control characters");
    }
    Ok(())
}

/// The entry is a relative path with `/` separators that stays inside the
/// plugin folder and names a `.wasm` file.
pub fn validate_entry(entry: &str) -> Result<(), ManifestError> {
    let invalid = |reason: &str| Err(ManifestError::InvalidEntry(reason.to_owned()));
    if entry.is_empty() || entry.len() > MAX_ENTRY_LEN {
        return invalid("must be 1 to 128 characters");
    }
    if entry.starts_with('/') || entry.contains('\\') || entry.contains(':') {
        return invalid("must be a relative path with '/' separators");
    }
    for segment in entry.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return invalid("must not contain empty, '.' or '..' segments");
        }
        if segment.chars().any(char::is_control) || segment.ends_with(' ') || segment.ends_with('.')
        {
            return invalid("contains a character that is not portable");
        }
    }
    if !entry.to_ascii_lowercase().ends_with(".wasm") {
        return invalid("must end in .wasm");
    }
    Ok(())
}

const MAX_LIST_LEN: usize = 16;

fn validate_list(
    field: &'static str,
    values: &[String],
    valid: fn(&str) -> bool,
) -> Result<(), ManifestError> {
    let fail = |reason: String| Err(ManifestError::InvalidField { field, reason });
    if values.len() > MAX_LIST_LEN {
        return fail(format!("at most {MAX_LIST_LEN} entries"));
    }
    for (index, value) in values.iter().enumerate() {
        if !valid(value) {
            return fail(format!("{value:?} is not allowed"));
        }
        if values[..index].contains(value) {
            return fail(format!("{value:?} is listed twice"));
        }
    }
    Ok(())
}

/// Whether the plugin `id` may send and receive `event_type` in calls: a name in its own part of
/// [`EVENT_NAMESPACE`], or the older one of a built-in plugin. An allow list, because room keys,
/// call media keys and Diddy's own protocols travel as to-device messages too, under more names
/// than a list of refused ones would keep up with.
pub fn may_use_event_type(id: &str, event_type: &str) -> bool {
    BUILTIN_EVENT_TYPES.contains(&(id, event_type))
        || event_type
            .strip_prefix(EVENT_NAMESPACE)
            .and_then(|rest| rest.strip_prefix(id))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Whether `event_type` is one that some plugin may use, for the checks that do not know which
/// plugin asks.
pub fn is_plugin_event_type(event_type: &str) -> bool {
    validate_event_type(event_type)
        && (event_type.starts_with(EVENT_NAMESPACE)
            || BUILTIN_EVENT_TYPES
                .iter()
                .any(|(_, builtin)| *builtin == event_type))
}

/// The syntax of an event type: lower case, with a dot, and no `m.` name. Whose it may be is
/// [`may_use_event_type`]'s to say.
pub fn validate_event_type(event_type: &str) -> bool {
    (3..=128).contains(&event_type.len())
        && event_type.contains('.')
        && !event_type.starts_with("m.")
        && !event_type.starts_with('.')
        && !event_type.ends_with('.')
        && !event_type.contains("..")
        && event_type
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// A plain DNS host name such as `sponsor.ajay.app`: no port, no IP address,
/// no `localhost`, so a plugin cannot reach the user's own machine or network
/// by name.
pub fn validate_host(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    (1..=253).contains(&host.len())
        && labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
        // The top-level label of a name is never all digits (that is an IP).
        && labels
            .last()
            .is_some_and(|tld| !tld.chars().all(|c| c.is_ascii_digit()))
        && !host.ends_with(".localhost")
        && !host.ends_with(".local")
}

/// Validates a slash command name registered by a plugin.
pub fn validate_command_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(extra: &str) -> String {
        format!(
            r#"{{"id":"hello","name":"Hello","version":"1.2.3","author":"Ada","entry":"hello.wasm"{extra}}}"#
        )
    }

    fn parse(text: &str) -> Result<Manifest, ManifestError> {
        Manifest::parse(text.as_bytes())
    }

    #[test]
    fn minimal_manifest_is_valid() {
        let manifest = parse(&json("")).expect("valid");
        assert_eq!(manifest.id, "hello");
        assert!(manifest.permissions.is_empty());
        assert_eq!(manifest.api_version, API_VERSION);
        assert_eq!(manifest.description, "");
    }

    #[test]
    fn permissions_parse_by_kebab_case_name() {
        let manifest = parse(&json(
            r#","permissions":["read-messages","send-messages","user-id"]"#,
        ))
        .expect("valid");
        assert_eq!(
            manifest.permissions,
            [
                Permission::ReadMessages,
                Permission::SendMessages,
                Permission::UserId
            ]
        );
        assert!(manifest.has_permission(Permission::UserId));
        assert!(!manifest.has_permission(Permission::Storage));
    }

    #[test]
    fn every_permission_id_round_trips_through_json() {
        for permission in Permission::ALL {
            let text = serde_json::to_string(&permission).expect("serialise");
            assert_eq!(text, format!("\"{}\"", permission.id()));
            let back: Permission = serde_json::from_str(&text).expect("parse");
            assert_eq!(back, permission);
            assert!(!permission.description().is_empty());
        }
    }

    #[test]
    fn unknown_permission_is_rejected() {
        assert!(matches!(
            parse(&json(r#","permissions":["filesystem"]"#)),
            Err(ManifestError::Malformed(_))
        ));
    }

    #[test]
    fn duplicate_permission_is_rejected() {
        assert_eq!(
            parse(&json(r#","permissions":["storage","storage"]"#)),
            Err(ManifestError::DuplicatePermission(Permission::Storage))
        );
    }

    #[test]
    fn missing_required_fields_are_rejected() {
        assert!(matches!(
            parse(r#"{"id":"hello"}"#),
            Err(ManifestError::Malformed(_))
        ));
        assert!(matches!(
            parse("not json"),
            Err(ManifestError::Malformed(_))
        ));
    }

    #[test]
    fn bad_ids_are_rejected() {
        for id in [
            "",
            "Hello",
            "-hello",
            "he llo",
            "../x",
            "a/b",
            "a\\b",
            "héllo",
            "nul",
            "com1",
            &"a".repeat(49),
        ] {
            assert!(
                matches!(validate_id(id), Err(ManifestError::InvalidId(_))),
                "{id:?} should be rejected"
            );
        }
        for id in ["hello", "a", "9lives", "my_plugin-2"] {
            assert_eq!(validate_id(id), Ok(()), "{id:?} should be accepted");
        }
    }

    #[test]
    fn bad_versions_are_rejected() {
        let text = json("").replace("1.2.3", "one");
        assert!(matches!(
            parse(&text),
            Err(ManifestError::InvalidField {
                field: "version",
                ..
            })
        ));
    }

    #[test]
    fn entry_must_stay_inside_the_folder() {
        for entry in [
            "../evil.wasm",
            "/abs.wasm",
            "a/../b.wasm",
            "a//b.wasm",
            "./a.wasm",
            "C:evil.wasm",
            "a\\b.wasm",
            "notwasm.txt",
            "",
            "dir/",
            "trailing-dot.wasm.",
        ] {
            assert!(
                matches!(validate_entry(entry), Err(ManifestError::InvalidEntry(_))),
                "{entry:?} should be rejected"
            );
        }
        for entry in ["a.wasm", "bin/a.wasm", "Plugin.WASM"] {
            assert_eq!(
                validate_entry(entry),
                Ok(()),
                "{entry:?} should be accepted"
            );
        }
    }

    #[test]
    fn unsupported_api_version_is_rejected() {
        assert_eq!(
            parse(&json(r#","api_version":2"#)),
            Err(ManifestError::UnsupportedApi(2))
        );
    }

    #[test]
    fn text_fields_reject_control_characters_and_overlong_values() {
        let text = json("").replace("Ada", "Ada\\nFake line");
        assert!(matches!(
            parse(&text),
            Err(ManifestError::InvalidField {
                field: "author",
                ..
            })
        ));
        let long = json("").replace("Hello", &"x".repeat(65));
        assert!(matches!(
            parse(&long),
            Err(ManifestError::InvalidField { field: "name", .. })
        ));
        let blank = json("").replace("Ada", "  ");
        assert!(matches!(
            parse(&blank),
            Err(ManifestError::InvalidField {
                field: "author",
                ..
            })
        ));
    }

    #[test]
    fn oversized_manifest_is_rejected() {
        let big = format!(
            "{}{}",
            json(""),
            " ".repeat(MAX_MANIFEST_BYTES as usize + 1)
        );
        assert_eq!(parse(&big), Err(ManifestError::TooLarge));
    }

    fn with_call_events(id: &str, event_type: &str) -> String {
        json(&format!(r#","call-events":["{event_type}"]"#))
            .replace(r#""id":"hello""#, &format!(r#""id":"{id}""#))
    }

    #[test]
    fn a_plugin_gets_the_names_under_its_own_id() {
        for (id, event_type) in [
            ("hello", "app.diddy.plugin.hello"),
            ("hello", "app.diddy.plugin.hello.state"),
            ("hello", "app.diddy.plugin.hello.a_b.c-d"),
            ("my_plugin-2", "app.diddy.plugin.my_plugin-2"),
        ] {
            let manifest = parse(&with_call_events(id, event_type)).expect(event_type);
            assert_eq!(manifest.call_events, [event_type]);
            assert!(is_plugin_event_type(event_type), "{event_type}");
        }
    }

    #[test]
    fn a_plugin_gets_no_other_name() {
        for (id, event_type) in [
            // The media keys of a call, the keys of a room's history and pushed secrets.
            ("hello", "io.element.call.encryption_keys"),
            ("hello", "io.element.msc4268.room_key_bundle"),
            ("hello", "io.element.msc4385.secret.push"),
            // Diddy's own protocols.
            ("hello", "app.diddy.call.companion.control"),
            ("hello", "app.diddy.hello"),
            // The built-in names belong to the built-in ids, each to its own.
            ("hello", "app.diddy.games"),
            ("watch-together", "app.diddy.games"),
            ("games", "app.diddy.watch_together"),
            ("games", "app.diddy.games.more"),
            // Another plugin's, also where one id is the start of the other.
            ("a", "app.diddy.plugin.ab"),
            ("a", "app.diddy.plugin.ab.state"),
            ("a", "app.diddy.plugin.a-b"),
            ("ab", "app.diddy.plugin.a"),
            ("hello", "app.diddy.plugin"),
            ("hello", "com.example.hello"),
        ] {
            assert!(!may_use_event_type(id, event_type), "{id} {event_type}");
            let error = parse(&with_call_events(id, event_type)).expect_err(event_type);
            let text = error.to_string();
            assert!(
                text.contains(event_type) && text.contains(&format!("\"app.diddy.plugin.{id}\"")),
                "{text}"
            );
        }
        for other in [
            "io.element.call.encryption_keys",
            "app.diddy.call.companion.control",
            "app.diddy.pluginx",
            "app.diddy.plugin.",
        ] {
            assert!(!is_plugin_event_type(other), "{other}");
        }
    }

    #[test]
    fn the_shipped_plugins_keep_their_wire_names() {
        for (manifest, event_type) in [
            (
                include_str!("../../diddy-games-plugin/plugin.json"),
                "app.diddy.games",
            ),
            (
                include_str!("../../diddy-watch-together-plugin/plugin.json"),
                "app.diddy.watch_together",
            ),
        ] {
            let manifest = parse(manifest).expect("shipped manifest");
            assert_eq!(manifest.call_events, [event_type]);
            assert!(is_plugin_event_type(event_type));
        }
    }

    #[test]
    fn a_stand_in_keeps_the_texts_and_nothing_that_grants_something() {
        let bytes = json(
            r#","description":"Waves","api_version":2,"permissions":["call","network"],
            "call-events":["app.diddy.plugin.hello"],"hosts":["example.org"],
            "frame-hosts":["example.org"],
            "settings":[{"id":"on","label":"On","type":"toggle","default":true}]"#,
        );
        let manifest = Manifest::stand_in("folder", bytes.as_bytes());
        assert_eq!(
            manifest,
            Manifest {
                id: "folder".into(),
                name: "Hello".into(),
                version: "1.2.3".into(),
                author: "Ada".into(),
                description: "Waves".into(),
                permissions: Vec::new(),
                entry: "broken.wasm".into(),
                api_version: API_VERSION,
                call_events: Vec::new(),
                hosts: Vec::new(),
                frame_hosts: Vec::new(),
                settings: Vec::new(),
            }
        );
    }

    #[test]
    fn a_stand_in_leaves_out_texts_a_manifest_may_not_have() {
        let bad = format!(
            r#"{{"name":"a\nb","version":"one","author":"  ","description":"{}"}}"#,
            "x".repeat(MAX_DESCRIPTION_CHARS + 1)
        );
        for bytes in [bad.as_str(), r#"{"name":1,"author":[]}"#, "not json", ""] {
            let manifest = Manifest::stand_in("hello", bytes.as_bytes());
            assert_eq!(manifest.name, "hello", "{bytes}");
            assert_eq!(
                (manifest.version, manifest.author, manifest.description),
                Default::default(),
                "{bytes}"
            );
        }
    }

    #[test]
    fn call_events_must_be_namespaced_and_not_matrix_ones() {
        for bad in [
            "m.room_key",
            "m.key.verification.start",
            "watch",
            "App.Diddy.Watch",
            ".a.b",
            "a.b.",
            "a..b",
            "a b.c",
        ] {
            assert!(!validate_event_type(bad), "{bad}");
            assert!(parse(&json(&format!(r#","call-events":["{bad}"]"#))).is_err());
        }
        // The syntax also counts inside the plugin's own names.
        for bad in ["app.diddy.plugin.hello.", "app.diddy.plugin.hello..b"] {
            assert!(parse(&with_call_events("hello", bad)).is_err(), "{bad}");
        }
        let twice = r#","call-events":["app.diddy.plugin.hello","app.diddy.plugin.hello"]"#;
        assert!(parse(&json(twice)).is_err(), "listed twice");
    }

    #[test]
    fn hosts_are_plain_public_names() {
        let manifest = parse(&json(r#","hosts":["sponsor.ajay.app"]"#)).unwrap();
        assert_eq!(manifest.hosts, ["sponsor.ajay.app"]);
        for good in ["sponsor.ajay.app", "example.org", "a-b.example.co.uk"] {
            assert!(validate_host(good), "{good}");
        }
        for bad in [
            "localhost",
            "x.localhost",
            "printer.local",
            "127.0.0.1",
            "10.0.0.1",
            "example.org:8080",
            "Example.org",
            "-a.example.org",
            "a_b.example.org",
            "",
            "https://example.org",
            "[::1]",
        ] {
            assert!(!validate_host(bad), "{bad}");
        }
    }

    #[test]
    fn frame_hosts_are_plain_public_names_too() {
        let manifest = parse(&json(r#","frame-hosts":["www.youtube-nocookie.com"]"#)).unwrap();
        assert_eq!(manifest.frame_hosts, ["www.youtube-nocookie.com"]);
        for bad in [
            "*",
            "localhost",
            "127.0.0.1",
            "https://example.org",
            "a.org; script-src *",
        ] {
            assert!(
                parse(&json(&format!(r#","frame-hosts":["{bad}"]"#))).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn settings_are_part_of_the_manifest() {
        let manifest = parse(&json(
            r#","settings":[{"id":"on","label":"On","type":"toggle","default":true}]"#,
        ))
        .unwrap();
        assert_eq!(manifest.settings.len(), 1);
        assert!(matches!(
            parse(&json(
                r#","settings":[{"id":"On","label":"On","type":"toggle","default":true}]"#
            )),
            Err(ManifestError::InvalidField {
                field: "settings",
                ..
            })
        ));
    }

    #[test]
    fn manifests_without_the_new_lists_still_serialise_without_them() {
        let manifest = parse(&json("")).unwrap();
        let text = serde_json::to_string(&manifest).unwrap();
        assert!(!text.contains("call-events") && !text.contains("hosts"));
        assert!(!text.contains("settings"));
    }

    #[test]
    fn command_names() {
        assert!(validate_command_name("shrug"));
        assert!(validate_command_name("my-cmd_2"));
        assert!(!validate_command_name(""));
        assert!(!validate_command_name("Shrug"));
        assert!(!validate_command_name("a b"));
        assert!(!validate_command_name("/shrug"));
        assert!(!validate_command_name(&"a".repeat(33)));
    }
}
