pub mod badges;
pub mod contacts;
pub mod sharing;

use diddy_i18n::{t, tc};
use std::collections::HashMap;
use web_time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::chosen_files;
use crate::presence::Presence;

/// Field of the global Matrix profile with the Diddy profile, for everybody.
pub const PROFILE_FIELD: &str = "app.diddy.profile";
/// Field of the global Matrix profile with the badges, see [`badges`].
pub const BADGES_FIELD: &str = "app.diddy.badges";
/// The own profile in the account data: `{ v: 1, ts, profile }`. The public
/// field is made from it, see [`sharing`].
pub const OWN_PROFILE_EVENT: &str = "app.diddy.my_profile";

/// Every reader drops larger profiles, so a write must stay below this.
pub const MAX_CONTENT_CHARS: usize = 4096;
const MAX_KEY_LENGTH: usize = 300;
/// At most this many badges are shown next to the name.
pub const MAX_SHOWN_BADGES: usize = 4;
/// Most interests on a card.
pub const MAX_INTERESTS: usize = 12;
const MAX_INTEREST_CHARS: usize = 24;
pub const MAX_LINKS: usize = 8;
/// Longest bio and pronouns the format keeps.
pub const MAX_BIO_CHARS: usize = 160;
pub const MAX_PRONOUNS_CHARS: usize = 40;
const PASSTHROUGH_KEYS: [&str; 5] = [
    "nameplate",
    "effect",
    "frame",
    "animatedAvatarMxc",
    "cardLayout",
];

// ---------------------------------------------------------------------------
// Validation helpers (sanitize.ts / profileExtras.ts)
// ---------------------------------------------------------------------------

/// `#rgb`, `#rrggbb` or `#rrggbbaa` (any case, surrounding spaces ignored),
/// returned as lowercase `#rrggbb` / `#rrggbbaa`.
pub fn safe_color(value: &str) -> Option<String> {
    if value.len() > 16 {
        return None;
    }
    let hex = value.trim().to_ascii_lowercase();
    let digits = hex.strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        3 => {
            let mut out = String::from("#");
            for c in digits.chars() {
                out.push(c);
                out.push(c);
            }
            Some(out)
        }
        6 | 8 => Some(hex),
        _ => None,
    }
}

/// A finite number clamped to 0..=360.
fn safe_angle(value: &Value, fallback: f64) -> f64 {
    value
        .as_f64()
        .filter(|n| n.is_finite())
        .unwrap_or(fallback)
        .clamp(0., 360.)
}

/// Trimmed text of at most `max` characters, `None` when empty.
fn safe_text(value: &Value, max: usize) -> Option<String> {
    bounded_text(value, max, std::convert::identity)
}

fn bounded_text(value: &Value, max: usize, map: impl Fn(char) -> char) -> Option<String> {
    let text: String = value
        .as_str()?
        .chars()
        .take(max * 2)
        .filter(|c| !crate::visible_text::is_hidden_format(*c))
        .map(map)
        .take(max)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Like [`safe_text`], but control characters become spaces first.
fn clean_text(value: &Value, max: usize) -> Option<String> {
    bounded_text(value, max, |c| if c.is_control() { ' ' } else { c })
}

/// `mxc://server/media-id` with a plain server name and id.
pub fn safe_mxc(value: &str) -> Option<String> {
    let rest = value.strip_prefix("mxc://")?;
    if value.len() > 512 {
        return None;
    }
    let (server, id) = rest.split_once('/')?;
    let server_ok = !server.is_empty()
        && server
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'));
    let id_ok = !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    (server_ok && id_ok).then(|| value.to_owned())
}

/// `1.3.2` or `10.0.0-beta.1`: shown to other people, so it is strict.
fn safe_version(value: &str) -> Option<String> {
    if value.len() > 40 {
        return None;
    }
    let (core, pre) = match value.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (value, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    let num_ok = |p: &&str| (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
    if parts.len() != 3 || !parts.iter().all(num_ok) {
        return None;
    }
    if let Some(pre) = pre
        && !((1..=24).contains(&pre.len())
            && pre.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'))
    {
        return None;
    }
    Some(value.to_owned())
}

const LINK_KINDS: [&str; 6] = ["github", "gitlab", "linkedin", "spotify", "youtube", "web"];

fn link_hosts(kind: &str) -> &'static [&'static str] {
    match kind {
        "github" => &["github.com"],
        "gitlab" => &["gitlab.com"],
        "linkedin" => &["linkedin.com"],
        "spotify" => &["open.spotify.com", "spotify.com"],
        "youtube" => &["youtube.com", "youtu.be"],
        _ => &[],
    }
}

fn safe_link_url(kind: &str, raw: &str) -> Option<String> {
    if raw.len() > 200 {
        return None;
    }
    let url = raw.trim();
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || url.chars().any(char::is_whitespace) {
        return None;
    }
    let host = authority
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(authority, |(host, _)| host)
        .to_ascii_lowercase();
    if !host.contains('.') || host.starts_with('.') || host.ends_with('.') {
        return None;
    }
    if kind != "web"
        && !link_hosts(kind)
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
    {
        return None;
    }
    Some(url.to_owned())
}

// ---------------------------------------------------------------------------
// The profile
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gradient {
    pub from: String,
    pub to: String,
    pub angle: Option<f64>,
}

/// `nameStyle`: how the display name is drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NameStyle {
    /// One of `default serif mono rounded impact script fantasy marker`.
    pub font: Option<String>,
    /// Solid colour, ignored when a gradient is set.
    pub color: Option<String>,
    pub gradient: Option<Gradient>,
    /// One of `none glow shadow outline`.
    pub effect: Option<String>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
}

const NAME_FONTS: [&str; 8] = [
    "default", "serif", "mono", "rounded", "impact", "script", "fantasy", "marker",
];
const NAME_EFFECTS: [&str; 4] = ["none", "glow", "shadow", "outline"];

impl NameStyle {
    /// The colour a plain-text renderer should use: the solid colour, or the
    /// start of the gradient (GPUI cannot draw gradient text).
    pub fn display_color(&self) -> Option<&str> {
        match &self.gradient {
            Some(gradient) => Some(&gradient.from),
            None => self.color.as_deref(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.font.is_none()
            && self.color.is_none()
            && self.gradient.is_none()
            && self.effect.is_none()
            && self.bold.is_none()
            && self.italic.is_none()
    }
}

/// Visible part of an image: focal point in percent and zoom 1..=3.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImagePos {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

impl ImagePos {
    /// As exact as others get it, see [`image_pos_json`].
    pub fn rounded(self) -> Self {
        parse_image_pos(&image_pos_json(self)).unwrap_or(self)
    }
}

/// `card`: header of the profile card.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardStyle {
    /// Header colour or gradient start, used when there is no banner.
    pub from: Option<String>,
    pub to: Option<String>,
    pub angle: Option<f64>,
    pub accent: Option<String>,
    /// `mxc://` banner image (may be a GIF).
    pub banner_mxc: Option<String>,
    pub banner_pos: Option<ImagePos>,
}

impl CardStyle {
    fn is_empty(&self) -> bool {
        self.from.is_none()
            && self.to.is_none()
            && self.angle.is_none()
            && self.accent.is_none()
            && self.banner_mxc.is_none()
    }
}

/// `about`: short facts the user chose to show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub pronouns: Option<String>,
    pub location: Option<String>,
    pub age: Option<String>,
    pub education: Option<String>,
    pub work: Option<String>,
}

impl About {
    /// The facts as they are stored: one line each, cut to its length, and
    /// `None` for an empty one.
    pub fn cleaned(&self) -> Self {
        parse_about(&Value::Object(about_json(self))).unwrap_or_default()
    }

    pub fn facts(&self) -> Vec<(&'static str, &str)> {
        [
            (diddy_i18n::t_mark!("Pronouns"), &self.pronouns),
            (diddy_i18n::t_mark!("Location"), &self.location),
            (diddy_i18n::t_mark!("Age"), &self.age),
            (diddy_i18n::t_mark!("Education"), &self.education),
            (diddy_i18n::t_mark!("Work"), &self.work),
        ]
        .into_iter()
        .filter_map(|(label, value)| value.as_deref().map(|v| (label, v)))
        .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// `github gitlab linkedin spotify youtube web`.
    pub kind: String,
    pub url: String,
}

impl Link {
    /// A link the user typed; the kind follows from the host. A missing
    /// `https://` is added, other schemes are refused.
    pub fn from_url(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let url = if raw.contains("://") {
            raw.to_owned()
        } else {
            format!("https://{raw}")
        };
        LINK_KINDS.iter().find_map(|kind| {
            Some(Self {
                kind: (*kind).to_owned(),
                url: safe_link_url(kind, &url)?,
            })
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    /// `music game working learning custom`.
    pub kind: String,
    pub text: String,
    pub detail: Option<String>,
}

impl Activity {
    pub const KINDS: [&str; 5] = ["music", "game", "working", "learning", "custom"];

    /// An activity as typed. `None` without a text, which nothing would show.
    pub fn typed(kind: &str, text: &str, detail: &str) -> Option<Self> {
        parse_activity(&serde_json::json!({ "kind": kind, "text": text, "detail": detail }))
    }
}

/// The interests in a list typed with commas: each once, cut to its length,
/// and no more than fit on a card.
pub fn typed_interests(list: &str) -> Vec<String> {
    parse_interests(list.split(',').map(Value::from).collect::<Vec<_>>().iter())
}

/// `status` of the profile: the Diddy availability other Diddy clients show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileStatus {
    Online,
    Idle,
    Dnd,
    Invisible,
}

impl ProfileStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Idle => "idle",
            Self::Dnd => "dnd",
            Self::Invisible => "invisible",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "online" => Self::Online,
            "idle" => Self::Idle,
            "dnd" => Self::Dnd,
            "invisible" => Self::Invisible,
            _ => return None,
        })
    }

    pub fn from_presence(presence: Presence) -> Self {
        match presence {
            Presence::Online => Self::Online,
            Presence::Idle => Self::Idle,
            Presence::DoNotDisturb => Self::Dnd,
            Presence::Invisible => Self::Invisible,
        }
    }
}

/// The content of [`PROFILE_FIELD`] (`{ "v": 1, ... }`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiddyProfile {
    pub name_style: Option<NameStyle>,
    pub card: Option<CardStyle>,
    pub status: Option<ProfileStatus>,
    /// Badge ids shown next to the name, in order (at most 4).
    pub shown_badges: Vec<String>,
    /// Short text under the name, at most 160 characters.
    pub bio: Option<String>,
    pub about: Option<About>,
    pub interests: Vec<String>,
    pub links: Vec<Link>,
    pub activity: Option<Activity>,
    /// Diddy version the owner runs.
    pub client_version: Option<String>,
    /// Parts of the old format this client keeps but does not edit; see
    /// `PASSTHROUGH_KEYS`.
    pub extra: Map<String, Value>,
}

impl DiddyProfile {
    /// `sanitizeProfile`: `None` unless this is a version-1 profile object.
    /// Unknown keys are ignored, invalid values dropped.
    pub fn from_json(raw: &Value) -> Option<Self> {
        let raw = raw.as_object()?;
        if raw.get("v").and_then(Value::as_i64) != Some(1) {
            return None;
        }
        let mut out = Self {
            name_style: raw.get("nameStyle").and_then(parse_name_style),
            card: raw.get("card").and_then(parse_card),
            ..Self::default()
        };
        out.status = raw
            .get("status")
            .and_then(Value::as_str)
            .and_then(ProfileStatus::parse);
        if let Some(ids) = raw.get("shownBadges").and_then(Value::as_array) {
            out.shown_badges = ids
                .iter()
                .take(64)
                .filter_map(Value::as_str)
                .filter(|id| !id.is_empty() && id.chars().count() <= 64)
                .take(MAX_SHOWN_BADGES)
                .map(str::to_owned)
                .collect();
        }
        out.bio = raw.get("bio").and_then(|v| safe_text(v, MAX_BIO_CHARS));
        out.about = raw.get("about").and_then(parse_about);
        if let Some(items) = raw.get("interests").and_then(Value::as_array) {
            out.interests = parse_interests(items.iter().take(MAX_INTERESTS * 2));
        }
        if let Some(items) = raw.get("links").and_then(Value::as_array) {
            for item in items.iter().take(MAX_LINKS * 2) {
                if out.links.len() >= MAX_LINKS {
                    break;
                }
                let kind = item.get("kind").and_then(Value::as_str);
                let url = item.get("url").and_then(Value::as_str);
                if let (Some(kind), Some(url)) = (kind, url)
                    && LINK_KINDS.contains(&kind)
                    && let Some(url) = safe_link_url(kind, url)
                    && !out.links.iter().any(|l| l.url == url)
                {
                    out.links.push(Link {
                        kind: kind.to_owned(),
                        url,
                    });
                }
            }
        }
        out.activity = raw.get("activity").and_then(parse_activity);
        out.client_version = raw
            .get("clientVersion")
            .and_then(Value::as_str)
            .and_then(safe_version);
        for key in PASSTHROUGH_KEYS {
            if let Some(value) = raw.get(key) {
                out.extra.insert(key.to_owned(), value.clone());
            }
        }
        Some(out)
    }

    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("v".into(), Value::from(1));
        if let Some(style) = self.name_style.as_ref().filter(|s| !s.is_empty()) {
            out.insert("nameStyle".into(), name_style_json(style));
        }
        if let Some(card) = self.card.as_ref().filter(|c| !c.is_empty()) {
            out.insert("card".into(), card_json(card));
        }
        for (key, value) in &self.extra {
            out.insert(key.clone(), value.clone());
        }
        if let Some(status) = self.status {
            out.insert("status".into(), Value::from(status.as_str()));
        }
        if !self.shown_badges.is_empty() {
            out.insert("shownBadges".into(), Value::from(self.shown_badges.clone()));
        }
        if let Some(bio) = &self.bio {
            out.insert("bio".into(), Value::from(bio.clone()));
        }
        if let Some(about) = &self.about {
            let facts = about_json(about);
            if !facts.is_empty() {
                out.insert("about".into(), Value::Object(facts));
            }
        }
        if !self.interests.is_empty() {
            out.insert("interests".into(), Value::from(self.interests.clone()));
        }
        if !self.links.is_empty() {
            let links = self
                .links
                .iter()
                .map(|l| serde_json::json!({ "kind": l.kind, "url": l.url }))
                .collect();
            out.insert("links".into(), Value::Array(links));
        }
        if let Some(activity) = &self.activity {
            let mut value = Map::new();
            value.insert("kind".into(), Value::from(activity.kind.clone()));
            value.insert("text".into(), Value::from(activity.text.clone()));
            if let Some(detail) = &activity.detail {
                value.insert("detail".into(), Value::from(detail.clone()));
            }
            out.insert("activity".into(), Value::Object(value));
        }
        if let Some(version) = &self.client_version {
            out.insert("clientVersion".into(), Value::from(version.clone()));
        }
        let mut out = Value::Object(out);
        whole_numbers(&mut out);
        out
    }

    /// The colour the name is drawn in, if the user chose one.
    pub fn name_color(&self) -> Option<&str> {
        self.name_style.as_ref()?.display_color()
    }

    pub fn set_name_color(&mut self, color: Option<&str>) {
        let color = color.and_then(safe_color);
        let style = self.name_style.get_or_insert_with(NameStyle::default);
        style.gradient = None;
        style.color = color;
        if style.is_empty() {
            self.name_style = None;
        }
    }

    /// Sets (or clears) the banner. The focal point belongs to one image.
    pub fn set_banner(&mut self, mxc: Option<&str>) {
        let mxc = mxc.and_then(safe_mxc);
        let card = self.card.get_or_insert_with(CardStyle::default);
        if card.banner_mxc != mxc {
            card.banner_pos = None;
        }
        card.banner_mxc = mxc;
        if card.is_empty() {
            self.card = None;
        }
    }

    pub fn banner_mxc(&self) -> Option<&str> {
        self.card.as_ref()?.banner_mxc.as_deref()
    }

    /// The part of the banner that shows; `None` is the middle.
    pub fn banner_pos(&self) -> Option<ImagePos> {
        self.card.as_ref()?.banner_pos
    }

    /// Sets the visible part of the banner, if there is one.
    pub fn set_banner_pos(&mut self, pos: Option<ImagePos>) {
        if let Some(card) = self.card.as_mut().filter(|card| card.banner_mxc.is_some()) {
            card.banner_pos = pos;
        }
    }

    /// Sets (or clears) the bio; over-long text is cut to 160 characters.
    pub fn set_bio(&mut self, bio: &str) {
        self.bio = safe_text(&Value::from(bio), MAX_BIO_CHARS);
    }

    /// Sets the facts; empty ones are cleared.
    pub fn set_about(&mut self, about: &About) {
        self.about = Some(about.cleaned()).filter(|about| *about != About::default());
    }

    /// Sets (or clears) the pronouns, keeping the other facts.
    pub fn set_pronouns(&mut self, pronouns: &str) {
        let about = self.about.take().unwrap_or_default();
        self.set_about(&About {
            pronouns: Some(pronouns.to_owned()),
            ..about
        });
    }

    /// Stamps the version of this client, like every Diddy client does.
    pub fn stamp_version(&mut self, version: &str) {
        self.client_version = safe_version(version);
    }
}

fn parse_name_style(raw: &Value) -> Option<NameStyle> {
    let raw = raw.as_object()?;
    let mut out = NameStyle {
        font: raw
            .get("font")
            .and_then(Value::as_str)
            .filter(|f| NAME_FONTS.contains(f))
            .map(str::to_owned),
        color: raw
            .get("color")
            .and_then(Value::as_str)
            .and_then(safe_color),
        ..NameStyle::default()
    };
    if let Some(gradient) = raw.get("gradient").and_then(Value::as_object) {
        let from = gradient
            .get("from")
            .and_then(Value::as_str)
            .and_then(safe_color);
        let to = gradient
            .get("to")
            .and_then(Value::as_str)
            .and_then(safe_color);
        if let (Some(from), Some(to)) = (from, to) {
            out.gradient = Some(Gradient {
                from,
                to,
                angle: gradient.get("angle").map(|a| safe_angle(a, 90.)),
            });
        }
    }
    out.effect = raw
        .get("effect")
        .and_then(Value::as_str)
        .filter(|e| NAME_EFFECTS.contains(e))
        .map(str::to_owned);
    out.bold = raw.get("bold").and_then(Value::as_bool);
    out.italic = raw.get("italic").and_then(Value::as_bool);
    (!out.is_empty()).then_some(out)
}

/// The exact zoom of an [`ImagePos`], see [`whole_numbers`].
const ZOOM_PERCENT: &str = "zoomPercent";

pub(crate) fn parse_image_pos(raw: &Value) -> Option<ImagePos> {
    let raw = raw.as_object()?;
    let num = |key: &str| raw.get(key)?.as_f64().filter(|n| n.is_finite());
    let zoom = num("zoom")?;
    // Another client may have changed `zoom` and left the exact one behind.
    let exact = num(ZOOM_PERCENT)
        .map(|percent| percent / 100.)
        .filter(|exact| exact.round() == zoom);
    Some(ImagePos {
        x: num("x")?.clamp(0., 100.),
        y: num("y")?.clamp(0., 100.),
        zoom: exact.unwrap_or(zoom).clamp(1., 3.),
    })
}

fn parse_card(raw: &Value) -> Option<CardStyle> {
    let raw = raw.as_object()?;
    let color = |key: &str| raw.get(key).and_then(Value::as_str).and_then(safe_color);
    let banner_mxc = raw
        .get("bannerMxc")
        .and_then(Value::as_str)
        .and_then(safe_mxc);
    let out = CardStyle {
        from: color("from"),
        to: color("to"),
        angle: raw.get("angle").map(|a| safe_angle(a, 135.)),
        accent: color("accent"),
        banner_pos: banner_mxc
            .as_ref()
            .and_then(|_| raw.get("bannerPos").and_then(parse_image_pos)),
        banner_mxc,
    };
    (!out.is_empty()).then_some(out)
}

fn parse_about(raw: &Value) -> Option<About> {
    let raw = raw.as_object()?;
    let field = |key: &str, max| raw.get(key).and_then(|v| clean_text(v, max));
    let out = About {
        pronouns: field("pronouns", MAX_PRONOUNS_CHARS),
        location: field("location", 40),
        age: field("age", 8),
        education: field("education", 40),
        work: field("work", 40),
    };
    (out != About::default()).then_some(out)
}

fn about_json(about: &About) -> Map<String, Value> {
    [
        ("pronouns", &about.pronouns),
        ("location", &about.location),
        ("age", &about.age),
        ("education", &about.education),
        ("work", &about.work),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.clone().map(|v| (k.to_owned(), Value::from(v))))
    .collect()
}

fn parse_interests<'a>(items: impl Iterator<Item = &'a Value>) -> Vec<String> {
    let mut interests: Vec<String> = Vec::new();
    for text in items.filter_map(|item| clean_text(item, MAX_INTEREST_CHARS)) {
        if interests.len() < MAX_INTERESTS && !interests.contains(&text) {
            interests.push(text);
        }
    }
    interests
}

fn parse_activity(raw: &Value) -> Option<Activity> {
    let kind = raw.get("kind")?.as_str()?;
    if !Activity::KINDS.contains(&kind) {
        return None;
    }
    Some(Activity {
        kind: kind.to_owned(),
        text: clean_text(raw.get("text")?, 60)?,
        detail: raw.get("detail").and_then(|v| clean_text(v, 60)),
    })
}

/// The largest whole number an event may hold.
const MAX_EVENT_NUMBER: f64 = 9_007_199_254_740_991.;

/// Rounds every number in what becomes an event: the events of a room may
/// hold only whole ones, and a homeserver refuses the whole event over a
/// `1.5`, or a `2.0`.
///
/// A picture's zoom is too coarse for that, so the exact one goes next to it,
/// in percent. The previous client reads only `zoom`.
fn whole_numbers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            if !number.is_i64()
                && !number.is_u64()
                && let Some(n) = number.as_f64()
            {
                *value = Value::from(n.round().clamp(-MAX_EVENT_NUMBER, MAX_EVENT_NUMBER) as i64);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(whole_numbers),
        Value::Object(map) => {
            let zoom = map.get("zoom").and_then(Value::as_f64);
            if let Some(zoom) = zoom.filter(|zoom| zoom.fract() != 0.) {
                map.insert(ZOOM_PERCENT.into(), Value::from(zoom * 100.));
            }
            map.values_mut().for_each(whole_numbers);
        }
        _ => {}
    }
}

/// A picture's visible part as it is stored, for [`parse_image_pos`].
pub(crate) fn image_pos_json(pos: ImagePos) -> Value {
    let mut out = serde_json::json!({
        "x": pos.x.clamp(0., 100.),
        "y": pos.y.clamp(0., 100.),
        "zoom": pos.zoom.clamp(1., 3.),
    });
    whole_numbers(&mut out);
    out
}

fn name_style_json(style: &NameStyle) -> Value {
    let mut out = Map::new();
    if let Some(font) = &style.font {
        out.insert("font".into(), Value::from(font.clone()));
    }
    if let Some(color) = &style.color {
        out.insert("color".into(), Value::from(color.clone()));
    }
    if let Some(gradient) = &style.gradient {
        let mut value = Map::new();
        value.insert("from".into(), Value::from(gradient.from.clone()));
        value.insert("to".into(), Value::from(gradient.to.clone()));
        if let Some(angle) = gradient.angle {
            value.insert("angle".into(), Value::from(angle));
        }
        out.insert("gradient".into(), Value::Object(value));
    }
    if let Some(effect) = &style.effect {
        out.insert("effect".into(), Value::from(effect.clone()));
    }
    if let Some(bold) = style.bold {
        out.insert("bold".into(), Value::from(bold));
    }
    if let Some(italic) = style.italic {
        out.insert("italic".into(), Value::from(italic));
    }
    Value::Object(out)
}

fn card_json(card: &CardStyle) -> Value {
    let mut out = Map::new();
    for (key, value) in [
        ("from", &card.from),
        ("to", &card.to),
        ("accent", &card.accent),
        ("bannerMxc", &card.banner_mxc),
    ] {
        if let Some(value) = value {
            out.insert(key.into(), Value::from(value.clone()));
        }
    }
    if let Some(angle) = card.angle {
        out.insert("angle".into(), Value::from(angle));
    }
    if let (Some(pos), Some(_)) = (&card.banner_pos, &card.banner_mxc) {
        out.insert("bannerPos".into(), image_pos_json(*pos));
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// What the UI gets
// ---------------------------------------------------------------------------

/// A badge a user holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Badge {
    pub id: String,
    pub name: String,
    /// Emoji or short text shown in the badge.
    pub emoji: Option<String>,
    /// `mxc://` image instead of an emoji.
    pub image_mxc: Option<String>,
    pub color: Option<String>,
    /// Who gave it (absent for a self-award).
    pub given_by: Option<String>,
}

/// The Matrix profile of the signed-in user, without the Diddy extras.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OwnProfile {
    pub display_name: Option<String>,
    /// MXC URI of the profile picture.
    pub avatar_url: Option<String>,
}

/// Everything known about one user, as plain data for the UI.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UserProfile {
    pub user_id: String,
    /// Matrix profile display name.
    pub display_name: Option<String>,
    /// Matrix profile avatar (`mxc://`).
    pub avatar_url: Option<String>,
    /// The server answered for the Matrix profile, so a missing name or
    /// avatar means "not set" rather than "unknown".
    pub matrix_loaded: bool,
    /// The Diddy extras; `None` when the user has none (or is not on Diddy).
    pub diddy: Option<DiddyProfile>,
    /// Badges the user holds, shown ones first.
    pub badges: Vec<Badge>,
}

impl UserProfile {
    /// Name to show: the profile name, else the local part of the user id.
    pub fn name(&self) -> &str {
        self.display_name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| {
                let local = self.user_id.trim_start_matches('@');
                local.split(':').next().unwrap_or(local)
            })
    }

    pub fn name_color(&self) -> Option<&str> {
        self.diddy.as_ref()?.name_color()
    }
}

/// An image the user picked, still as bytes.
#[derive(Clone, Debug)]
pub struct ImageUpload {
    pub mime: String,
    pub data: Vec<u8>,
}

pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

impl ImageUpload {
    /// Checks type and size; `Err` is a message for the user.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        if data.is_empty() {
            return Err(t!("This file is empty.").into());
        }
        let Some(mime) = sniff_image_mime(&data) else {
            return Err(t!("Please choose a PNG, JPG, GIF or WebP picture.").into());
        };
        if data.len() > MAX_IMAGE_BYTES {
            return Err(t!(
                "This picture is {{size}} MB; the limit is {{max}} MB.",
                size = data.len().div_ceil(1024 * 1024),
                max = MAX_IMAGE_BYTES / (1024 * 1024)
            ));
        }
        Ok(Self {
            mime: mime.into(),
            data,
        })
    }

    /// Reads a picture the user picked; `Err` is a message for them.
    /// Blocking: call it off the UI thread.
    pub fn read(path: &std::path::Path) -> Result<Self, String> {
        let failed =
            |err: std::io::Error| diddy_i18n::t!("Could not read the file: {{error}}", error = err);
        // Checked first so that picking a video does not load it into memory.
        if chosen_files::metadata(path).map_err(failed)?.len > MAX_IMAGE_BYTES as u64 {
            return Err(diddy_i18n::t!(
                "This file is too large; the limit is {{max}} MB.",
                max = MAX_IMAGE_BYTES / (1024 * 1024)
            ));
        }
        Self::from_bytes(chosen_files::read(path).map_err(failed)?)
    }
}

/// A change of the profile picture.
#[derive(Clone, Debug)]
pub enum AvatarUpdate {
    Set(ImageUpload),
    Remove,
}

/// What the edit view saves. `None` leaves a part as it is.
#[derive(Clone, Debug, Default)]
pub struct ProfileUpdate {
    /// An empty name removes the display name.
    pub display_name: Option<String>,
    pub avatar: Option<AvatarUpdate>,
    pub banner: Option<ImageUpload>,
    /// The visible part of the new `banner`; of the stored one it is in `diddy`.
    pub banner_pos: Option<ImagePos>,
    /// The complete new Diddy profile (the edit view starts from the stored
    /// one, so parts it does not edit are preserved).
    pub diddy: Option<DiddyProfile>,
    /// What the edit of `diddy` started from. What is the same in both stays as it is stored by
    /// now: another device may have changed it since. Without this `diddy` replaces everything.
    pub diddy_before: Option<DiddyProfile>,
}

/// The Diddy profile in somebody's public field; `None` if there is none or it
/// is not one of ours.
pub(crate) fn public_profile(field: &Value) -> Option<DiddyProfile> {
    if field.to_string().len() > MAX_CONTENT_CHARS {
        return None;
    }
    DiddyProfile::from_json(field)
}

// ---------------------------------------------------------------------------
// The own profile in the account data
// ---------------------------------------------------------------------------

/// `content` of `app.diddy.my_profile` with another profile.
pub(crate) fn with_my_profile(content: &Value, profile: Value, ts: u64) -> Value {
    sharing::with(&sharing::with(content, "ts", ts.into()), "profile", profile)
}

/// The profile to store for an edit that made `after` of `before`, when `content` of
/// `app.diddy.my_profile` is what is stored by now. Without a profile there, all of `after`.
pub(crate) fn edit_my_profile(content: &Value, before: &Value, after: &Value) -> Value {
    let stored = parse_my_profile(content).and_then(|_| content.get("profile")?.as_object());
    let (Some(stored), Some(before), Some(edited)) =
        (stored, before.as_object(), after.as_object())
    else {
        return after.clone();
    };
    let mut out = stored.clone();
    for key in before.keys().chain(edited.keys()) {
        let value = edited.get(key);
        if value == before.get(key) {
            continue;
        }
        match value {
            Some(value) => out.insert(key.clone(), value.clone()),
            None => out.remove(key),
        };
    }
    Value::Object(out)
}

/// The own profile; `None` if there is none.
pub fn parse_my_profile(content: &Value) -> Option<DiddyProfile> {
    DiddyProfile::from_json(content.get("profile")?)
}

// ---------------------------------------------------------------------------
// Badges (trust.ts, types.ts)
// ---------------------------------------------------------------------------

/// `(id, name, emoji, colour)` of the badges that ship with Diddy.
pub const GLOBAL_BADGES: [(&str, &str, &str, &str); 41] = [
    ("g.star", "Star", "⭐", "#F0C060"),
    ("g.heart", "Heart", "💖", "#E5517C"),
    ("g.fire", "On fire", "🔥", "#F08A3C"),
    ("g.crown", "Crown", "👑", "#F0C060"),
    ("g.dev", "Developer", "🛠️", "#7AA2F7"),
    ("g.og", "OG", "🧬", "#85E0BA"),
    ("g.mod", "Moderator", "🛡️", "#BDB6EC"),
    ("g.gamer", "Gamer", "🎮", "#9B7BFF"),
    ("g.music", "Music", "🎧", "#4FD1C5"),
    ("g.night", "Night owl", "🦉", "#8A8FD6"),
    ("g.founder", "Founder", "🏛️", "#E8B04A"),
    ("g.admin", "Admin", "⚔️", "#E5604D"),
    ("g.helper", "Helper", "🤝", "#5DC9A0"),
    ("g.vip", "VIP", "💎", "#C58AF9"),
    ("g.supporter", "Supporter", "🎗️", "#F27BA6"),
    ("g.early", "Early bird", "🐣", "#F5D547"),
    ("g.designer", "Designer", "🎨", "#F28DB2"),
    ("g.translator", "Translator", "🌍", "#5BB6E8"),
    ("g.artist", "Artist", "🖌️", "#E58A5B"),
    ("g.streamer", "Streamer", "📺", "#9146FF"),
    ("g.reader", "Reader", "📚", "#B68D5E"),
    ("g.coder", "Coder", "💻", "#5CC8A8"),
    ("g.photo", "Photographer", "📷", "#8FB4D9"),
    ("g.coffee", "Coffee", "☕", "#A9784F"),
    ("g.early_riser", "Early riser", "🌅", "#F5A25D"),
    ("g.diamond", "Diamond", "💠", "#5BD1F0"),
    ("g.rocket", "Rocket", "🚀", "#7AA2F7"),
    ("g.clover", "Clover", "🍀", "#5CC46A"),
    ("g.skull", "Skull", "💀", "#C9CDD6"),
    ("g.ghost", "Ghost", "👻", "#B8A9E8"),
    ("g.cat", "Cat", "🐱", "#F2B36B"),
    ("g.dog", "Dog", "🐶", "#C99A6B"),
    ("g.pizza", "Pizza", "🍕", "#E8744F"),
    ("g.rainbow", "Rainbow", "🌈", "#F28DB2"),
    ("g.sparkles", "Sparkles", "✨", "#F5DC7A"),
    ("g.lightning", "Lightning", "⚡", "#F5D547"),
    ("g.trophy", "Trophy", "🏆", "#E8B04A"),
    ("g.matrix", "Matrix", "🟩", "#2FBF71"),
    ("g.linux", "Linux", "🐧", "#E8E8E8"),
    ("g.apple", "Apple", "🍎", "#E5604D"),
    ("g.opensource", "Open source", "🔓", "#6FCF97"),
];

/// The name of a built-in badge in the interface language.
fn global_badge_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "g.star" => tc!("badge", "Star"),
        "g.heart" => tc!("badge", "Heart"),
        "g.fire" => tc!("badge", "On fire"),
        "g.crown" => tc!("badge", "Crown"),
        "g.dev" => tc!("badge", "Developer"),
        "g.og" => tc!("badge", "OG"),
        "g.mod" => tc!("badge", "Moderator"),
        "g.gamer" => tc!("badge", "Gamer"),
        "g.music" => tc!("badge", "Music"),
        "g.night" => tc!("badge", "Night owl"),
        "g.founder" => tc!("badge", "Founder"),
        "g.admin" => tc!("badge", "Admin"),
        "g.helper" => tc!("badge", "Helper"),
        "g.vip" => tc!("badge", "VIP"),
        "g.supporter" => tc!("badge", "Supporter"),
        "g.early" => tc!("badge", "Early bird"),
        "g.designer" => tc!("badge", "Designer"),
        "g.translator" => tc!("badge", "Translator"),
        "g.artist" => tc!("badge", "Artist"),
        "g.streamer" => tc!("badge", "Streamer"),
        "g.reader" => tc!("badge", "Reader"),
        "g.coder" => tc!("badge", "Coder"),
        "g.photo" => tc!("badge", "Photographer"),
        "g.coffee" => tc!("badge", "Coffee"),
        "g.early_riser" => tc!("badge", "Early riser"),
        "g.diamond" => tc!("badge", "Diamond"),
        "g.rocket" => tc!("badge", "Rocket"),
        "g.clover" => tc!("badge", "Clover"),
        "g.skull" => tc!("badge", "Skull"),
        "g.ghost" => tc!("badge", "Ghost"),
        "g.cat" => tc!("badge", "Cat"),
        "g.dog" => tc!("badge", "Dog"),
        "g.pizza" => tc!("badge", "Pizza"),
        "g.rainbow" => tc!("badge", "Rainbow"),
        "g.sparkles" => tc!("badge", "Sparkles"),
        "g.lightning" => tc!("badge", "Lightning"),
        "g.trophy" => tc!("badge", "Trophy"),
        "g.matrix" => tc!("badge", "Matrix"),
        "g.linux" => tc!("badge", "Linux"),
        "g.apple" => tc!("badge", "Apple"),
        "g.opensource" => tc!("badge", "Open source"),
        _ => return None,
    })
}

impl Badge {
    /// The name to show: a built-in badge's in the interface language, any
    /// other as its creator wrote it. A badge id beginning `g.` that is not
    /// built in is somebody's own.
    pub fn label(&self) -> &str {
        global_badge(&self.id)
            .filter(|global| global.name == self.name)
            .and_then(|_| global_badge_label(&self.id))
            .unwrap_or(&self.name)
    }
}

/// A built-in badge by id.
pub fn global_badge(id: &str) -> Option<Badge> {
    GLOBAL_BADGES
        .iter()
        .find(|(gid, ..)| *gid == id)
        .map(|(id, name, emoji, color)| Badge {
            id: (*id).into(),
            name: (*name).into(),
            emoji: Some((*emoji).into()),
            image_mxc: None,
            color: safe_color(color),
            given_by: None,
        })
}

/// `{badge id}|{user id}`, the key of an award.
pub fn award_key(badge_id: &str, user_id: &str) -> String {
    format!("{badge_id}|{user_id}")
}

/// Splits an award key at the first `|`.
pub fn parse_award_key(key: &str) -> Option<(&str, &str)> {
    let i = key.find('|').filter(|i| *i > 0)?;
    Some((&key[..i], &key[i + 1..]))
}

pub fn owner_tag(user_id: &str) -> String {
    let (mut h1, mut h2) = (0xdead_beef_u32, 0x41c6_ce57_u32);
    // JavaScript hashes UTF-16 code units.
    for unit in user_id.encode_utf16() {
        let ch = u32::from(unit);
        h1 = (h1 ^ ch).wrapping_mul(2_654_435_761);
        h2 = (h2 ^ ch).wrapping_mul(1_597_334_677);
    }
    h1 = (h1 ^ (h1 >> 16)).wrapping_mul(2_246_822_507)
        ^ (h2 ^ (h2 >> 13)).wrapping_mul(3_266_489_909);
    h2 = (h2 ^ (h2 >> 16)).wrapping_mul(2_246_822_507)
        ^ (h1 ^ (h1 >> 13)).wrapping_mul(3_266_489_909);
    let mut n = 4_294_967_296_u64 * u64::from(2_097_151 & h2) + u64::from(h1);
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    while digits.len() < 11 {
        digits.push('0');
    }
    digits.iter().rev().collect()
}

/// The creator tag of an owner-bound badge id `c.<tag>.<time><rand>`.
pub fn badge_id_owner_tag(id: &str) -> Option<&str> {
    let rest = id.strip_prefix("c.")?;
    let (tag, tail) = rest.split_once('.')?;
    let lower = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
    };
    (tag.len() == 11 && lower(tag) && !tail.is_empty() && lower(tail)).then_some(tag)
}

/// `sanitizeBadgeDef`: name, emoji, image and colour of a custom badge.
pub fn sanitize_badge_def(content: &Map<String, Value>, id: &str) -> Option<Badge> {
    let name = safe_text(content.get("name")?, 32)?;
    Some(Badge {
        id: id.to_owned(),
        name,
        emoji: content.get("emoji").and_then(|v| safe_text(v, 8)),
        image_mxc: content
            .get("imageMxc")
            .and_then(Value::as_str)
            .and_then(safe_mxc),
        color: content
            .get("color")
            .and_then(Value::as_str)
            .and_then(safe_color),
        given_by: None,
    })
}

// ---------------------------------------------------------------------------
// Cache with invalidation
// ---------------------------------------------------------------------------

/// How long a fetched profile counts as current. Servers do not tell when a
/// profile field changes, so this is the only way another user's change shows
/// up without a manual refresh.
pub const PROFILE_TTL: Duration = Duration::from_secs(5 * 60);

/// Profiles by user id with a time to live, plus the fetches in flight so
/// one user is not fetched twice at once.
#[derive(Debug, Default)]
pub struct ProfileCache {
    entries: HashMap<String, (UserProfile, Instant)>,
    /// user id -> ticket of the newest fetch still running.
    inflight: HashMap<String, u64>,
    last_ticket: u64,
}

/// Maximum number of user profiles retained in memory per session.
const MAX_CACHED_PROFILES: usize = 512;

impl ProfileCache {
    /// The cached profile if it is younger than `ttl`.
    pub fn fresh(&self, user_id: &str, now: Instant, ttl: Duration) -> Option<&UserProfile> {
        let (profile, at) = self.entries.get(user_id)?;
        (now.saturating_duration_since(*at) < ttl).then_some(profile)
    }

    pub fn insert(&mut self, profile: UserProfile, now: Instant) {
        self.entries.insert(profile.user_id.clone(), (profile, now));
        if self.entries.len() > MAX_CACHED_PROFILES {
            self.entries
                .retain(|_, (_, at)| now.saturating_duration_since(*at) < PROFILE_TTL);
            while self.entries.len() > MAX_CACHED_PROFILES {
                let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                self.entries.remove(&oldest);
            }
        }
    }

    /// Forgets one user, so the next request fetches again.
    pub fn invalidate(&mut self, user_id: &str) {
        self.entries.remove(user_id);
    }

    /// Forgets the profiles to save memory. Fetches that are running go on:
    /// somebody waits for what they bring.
    pub fn forget_known(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
    }

    /// Forgets everything, also what is on its way: the session is over.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.inflight.clear();
    }

    /// A ticket if the caller may fetch, `None` if a fetch is already
    /// running. With `force` a new fetch starts anyway and replaces it, since
    /// the running one may have read data from before a change.
    pub fn begin_fetch(&mut self, user_id: &str, force: bool) -> Option<u64> {
        if !force && self.inflight.contains_key(user_id) {
            return None;
        }
        self.last_ticket += 1;
        self.inflight.insert(user_id.to_owned(), self.last_ticket);
        Some(self.last_ticket)
    }

    /// A preview must obey the same session and refresh boundaries as the final result.
    pub(crate) fn is_current(&self, user_id: &str, ticket: u64) -> bool {
        self.inflight.get(user_id) == Some(&ticket)
    }

    /// Ends a fetch. `false` means its result is outdated and must be dropped:
    /// a newer fetch replaced it, or the cache was cleared (logout).
    pub fn end_fetch(&mut self, user_id: &str, ticket: u64) -> bool {
        if !self.is_current(user_id, ticket) {
            return false;
        }
        self.inflight.remove(user_id);
        true
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ALICE: &str = "@alice:example.org";
    const BOB: &str = "@bob:example.org";

    fn old_client_sample() -> Value {
        json!({
            "v": 1,
            "nameStyle": { "font": "serif", "color": "#ff00aa", "bold": true },
            "card": {
                "from": "#112233", "to": "#445566", "angle": 90, "accent": "#ff00aa",
                "bannerMxc": "mxc://example.org/AbCd123", "bannerPos": { "x": 50, "y": 20, "zoom": 1.5 }
            },
            "nameplate": { "preset": "aurora", "flow": true },
            "status": "dnd",
            "shownBadges": ["g.star", "c.0w169j7w2jh.lq3x8f2k9a1b"],
            "bio": "hello there",
            "about": { "pronouns": "they/them", "age": "30" },
            "interests": ["music", "games"],
            "links": [{ "kind": "github", "url": "https://github.com/octocat" }],
            "activity": { "kind": "music", "text": "Daft Punk", "detail": "Discovery" },
            "cardLayout": { "layout": "expanded", "hidden": ["links"], "glass": true },
            "clientVersion": "1.5.1"
        })
    }

    #[test]
    fn parses_an_old_client_profile() {
        let profile = DiddyProfile::from_json(&old_client_sample()).unwrap();
        assert_eq!(profile.name_color(), Some("#ff00aa"));
        let style = profile.name_style.as_ref().unwrap();
        assert_eq!(style.font.as_deref(), Some("serif"));
        assert_eq!(style.bold, Some(true));
        let card = profile.card.as_ref().unwrap();
        assert_eq!(
            card.banner_mxc.as_deref(),
            Some("mxc://example.org/AbCd123")
        );
        assert_eq!(card.angle, Some(90.));
        assert_eq!(
            card.banner_pos,
            Some(ImagePos {
                x: 50.,
                y: 20.,
                zoom: 1.5
            })
        );
        assert_eq!(profile.status, Some(ProfileStatus::Dnd));
        assert_eq!(profile.shown_badges.len(), 2);
        assert_eq!(profile.bio.as_deref(), Some("hello there"));
        assert_eq!(profile.about.as_ref().unwrap().facts().len(), 2);
        assert_eq!(profile.links[0].kind, "github");
        assert_eq!(
            profile.activity.as_ref().unwrap().detail.as_deref(),
            Some("Discovery")
        );
        assert_eq!(profile.client_version.as_deref(), Some("1.5.1"));
        // kept for the write-back, not interpreted
        assert!(profile.extra.contains_key("nameplate"));
        assert!(profile.extra.contains_key("cardLayout"));
    }

    #[test]
    fn writing_back_keeps_everything_the_old_client_wrote() {
        let sample = old_client_sample();
        let written = DiddyProfile::from_json(&sample).unwrap().to_json();
        let mut expected = sample;
        expected["card"]["bannerPos"] = json!({ "x": 50, "y": 20, "zoom": 2, "zoomPercent": 150 });
        assert_eq!(written, expected);
    }

    /// Synapse refuses the event otherwise: "Bad JSON value: float".
    #[test]
    fn only_whole_numbers_are_written() {
        let profile = DiddyProfile::from_json(&json!({
            "v": 1,
            "nameStyle": { "gradient": { "from": "#112233", "to": "#445566", "angle": 12.5 } },
            "card": {
                "from": "#112233", "angle": 90.0, "bannerMxc": "mxc://example.org/a",
                "bannerPos": { "x": 12.3, "y": 0.0, "zoom": 2.0 },
            },
            "nameplate": {
                "imageMxc": "mxc://example.org/b",
                "imagePos": { "x": 33.33, "y": 66.67, "zoom": 1.25 },
            },
            "effect": { "layers": [{ "mxc": "mxc://example.org/c", "start": 0.0, "w": 1e300 }] },
        }))
        .unwrap();
        let written = profile.to_json();
        assert_eq!(
            written,
            json!({
                "v": 1,
                "nameStyle": { "gradient": { "from": "#112233", "to": "#445566", "angle": 13 } },
                "card": {
                    "from": "#112233", "angle": 90, "bannerMxc": "mxc://example.org/a",
                    "bannerPos": { "x": 12, "y": 0, "zoom": 2 },
                },
                "nameplate": {
                    "imageMxc": "mxc://example.org/b",
                    "imagePos": { "x": 33, "y": 67, "zoom": 1, "zoomPercent": 125 },
                },
                "effect": { "layers": [
                    { "mxc": "mxc://example.org/c", "start": 0, "w": 9_007_199_254_740_991_i64 },
                ] },
            })
        );
        // What is written once stays as it is.
        let read = DiddyProfile::from_json(&written).unwrap();
        assert_eq!(read.to_json(), written);
    }

    #[test]
    fn a_position_is_as_exact_as_others_get_it() {
        let pos = |x, y, zoom| ImagePos { x, y, zoom };
        assert_eq!(pos(12.3, 99.6, 1.256).rounded(), pos(12., 100., 1.26));
        assert_eq!(pos(50., 0., 2.).rounded(), pos(50., 0., 2.));
    }

    #[test]
    fn the_exact_zoom_survives_whole_numbers() {
        let zoom = |pos: Value| parse_image_pos(&pos).unwrap().zoom;
        for exact in [1., 1.01, 1.25, 1.5, 2., 2.49, 2.5, 3.] {
            let mut pos = json!({ "x": 50, "y": 50, "zoom": exact });
            whole_numbers(&mut pos);
            assert_eq!(zoom(pos), exact);
        }
        // The previous client changed the zoom and kept what it does not know.
        let changed = json!({ "x": 50, "y": 50, "zoom": 3, "zoomPercent": 150 });
        assert_eq!(zoom(changed), 3.);
    }

    #[test]
    fn only_version_one_profiles_count() {
        assert!(DiddyProfile::from_json(&json!({ "bio": "x" })).is_none());
        assert!(DiddyProfile::from_json(&json!({ "v": 2 })).is_none());
        assert!(DiddyProfile::from_json(&json!({})).is_none());
        assert!(DiddyProfile::from_json(&json!([1])).is_none());
        assert_eq!(
            DiddyProfile::from_json(&json!({ "v": 1 })).unwrap(),
            DiddyProfile::default()
        );
    }

    #[test]
    fn hostile_values_are_dropped() {
        let profile = DiddyProfile::from_json(&json!({
            "v": 1,
            "nameStyle": { "color": "url(javascript:alert(1))", "font": "comic" },
            "card": { "from": "red", "bannerMxc": "https://evil.example/x.png" },
            "status": "away",
            "links": [
                { "kind": "github", "url": "https://evil.example/octocat" },
                { "kind": "web", "url": "http://insecure.example" },
                { "kind": "web", "url": "https://user:pw@example.org/" },
                { "kind": "web", "url": "https://example.org/ok" }
            ],
            "clientVersion": "1.0.0<script>"
        }))
        .unwrap();
        assert_eq!(profile.name_style, None);
        assert_eq!(profile.card, None);
        assert_eq!(profile.status, None);
        assert_eq!(profile.links.len(), 1);
        assert_eq!(profile.links[0].url, "https://example.org/ok");
        assert_eq!(profile.client_version, None);
    }

    #[test]
    fn colours_are_normalised() {
        assert_eq!(safe_color("#ABC").as_deref(), Some("#aabbcc"));
        assert_eq!(safe_color(" #FF00AA ").as_deref(), Some("#ff00aa"));
        assert_eq!(safe_color("#ff00aa80").as_deref(), Some("#ff00aa80"));
        for bad in [
            "ff00aa",
            "#ff00a",
            "#gg0000",
            "rgb(0,0,0)",
            "",
            "#ff00aa80ff00aa00",
        ] {
            assert_eq!(safe_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn mxc_urls_must_be_plain() {
        assert!(safe_mxc("mxc://example.org/abc_DEF-1").is_some());
        assert!(safe_mxc("mxc://example.org/abc/def").is_none());
        assert!(safe_mxc("mxc://exa mple.org/abc").is_none());
        assert!(safe_mxc("mxc:///abc").is_none());
        assert!(safe_mxc("https://example.org/abc").is_none());
    }

    #[test]
    fn text_limits_match_the_old_client() {
        let long = "x".repeat(300);
        let profile = DiddyProfile::from_json(&json!({ "v": 1, "bio": long })).unwrap();
        assert_eq!(profile.bio.unwrap().chars().count(), 160);
        let profile = DiddyProfile::from_json(&json!({
            "v": 1,
            "about": { "age": "123456789", "work": "a\nb" },
            "interests": ["a", "a", "b"]
        }))
        .unwrap();
        assert_eq!(
            profile.about.as_ref().unwrap().age.as_deref(),
            Some("12345678")
        );
        assert_eq!(profile.about.as_ref().unwrap().work.as_deref(), Some("a b"));
        assert_eq!(profile.interests, ["a", "b"]);
    }

    #[test]
    fn at_most_four_badges_are_shown() {
        let profile = DiddyProfile::from_json(
            &json!({ "v": 1, "shownBadges": ["a", "b", "c", "d", "e", "", 5] }),
        )
        .unwrap();
        assert_eq!(profile.shown_badges, ["a", "b", "c", "d"]);
    }

    #[test]
    fn setting_the_name_colour_replaces_a_gradient() {
        let mut profile = DiddyProfile::from_json(&json!({
            "v": 1,
            "nameStyle": { "gradient": { "from": "#ff0000", "to": "#0000ff", "angle": 45 }, "bold": true }
        }))
        .unwrap();
        assert_eq!(profile.name_color(), Some("#ff0000"));
        profile.set_name_color(Some("#00FF00"));
        assert_eq!(profile.name_color(), Some("#00ff00"));
        assert_eq!(
            profile.to_json()["nameStyle"],
            json!({ "color": "#00ff00", "bold": true })
        );
        profile.set_name_color(None);
        profile.name_style.as_mut().unwrap().bold = None;
        profile.set_name_color(None);
        assert!(profile.name_style.is_none());
        assert_eq!(profile.to_json(), json!({ "v": 1 }));
        // invalid input clears rather than writes junk
        profile.set_name_color(Some("blue"));
        assert_eq!(profile.name_color(), None);
    }

    #[test]
    fn banner_changes_reset_the_focal_point() {
        let mut profile = DiddyProfile::from_json(&old_client_sample()).unwrap();
        profile.set_banner(Some("mxc://example.org/AbCd123"));
        assert!(profile.card.as_ref().unwrap().banner_pos.is_some());
        profile.set_banner(Some("mxc://example.org/Other"));
        assert!(profile.card.as_ref().unwrap().banner_pos.is_none());
        profile.set_banner(Some("not a url"));
        assert_eq!(profile.banner_mxc(), None);
        assert_eq!(
            profile.card.as_ref().unwrap().from.as_deref(),
            Some("#112233")
        );
    }

    #[test]
    fn status_from_presence_round_trips_as_text() {
        for presence in [
            Presence::Online,
            Presence::Idle,
            Presence::DoNotDisturb,
            Presence::Invisible,
        ] {
            let status = ProfileStatus::from_presence(presence);
            assert_eq!(ProfileStatus::parse(status.as_str()), Some(status));
        }
    }

    #[test]
    fn image_uploads_reject_svg_and_unknown_files() {
        assert_eq!(
            ImageUpload::from_bytes(b"\x89PNG\r\n\x1a\n....".to_vec())
                .unwrap()
                .mime,
            "image/png"
        );
        assert!(ImageUpload::from_bytes(b"<svg xmlns=''/>".to_vec()).is_err());
        assert!(ImageUpload::from_bytes(Vec::new()).is_err());
        let mut big = b"GIF89a".to_vec();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(ImageUpload::from_bytes(big).is_err());
    }

    #[test]
    fn the_own_profile_survives_the_account_data() {
        let old = json!({ "ts": 3, "future": 1 });
        let content = with_my_profile(&old, json!({ "v": 1, "bio": "x" }), 5);
        assert_eq!(content["ts"], 5);
        assert_eq!(content["future"], 1);
        let profile = parse_my_profile(&content).unwrap();
        assert_eq!(profile.bio.as_deref(), Some("x"));
        assert_eq!(parse_my_profile(&json!({ "v": 1, "profile": [] })), None);
        assert_eq!(parse_my_profile(&json!({})), None);
    }

    #[test]
    fn an_oversized_public_profile_is_dropped() {
        assert!(public_profile(&json!({ "v": 1, "bio": "x" })).is_some());
        let big = json!({ "v": 1, "x": "x".repeat(MAX_CONTENT_CHARS) });
        assert_eq!(public_profile(&big), None);
    }

    #[test]
    fn owner_tags_match_the_old_client() {
        assert_eq!(owner_tag(ALICE), "0w169j7w2jh");
        assert_eq!(owner_tag(BOB), "142l88jqz4a");
        assert_eq!(owner_tag("@ünï:example.org"), "0oh26pesh9k");
    }

    #[test]
    fn badge_ids_name_their_owner() {
        let id = format!("c.{}.lq3x8f2k9a1b", owner_tag(ALICE));
        assert_eq!(badge_id_owner_tag(&id), Some(owner_tag(ALICE).as_str()));
        assert_eq!(badge_id_owner_tag("c.lq3x8f2k9a1b"), None);
    }

    #[test]
    fn global_badges_have_valid_colours() {
        for (id, _, emoji, color) in GLOBAL_BADGES {
            assert!(id.starts_with("g."));
            assert!(!emoji.is_empty());
            assert!(safe_color(color).is_some(), "{id}");
        }
        assert!(global_badge("g.star").is_some());
        assert!(global_badge("g.nope").is_none());
    }

    #[test]
    fn typed_links_get_their_kind_from_the_host() {
        let link = Link::from_url(" github.com/octocat ").unwrap();
        assert_eq!(
            (link.kind.as_str(), link.url.as_str()),
            ("github", "https://github.com/octocat")
        );
        assert_eq!(
            Link::from_url("https://youtu.be/x").unwrap().kind,
            "youtube"
        );
        assert_eq!(Link::from_url("https://example.org").unwrap().kind, "web");
        // Not a lookalike of a known host.
        assert_eq!(Link::from_url("https://notgithub.com").unwrap().kind, "web");
        for bad in [
            "http://example.org",
            "javascript://a.b",
            "https://a@b.org",
            "nonsense",
            "",
        ] {
            assert_eq!(Link::from_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_visible_part_belongs_to_a_banner() {
        let pos = Some(ImagePos {
            x: 20.,
            y: 80.,
            zoom: 1.5,
        });
        let mut profile = DiddyProfile::default();
        profile.set_banner_pos(pos);
        assert_eq!(profile, DiddyProfile::default());
        profile.set_banner(Some("mxc://example.org/a"));
        profile.set_banner_pos(pos);
        assert_eq!(
            profile.to_json()["card"]["bannerPos"],
            json!({ "x": 20, "y": 80, "zoom": 2, "zoomPercent": 150 })
        );
        profile.set_banner(Some("mxc://example.org/b"));
        assert_eq!(profile.banner_pos(), None);
    }

    #[test]
    fn typed_facts_interests_and_activities_are_stored_like_received_ones() {
        let mut profile = DiddyProfile::default();
        profile.set_about(&About {
            location: Some(" Berlin\nMitte ".into()),
            age: Some("123456789".into()),
            work: Some("  ".into()),
            ..About::default()
        });
        profile.interests = typed_interests("music, , games,music,\u{202e}");
        profile.activity = Activity::typed("game", " Chess ", "");
        assert_eq!(
            profile.to_json(),
            json!({
                "v": 1,
                "about": { "location": "Berlin Mitte", "age": "12345678" },
                "interests": ["music", "games"],
                "activity": { "kind": "game", "text": "Chess" }
            })
        );
        assert_eq!(
            DiddyProfile::from_json(&profile.to_json()),
            Some(profile.clone())
        );
        let many: Vec<String> = (0..40).map(|n| n.to_string()).collect();
        assert_eq!(typed_interests(&many.join(",")).len(), MAX_INTERESTS);
        assert_eq!(Activity::typed("game", " ", "Blitz"), None);
        assert_eq!(Activity::typed("flying", "Kite", ""), None);
        profile.set_about(&About::default());
        assert_eq!(profile.about, None);
    }

    #[test]
    fn pronouns_are_set_and_cleared_without_touching_other_facts() {
        let mut profile = DiddyProfile::default();
        profile.set_pronouns(" they/them ");
        assert_eq!(
            profile.about.as_ref().and_then(|a| a.pronouns.as_deref()),
            Some("they/them")
        );
        profile.set_pronouns("  ");
        assert!(profile.about.is_none());
        profile.about = Some(About {
            work: Some("Diddy".into()),
            pronouns: Some("x".into()),
            ..About::default()
        });
        profile.set_pronouns("");
        assert_eq!(profile.about.unwrap().work.as_deref(), Some("Diddy"));
    }

    #[test]
    fn picked_files_must_be_small_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("a.gif");
        std::fs::write(&picture, b"GIF89a....").unwrap();
        assert_eq!(ImageUpload::read(&picture).unwrap().mime, "image/gif");

        let text = dir.path().join("a.png");
        std::fs::write(&text, b"not a picture").unwrap();
        assert!(ImageUpload::read(&text).is_err());

        let large = dir.path().join("large.gif");
        let file = std::fs::File::create(&large).unwrap();
        file.set_len(MAX_IMAGE_BYTES as u64 + 1).unwrap();
        let error = ImageUpload::read(&large).unwrap_err();
        assert!(error.contains("too large"), "{error}");

        assert!(ImageUpload::read(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn an_edit_leaves_what_another_device_changed() {
        let stored = json!({ "ts": 1, "profile": {
            "v": 1, "bio": "old", "links": ["new elsewhere"], "interests": ["tea"], "later": 1,
        }});
        let before = json!({ "v": 1, "bio": "old", "links": ["old"], "interests": ["tea"] });
        let after = json!({ "v": 1, "bio": "new", "links": ["old"], "status": "dnd" });
        assert_eq!(
            edit_my_profile(&stored, &before, &after),
            json!({
                "v": 1, "bio": "new", "links": ["new elsewhere"], "status": "dnd", "later": 1,
            })
        );
        // Nothing is stored here yet: the one before was read elsewhere.
        for nothing in [json!({}), json!({ "profile": null })] {
            assert_eq!(edit_my_profile(&nothing, &before, &after), after);
        }
    }

    // --- cache ---------------------------------------------------------------

    fn user(id: &str, bio: &str) -> UserProfile {
        UserProfile {
            user_id: id.into(),
            diddy: Some(DiddyProfile {
                bio: Some(bio.into()),
                ..DiddyProfile::default()
            }),
            ..UserProfile::default()
        }
    }

    #[test]
    fn cache_entries_expire_and_can_be_invalidated() {
        let start = Instant::now();
        let ttl = Duration::from_secs(60);
        let mut cache = ProfileCache::default();
        assert!(cache.fresh(ALICE, start, ttl).is_none());
        cache.insert(user(ALICE, "a"), start);
        cache.insert(user(BOB, "b"), start);
        assert!(
            cache
                .fresh(ALICE, start + Duration::from_secs(59), ttl)
                .is_some()
        );
        assert!(cache.fresh(ALICE, start + ttl, ttl).is_none());
        cache.invalidate(ALICE);
        assert!(cache.fresh(ALICE, start, ttl).is_none());
        assert!(cache.fresh(BOB, start, ttl).is_some());
        cache.clear();
        assert!(cache.fresh(BOB, start, ttl).is_none());
    }

    #[test]
    fn one_fetch_per_user_at_a_time() {
        let mut cache = ProfileCache::default();
        let first = cache.begin_fetch(ALICE, false).unwrap();
        assert_eq!(cache.begin_fetch(ALICE, false), None);
        assert!(cache.begin_fetch(BOB, false).is_some());
        assert!(cache.end_fetch(ALICE, first));
        assert!(cache.begin_fetch(ALICE, false).is_some());
    }

    #[test]
    fn outdated_fetches_are_dropped() {
        let mut cache = ProfileCache::default();
        let old = cache.begin_fetch(ALICE, false).unwrap();
        let forced = cache.begin_fetch(ALICE, true).unwrap();
        assert!(!cache.is_current(ALICE, old));
        assert!(cache.is_current(ALICE, forced));
        assert!(!cache.end_fetch(ALICE, old));
        assert!(cache.end_fetch(ALICE, forced));

        // Still running at logout: its result belongs to the old session.
        let running = cache.begin_fetch(BOB, false).unwrap();
        cache.clear();
        assert!(!cache.is_current(BOB, running));
        assert!(!cache.end_fetch(BOB, running));
    }

    #[test]
    fn saving_memory_keeps_what_is_on_its_way() {
        let (now, ttl) = (Instant::now(), Duration::from_secs(60));
        let mut cache = ProfileCache::default();
        cache.insert(user(BOB, "b"), now);
        let running = cache.begin_fetch(ALICE, false).unwrap();
        cache.forget_known();
        assert!(cache.fresh(BOB, now, ttl).is_none());
        assert!(cache.is_current(ALICE, running));
        assert!(cache.end_fetch(ALICE, running));
    }

    #[test]
    fn name_falls_back_to_the_user_id() {
        let mut profile = UserProfile {
            user_id: ALICE.into(),
            ..UserProfile::default()
        };
        assert_eq!(profile.name(), "alice");
        profile.display_name = Some("  ".into());
        assert_eq!(profile.name(), "alice");
        profile.display_name = Some("Alice A".into());
        assert_eq!(profile.name(), "Alice A");
    }

    #[test]
    fn every_built_in_badge_has_a_label() {
        for (id, name, ..) in GLOBAL_BADGES {
            assert_eq!(global_badge_label(id), Some(name), "{id}");
        }
    }
}
