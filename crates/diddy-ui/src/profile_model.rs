//! Pure logic behind profiles in the UI: the colour of a name, the presence a
//! profile card shows and what saving the profile editor changes.

use diddy_core::profile::{
    About, Activity, Gradient, ImagePos, MAX_LINKS, MAX_SHOWN_BADGES, NameStyle, safe_color,
    typed_interests,
};
use diddy_core::profile_decor::Decorations;
use diddy_core::profile_layout::{CardLayoutSettings, card_layout};
use diddy_core::{
    AvatarUpdate, DiddyProfile, ImageUpload, Link, Presence, ProfileStatus, ProfileUpdate,
    UserProfile,
};
use gpui::{Hsla, Rgba, rgb};

use crate::onboarding_profile_model::NAME_FONTS;
use crate::theme::Theme;

/// WCAG AA for normal text. A chosen name colour is adjusted until it has it.
pub const MIN_CONTRAST: f32 = 4.5;

/// Name colours offered in the editor, besides typing a hex value.
pub const COLOR_PRESETS: [&str; 8] = [
    "#e5517c", "#e5604d", "#f08a3c", "#f0c060", "#5cc46a", "#4fd1c5", "#5bb6e8", "#9b7bff",
];

/// A profile colour (`#rgb`, `#rrggbb`, `#rrggbbaa`) as an opaque colour.
/// Alpha is dropped: a see-through name would be unreadable.
pub fn parse_color(value: &str) -> Option<Hsla> {
    let hex = safe_color(value)?;
    let digits = u32::from_str_radix(hex.get(1..7)?, 16).ok()?;
    Some(rgb(digits).into())
}

fn luminance(color: Hsla) -> f32 {
    let color = Rgba::from(color);
    use crate::sender_model::to_linear as linear;
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

/// WCAG contrast ratio of two opaque colours, 1 to 21.
pub fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color`, made lighter (dark theme) or darker (light theme) until text in it
/// is readable on the timeline and on the profile card. Hue stays.
pub fn readable(color: Hsla, theme: &Theme) -> Hsla {
    let color = readable_on(color, &[theme.background, theme.popover], theme.dark);
    if theme.monochrome {
        color.grayscale()
    } else {
        color
    }
}

pub(crate) fn readable_on(mut color: Hsla, surfaces: &[Hsla], dark: bool) -> Hsla {
    let step = if dark { 0.02 } else { -0.02 };
    let enough = |color| {
        surfaces
            .iter()
            .all(|surface| contrast_ratio(color, *surface) >= MIN_CONTRAST)
    };
    while !enough(color) {
        let next = (color.l + step).clamp(0., 1.);
        if next == color.l {
            break;
        }
        color.l = next;
    }
    color
}

pub fn name_color(user_id: &str, profile: Option<&UserProfile>, theme: &Theme) -> Hsla {
    match profile
        .and_then(UserProfile::name_color)
        .and_then(parse_color)
    {
        Some(custom) => readable(custom, theme),
        None => theme.user_color(user_id),
    }
}

/// What the dot on a profile card shows. Matrix has no Do Not Disturb, so
/// Diddy users announce it in their profile; it never overrides "offline".
pub fn shown_presence(
    matrix: Option<Presence>,
    profile: Option<ProfileStatus>,
) -> Option<Presence> {
    match (matrix, profile) {
        (Some(Presence::Invisible), _) => Some(Presence::Invisible),
        (_, Some(ProfileStatus::Dnd)) => Some(Presence::DoNotDisturb),
        (matrix, _) => matrix,
    }
}

pub fn presence_label(presence: Presence) -> &'static str {
    match presence {
        Presence::Online => diddy_i18n::t!("Online"),
        Presence::Idle => diddy_i18n::t!("Idle"),
        Presence::DoNotDisturb => diddy_i18n::t!("Do not disturb"),
        Presence::Invisible => diddy_i18n::t!("Offline"),
    }
}

#[derive(Clone, Debug, Default)]
pub enum PictureEdit {
    #[default]
    Keep,
    Remove,
    Replace(ImageUpload),
}

/// Keep the unsaved header colours separate from the banner and its crop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeaderForm {
    pub from: String,
    pub to: String,
    pub angle: String,
    pub accent: String,
}

impl HeaderForm {
    fn from_profile(profile: Option<&DiddyProfile>) -> Self {
        let Some(card) = profile.and_then(|p| p.card.as_ref()) else {
            return Self::default();
        };
        Self {
            from: card.from.clone().unwrap_or_default(),
            to: card.to.clone().unwrap_or_default(),
            angle: card.angle.map(format_angle).unwrap_or_default(),
            accent: card.accent.clone().unwrap_or_default(),
        }
    }

    fn apply(&self, profile: &mut DiddyProfile) -> Result<(), String> {
        let colour = |text: &str| {
            (!text.trim().is_empty())
                .then(|| {
                    safe_color(text).ok_or(diddy_i18n::t!(
                        "Enter a header or accent colour like #7aa2f7."
                    ))
                })
                .transpose()
        };
        let angle = self.angle.trim();
        let angle = if angle.is_empty() {
            None
        } else {
            Some(
                angle
                    .parse::<f64>()
                    .ok()
                    .filter(|n| (0. ..=360.).contains(n))
                    .ok_or(diddy_i18n::t!("Enter a header angle between 0 and 360."))?,
            )
        };
        let mut card = profile.card.clone().unwrap_or_default();
        card.from = colour(&self.from)?;
        card.to = colour(&self.to)?;
        card.angle = angle;
        card.accent = colour(&self.accent)?;
        profile.card = (card != Default::default()).then_some(card);
        Ok(())
    }
}

/// The fields of the profile editor.
#[derive(Clone, Debug, Default)]
pub struct ProfileForm {
    pub name: String,
    /// Hex colour; empty for the automatic colour.
    pub color: String,
    pub bio: String,
    pub pronouns: String,
    pub facts: FactsForm,
    /// Separated with commas.
    pub interests: String,
    pub activity: ActivityForm,
    /// One URL per row of the editor.
    pub links: Vec<String>,
    /// Ids of the badges shown next to the name, in order.
    pub shown_badges: Vec<String>,
    /// The card layout, look and modules of the Layout tab.
    pub layout: CardLayoutSettings,
    pub style: StyleForm,
    pub avatar: PictureEdit,
    pub banner: PictureEdit,
    /// The visible part of the banner the editor shows, stored or picked.
    pub banner_pos: Option<ImagePos>,
    pub header: HeaderForm,
    pub share_version: bool,
    /// The chosen or imported nameplate, profile effect and frame.
    pub decor: Decorations,
}

/// The facts of the About tab; the pronouns are with the name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FactsForm {
    pub location: String,
    pub age: String,
    pub education: String,
    pub work: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityForm {
    /// One of [`Activity::KINDS`].
    pub kind: &'static str,
    pub text: String,
    pub detail: String,
}

impl Default for ActivityForm {
    fn default() -> Self {
        Self {
            kind: "custom",
            text: String::new(),
            detail: String::new(),
        }
    }
}

impl ActivityForm {
    fn from_diddy(diddy: Option<&DiddyProfile>) -> Self {
        let Some(activity) = diddy.and_then(|d| d.activity.as_ref()) else {
            return Self::default();
        };
        Self {
            kind: Activity::KINDS
                .into_iter()
                .find(|kind| *kind == activity.kind)
                .unwrap_or("custom"),
            text: activity.text.clone(),
            detail: activity.detail.clone().unwrap_or_default(),
        }
    }

    fn typed(&self) -> Option<Activity> {
        Activity::typed(self.kind, &self.text, &self.detail)
    }
}

/// What the kinds of [`Activity::KINDS`] are called in the editor.
pub fn activity_kind_label(kind: &str) -> &'static str {
    match kind {
        "custom" => diddy_i18n::t!("Other"),
        kind => diddy_core::profile_layout::activity_label(kind),
    }
}

pub const NAME_EFFECTS: [(&str, &str); 4] = [
    ("none", diddy_i18n::t_mark!("None")),
    ("glow", diddy_i18n::t_mark!("Glow")),
    ("shadow", diddy_i18n::t_mark!("Shadow")),
    ("outline", diddy_i18n::t_mark!("Outline")),
];
/// Where a gradient starts when it is switched on.
pub const GRADIENT_FROM: &str = "#7aa2f7";
pub const GRADIENT_TO: &str = "#c084fc";
const GRADIENT_ANGLE: &str = "90";

/// The name style fields of the profile editor: font, effect, weight, slant
/// and a two-stop gradient (the solid colour is [`ProfileForm::color`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyleForm {
    /// One of the ids of [`crate::onboarding_profile_model::NAME_FONTS`].
    pub font: String,
    /// One of the ids of [`NAME_EFFECTS`].
    pub effect: String,
    pub bold: bool,
    pub italic: bool,
    /// A gradient fill instead of the solid colour.
    pub gradient: bool,
    pub from: String,
    pub to: String,
    /// Degrees, as typed.
    pub angle: String,
}

impl Default for StyleForm {
    fn default() -> Self {
        Self {
            font: "default".into(),
            effect: "none".into(),
            bold: false,
            italic: false,
            gradient: false,
            from: GRADIENT_FROM.into(),
            to: GRADIENT_TO.into(),
            angle: GRADIENT_ANGLE.into(),
        }
    }
}

impl StyleForm {
    /// The fields as the editor shows the stored profile.
    pub fn from_profile(profile: &UserProfile) -> Self {
        Self::from_diddy(profile.diddy.as_ref())
    }

    /// The fields for the name style of a Diddy profile, or the defaults.
    pub fn from_diddy(diddy: Option<&DiddyProfile>) -> Self {
        let Some(style) = diddy.and_then(|d| d.name_style.as_ref()) else {
            return Self::default();
        };
        let fallback = Self::default();
        let gradient = style.gradient.as_ref();
        Self {
            font: style.font.clone().unwrap_or(fallback.font),
            effect: style.effect.clone().unwrap_or(fallback.effect),
            bold: style.bold.unwrap_or(false),
            italic: style.italic.unwrap_or(false),
            gradient: gradient.is_some(),
            from: gradient.map_or(fallback.from, |g| g.from.clone()),
            to: gradient.map_or(fallback.to, |g| g.to.clone()),
            angle: gradient
                .and_then(|g| g.angle)
                .map_or(fallback.angle, format_angle),
        }
    }

    /// Writes the fields into the profile's name style, leaving its solid
    /// colour alone; `Err` says what to correct. A style left with nothing is
    /// removed.
    pub fn apply(&self, diddy: &mut DiddyProfile) -> Result<(), String> {
        let font_known = NAME_FONTS.iter().any(|(id, _)| *id == self.font);
        let effect_known = NAME_EFFECTS.iter().any(|(id, _)| *id == self.effect);
        if !font_known || !effect_known {
            return Err(diddy_i18n::t!("Choose one of the listed fonts and effects.").into());
        }
        let gradient = if self.gradient {
            let (Some(from), Some(to)) = (safe_color(&self.from), safe_color(&self.to)) else {
                return Err(diddy_i18n::t!("Enter gradient colours like #7aa2f7.").into());
            };
            let angle = self
                .angle
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|angle| angle.is_finite() && (0. ..=360.).contains(angle))
                .ok_or(diddy_i18n::t!("Enter an angle between 0 and 360."))?;
            Some(Gradient {
                from,
                to,
                angle: Some(angle),
            })
        } else {
            None
        };
        let style = diddy.name_style.get_or_insert_with(NameStyle::default);
        style.font = (self.font != "default").then(|| self.font.clone());
        style.effect = (self.effect != "none").then(|| self.effect.clone());
        style.bold = self.bold.then_some(true);
        style.italic = self.italic.then_some(true);
        style.gradient = gradient;
        if style.is_empty() {
            diddy.name_style = None;
        }
        Ok(())
    }
}

/// 90.0 as `90`, 12.5 as `12.5`.
fn format_angle(angle: f64) -> String {
    if angle.fract() == 0. {
        format!("{}", angle as i64)
    } else {
        format!("{angle}")
    }
}

fn one_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

impl ProfileForm {
    /// The fields as the editor shows the stored profile.
    pub fn from_profile(profile: &UserProfile) -> Self {
        let diddy = profile.diddy.as_ref();
        let mut form = Self {
            name: one_line(profile.display_name.as_deref().unwrap_or_default()),
            color: profile.name_color().unwrap_or_default().to_owned(),
            bio: one_line(diddy.and_then(|d| d.bio.as_deref()).unwrap_or_default()),
            pronouns: String::new(),
            facts: FactsForm::default(),
            interests: String::new(),
            activity: ActivityForm::default(),
            links: diddy
                .map(|d| d.links.iter().map(|link| link.url.clone()).collect())
                .unwrap_or_default(),
            shown_badges: diddy.map(|d| d.shown_badges.clone()).unwrap_or_default(),
            layout: card_layout(diddy),
            style: StyleForm::from_profile(profile),
            avatar: PictureEdit::Keep,
            banner: PictureEdit::Keep,
            banner_pos: diddy.and_then(DiddyProfile::banner_pos),
            header: HeaderForm::from_profile(diddy),
            share_version: diddy.is_some_and(|p| p.client_version.is_some()),
            decor: Decorations::from_profile(diddy),
        };
        form.fill_about(diddy);
        form
    }

    /// The fields for the pronouns, facts, interests and activity.
    fn fill_about(&mut self, diddy: Option<&DiddyProfile>) {
        let about = diddy.and_then(|d| d.about.clone()).unwrap_or_default();
        self.pronouns = about.pronouns.unwrap_or_default();
        self.facts = FactsForm {
            location: about.location.unwrap_or_default(),
            age: about.age.unwrap_or_default(),
            education: about.education.unwrap_or_default(),
            work: about.work.unwrap_or_default(),
        };
        self.interests = diddy.map(|d| d.interests.join(", ")).unwrap_or_default();
        self.activity = ActivityForm::from_diddy(diddy);
    }

    /// The pronouns and facts as they would be stored.
    fn about(&self) -> About {
        let typed = |text: &String| Some(text.clone());
        About {
            pronouns: typed(&self.pronouns),
            location: typed(&self.facts.location),
            age: typed(&self.facts.age),
            education: typed(&self.facts.education),
            work: typed(&self.facts.work),
        }
        .cleaned()
    }

    /// Puts the facts, interests and activity that differ from `initial` into
    /// the profile. Interests with a comma in them, which the field would
    /// split, stay as they are until someone edits the field.
    fn apply_about(&self, initial: &Self, diddy: &mut DiddyProfile) {
        if self.about() != initial.about() {
            diddy.set_about(&self.about());
        }
        if typed_interests(&self.interests) != typed_interests(&initial.interests) {
            diddy.interests = typed_interests(&self.interests);
        }
        if self.activity.typed() != initial.activity.typed() {
            diddy.activity = self.activity.typed();
        }
    }
}

/// The links for what is in the editor's rows. Rows that are unchanged keep
/// their stored kind; empty rows are dropped.
fn links_of(rows: &[String], stored: &[Link]) -> Result<Vec<Link>, String> {
    let mut links: Vec<Link> = Vec::new();
    for url in rows.iter().map(|url| url.trim()).filter(|u| !u.is_empty()) {
        let link = match stored.iter().find(|link| link.url == url) {
            Some(link) => link.clone(),
            None => Link::from_url(url).ok_or_else(|| {
                diddy_i18n::t!(
                    "“{{url}}” is not an https address like https://github.com/name.",
                    url = url
                )
            })?,
        };
        if !links.iter().any(|other| other.url == link.url) {
            links.push(link);
        }
    }
    links.truncate(MAX_LINKS);
    Ok(links)
}

fn filled(rows: &[String]) -> Vec<&str> {
    rows.iter()
        .map(|row| row.trim())
        .filter(|row| !row.is_empty())
        .collect()
}

/// What saving `form` changes compared with the `stored` profile; `None` if
/// nothing. Parts the user did not touch are left exactly as stored, including
/// a name gradient or line breaks the editor cannot show.
pub fn profile_update(
    stored: &UserProfile,
    form: &ProfileForm,
    presence: Presence,
) -> Result<Option<ProfileUpdate>, String> {
    let initial = ProfileForm::from_profile(stored);
    let name = form.name.trim();
    let display_name = (name != initial.name.trim()).then(|| name.to_owned());

    let before = stored.diddy.clone().unwrap_or_default();
    let mut diddy = before.clone();
    if form.header != initial.header {
        form.header.apply(&mut diddy)?;
    }
    if form.share_version != initial.share_version {
        diddy.client_version = form
            .share_version
            .then(|| env!("CARGO_PKG_VERSION").to_owned());
    }
    if form.style != initial.style {
        form.style.apply(&mut diddy)?;
    }
    let color = form.color.trim();
    // With a gradient the solid colour field is out of play.
    if !form.style.gradient && !color.eq_ignore_ascii_case(&initial.color) {
        if !color.is_empty() && safe_color(color).is_none() {
            return Err(diddy_i18n::t!("Enter a colour like #e5517c, or leave it empty.").into());
        }
        diddy.set_name_color((!color.is_empty()).then_some(color));
    }
    if form.bio.trim() != initial.bio.trim() {
        diddy.set_bio(&form.bio);
    }
    if form.activity.typed().is_none() && !form.activity.detail.trim().is_empty() {
        return Err(diddy_i18n::t!(
            "Enter what you are doing, or clear the details of the activity."
        )
        .into());
    }
    form.apply_about(&initial, &mut diddy);
    if filled(&form.links) != filled(&initial.links) {
        diddy.links = links_of(&form.links, &before.links)?;
    }
    if form.shown_badges != initial.shown_badges {
        diddy.shown_badges = form.shown_badges.clone();
    }
    if form.decor != initial.decor {
        form.decor.apply(&mut diddy);
    }
    if form.layout != initial.layout {
        diddy.set_card_layout(&form.layout);
    }
    let banner = match &form.banner {
        PictureEdit::Keep => {
            if form.banner_pos != initial.banner_pos {
                diddy.set_banner_pos(form.banner_pos);
            }
            None
        }
        PictureEdit::Remove => {
            if diddy.banner_mxc().is_some() {
                diddy.set_banner(None);
            }
            None
        }
        PictureEdit::Replace(image) => Some(image.clone()),
    };
    let diddy = (diddy != before || banner.is_some()).then(|| {
        // The status may have changed since the profile was loaded.
        diddy.status = Some(ProfileStatus::from_presence(presence));
        diddy
    });
    let avatar = match &form.avatar {
        PictureEdit::Keep => None,
        PictureEdit::Remove => stored.avatar_url.is_some().then_some(AvatarUpdate::Remove),
        PictureEdit::Replace(image) => Some(AvatarUpdate::Set(image.clone())),
    };

    if display_name.is_none() && avatar.is_none() && diddy.is_none() {
        return Ok(None);
    }
    Ok(Some(ProfileUpdate {
        display_name,
        avatar,
        banner_pos: form.banner_pos.filter(|_| banner.is_some()),
        banner,
        diddy_before: diddy.is_some().then_some(before),
        diddy,
    }))
}

/// How the profile will look with the unsaved text fields of `form`, for the
/// preview. Pictures that were picked but not uploaded are not part of it.
pub fn preview_profile(stored: &UserProfile, form: &ProfileForm) -> UserProfile {
    let mut profile = stored.clone();
    let name = form.name.trim();
    profile.display_name = (!name.is_empty()).then(|| name.to_owned());
    let mut diddy = profile.diddy.take().unwrap_or_default();
    let initial = ProfileForm::from_profile(stored);
    // A half-typed gradient or angle is left out until it is valid.
    let _ = form.header.apply(&mut diddy);
    diddy.client_version = form
        .share_version
        .then(|| env!("CARGO_PKG_VERSION").to_owned());
    if form.style != initial.style {
        let mut styled = diddy.clone();
        if form.style.apply(&mut styled).is_ok() {
            diddy = styled;
        }
    }
    let color = form.color.trim();
    if !form.style.gradient && !color.eq_ignore_ascii_case(&initial.color) {
        diddy.set_name_color((!color.is_empty()).then_some(color));
    }
    diddy.set_bio(&form.bio);
    form.apply_about(&initial, &mut diddy);
    // A half-typed address is left out until it is one.
    diddy.links = form
        .links
        .iter()
        .filter_map(|url| Link::from_url(url))
        .collect();
    diddy.shown_badges = form.shown_badges.clone();
    diddy.set_card_layout(&form.layout);
    form.decor.apply(&mut diddy);
    match form.banner {
        PictureEdit::Keep => diddy.set_banner_pos(form.banner_pos),
        PictureEdit::Remove => diddy.set_banner(None),
        PictureEdit::Replace(_) => {}
    }
    profile.diddy = Some(diddy);
    if matches!(form.avatar, PictureEdit::Remove) {
        profile.avatar_url = None;
    }
    // Shown badges first, in the chosen order.
    profile.badges.sort_by_key(|badge| {
        form.shown_badges
            .iter()
            .position(|id| *id == badge.id)
            .unwrap_or(usize::MAX)
    });
    profile
}

/// Shows or hides a badge next to the name. `false` if no more fit.
pub fn toggle_badge(shown: &mut Vec<String>, id: &str) -> bool {
    if let Some(at) = shown.iter().position(|other| other == id) {
        shown.remove(at);
    } else if shown.len() < MAX_SHOWN_BADGES {
        shown.push(id.to_owned());
    } else {
        return false;
    }
    true
}

pub const PROFILE_FILE_KIND: &str = "diddy-profile-customization";
/// The suggested name of the exported file.
pub const PROFILE_FILE_NAME: &str = "diddy-profile.json";
/// An exported profile is a few kilobytes; anything much bigger is not one.
pub const MAX_PROFILE_FILE_BYTES: usize = 256 * 1024;

/// The profile without what must not travel between accounts: the chosen
/// status (per account and moment) and the version of the client.
fn portable(mut profile: DiddyProfile) -> DiddyProfile {
    profile.status = None;
    profile.client_version = None;
    profile
}

/// The text of `diddy-profile.json` for what the editor shows: the stored
/// profile with the unsaved fields of `form`. Pictures stay references to the
/// media on the server they were uploaded to.
pub fn export_profile(stored: &UserProfile, form: &ProfileForm) -> String {
    let profile = preview_profile(stored, form).diddy.unwrap_or_default();
    let file = serde_json::json!({
        "kind": PROFILE_FILE_KIND,
        "v": 1,
        "profile": portable(profile).to_json(),
    });
    serde_json::to_string_pretty(&file).unwrap_or_default()
}

/// Reads the text of a file back into a profile. The file is untrusted: it
/// goes through the same sanitiser as profiles from other accounts.
pub fn import_profile(text: &str) -> Result<DiddyProfile, String> {
    if text.len() > MAX_PROFILE_FILE_BYTES {
        return Err(diddy_i18n::t!("This file is too big to be a Diddy profile.").into());
    }
    let raw: serde_json::Value = serde_json::from_str(text).map_err(|_| {
        diddy_i18n::t!("This is not a Diddy profile file (not valid JSON).").to_owned()
    })?;
    // The wrapper written by `export_profile`, or a bare profile object.
    let candidate = if raw.get("kind").and_then(|kind| kind.as_str()) == Some(PROFILE_FILE_KIND) {
        raw.get("profile").unwrap_or(&serde_json::Value::Null)
    } else {
        &raw
    };
    let profile = DiddyProfile::from_json(candidate)
        .map(portable)
        .ok_or_else(|| diddy_i18n::t!("This is not a Diddy profile file.").to_owned())?;
    if profile == DiddyProfile::default() {
        return Err(diddy_i18n::t!("The file contains no profile settings.").into());
    }
    Ok(profile)
}

impl ProfileForm {
    pub fn apply_import(&mut self, profile: &DiddyProfile) {
        self.header = HeaderForm::from_profile(Some(profile));
        self.color = profile.name_color().unwrap_or_default().to_owned();
        self.bio = one_line(profile.bio.as_deref().unwrap_or_default());
        self.fill_about(Some(profile));
        self.links = profile.links.iter().map(|link| link.url.clone()).collect();
        self.shown_badges = profile.shown_badges.clone();
        self.style = StyleForm::from_diddy(Some(profile));
        self.layout = card_layout(Some(profile));
        self.decor = Decorations::from_profile(Some(profile));
    }

    /// "Reset to default": no colour, name style, card layout, bio, facts,
    /// interests, activity, links or shown badges.
    pub fn reset_customisation(&mut self) {
        self.apply_import(&DiddyProfile::default());
    }

    /// Whether there is nothing left for "Reset to default" to clear.
    pub fn is_default(&self) -> bool {
        self.color.trim().is_empty()
            && self.header == HeaderForm::default()
            && self.bio.trim().is_empty()
            && self.about() == About::default()
            && typed_interests(&self.interests).is_empty()
            && self.activity.typed().is_none()
            && filled(&self.links).is_empty()
            && self.shown_badges.is_empty()
            && self.style == StyleForm::default()
            && self.layout == CardLayoutSettings::default()
            && self.decor == Decorations::default()
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::profile::Gradient;
    use diddy_core::{Badge, DiddyProfile};

    use super::*;
    use crate::theme::brand;

    fn themes() -> [Theme; 2] {
        [Theme::light(Some(brand())), Theme::dark(Some(brand()))]
    }

    fn with_color(color: &str) -> UserProfile {
        let mut diddy = DiddyProfile::default();
        diddy.set_name_color(Some(color));
        UserProfile {
            user_id: "@alice:example.org".into(),
            diddy: Some(diddy),
            ..UserProfile::default()
        }
    }

    #[test]
    fn parses_profile_colours() {
        assert_eq!(parse_color("#ff0000"), Some(rgb(0xff0000).into()));
        assert_eq!(parse_color(" #F00 "), Some(rgb(0xff0000).into()));
        // Alpha is dropped.
        assert_eq!(parse_color("#ff000000"), Some(rgb(0xff0000).into()));
        for bad in [
            "",
            "red",
            "ff0000",
            "#ff00",
            "#ggg",
            "url(x)",
            "#ff0000ff00",
        ] {
            assert_eq!(parse_color(bad), None, "{bad}");
        }
        for preset in COLOR_PRESETS {
            assert!(parse_color(preset).is_some(), "{preset}");
        }
    }

    #[test]
    fn contrast_ratio_follows_wcag() {
        let (black, white) = (rgb(0x000000).into(), rgb(0xffffff).into());
        assert!((contrast_ratio(black, white) - 21.).abs() < 0.01);
        assert!((contrast_ratio(white, black) - 21.).abs() < 0.01);
        assert!((contrast_ratio(white, white) - 1.).abs() < 0.01);
    }

    #[test]
    fn custom_colours_are_made_readable() {
        for theme in themes() {
            for color in ["#000000", "#ffffff", "#ffff00", "#000080", "#18181b"]
                .into_iter()
                .chain(COLOR_PRESETS)
            {
                let profile = with_color(color);
                let shown = name_color(&profile.user_id, Some(&profile), &theme);
                for surface in [theme.background, theme.popover] {
                    let ratio = contrast_ratio(shown, surface);
                    assert!(
                        ratio >= MIN_CONTRAST,
                        "{color} dark={} ratio={ratio}",
                        theme.dark
                    );
                }
            }
        }
    }

    #[test]
    fn readable_custom_colours_are_kept() {
        let [light, dark] = themes();
        let navy = with_color("#1e3a8a");
        assert_eq!(
            name_color(&navy.user_id, Some(&navy), &light),
            parse_color("#1e3a8a").unwrap()
        );
        let yellow = with_color("#fde047");
        assert_eq!(
            name_color(&yellow.user_id, Some(&yellow), &dark),
            parse_color("#fde047").unwrap()
        );
    }

    #[test]
    fn without_a_custom_colour_the_colour_of_the_id_applies() {
        let plain = UserProfile::default();
        let user = "@carol:example.org";
        for theme in themes() {
            for profile in [None, Some(&plain)] {
                assert_eq!(name_color(user, profile, &theme), theme.user_color(user));
            }
        }
    }

    #[test]
    fn gradient_names_use_the_first_colour() {
        let [_, dark] = themes();
        let mut profile = with_color("#fde047");
        let style = profile
            .diddy
            .as_mut()
            .and_then(|d| d.name_style.as_mut())
            .unwrap();
        style.gradient = Some(Gradient {
            from: "#86efac".into(),
            to: "#0000ff".into(),
            angle: None,
        });
        assert_eq!(
            name_color(&profile.user_id, Some(&profile), &dark),
            parse_color("#86efac").unwrap()
        );
    }

    #[test]
    fn dnd_comes_from_the_profile_but_offline_wins() {
        let dnd = Some(ProfileStatus::Dnd);
        assert_eq!(
            shown_presence(Some(Presence::Idle), dnd),
            Some(Presence::DoNotDisturb)
        );
        assert_eq!(shown_presence(None, dnd), Some(Presence::DoNotDisturb));
        assert_eq!(
            shown_presence(Some(Presence::Invisible), dnd),
            Some(Presence::Invisible)
        );
        assert_eq!(
            shown_presence(Some(Presence::Idle), Some(ProfileStatus::Online)),
            Some(Presence::Idle)
        );
        assert_eq!(shown_presence(None, Some(ProfileStatus::Online)), None);
    }

    fn stored() -> UserProfile {
        let mut profile = with_color("#ff00aa");
        profile.display_name = Some("Alice".into());
        profile.avatar_url = Some("mxc://example.org/avatar".into());
        let diddy = profile.diddy.as_mut().unwrap();
        diddy.bio = Some("line one\nline two".into());
        diddy.set_banner(Some("mxc://example.org/banner"));
        diddy.links = vec![Link {
            kind: "web".into(),
            url: "https://github.com/alice".into(),
        }];
        profile
    }

    fn update_of(profile: &UserProfile, form: &ProfileForm) -> ProfileUpdate {
        profile_update(profile, form, Presence::Online)
            .unwrap()
            .expect("something changed")
    }

    #[test]
    fn an_untouched_form_saves_nothing() {
        for profile in [stored(), UserProfile::default()] {
            let mut form = ProfileForm::from_profile(&profile);
            // The editor always has an empty row to add a link in.
            form.links.push(String::new());
            assert!(
                profile_update(&profile, &form, Presence::Online)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn a_new_name_does_not_rewrite_the_diddy_profile() {
        let profile = stored();
        let mut form = ProfileForm::from_profile(&profile);
        form.name = "  Alicia ".into();
        let update = update_of(&profile, &form);
        assert_eq!(update.display_name.as_deref(), Some("Alicia"));
        assert!(update.diddy.is_none());
        assert!(update.avatar.is_none() && update.banner.is_none());
    }

    #[test]
    fn changing_one_field_keeps_the_others() {
        let profile = stored();
        let mut form = ProfileForm::from_profile(&profile);
        form.color = "#00ff00".into();
        let update = profile_update(&profile, &form, Presence::DoNotDisturb)
            .unwrap()
            .unwrap();
        let diddy = update.diddy.unwrap();
        assert_eq!(diddy.name_color(), Some("#00ff00"));
        assert_eq!(diddy.bio.as_deref(), Some("line one\nline two"));
        assert_eq!(diddy.banner_mxc(), Some("mxc://example.org/banner"));
        assert_eq!(diddy.links[0].kind, "web");
        assert_eq!(diddy.status, Some(ProfileStatus::Dnd));
        assert!(update.display_name.is_none());
    }

    /// A profile with every part of the About tab, as the previous client
    /// writes it.
    fn about_profile() -> UserProfile {
        let mut profile = stored();
        profile.diddy = DiddyProfile::from_json(&serde_json::json!({
            "v": 1,
            "bio": "Hello",
            "about": { "pronouns": "they/them", "location": "Berlin", "age": "27" },
            "interests": ["music", "rock, pop"],
            "activity": { "kind": "game", "text": "Chess", "detail": "Blitz" }
        }));
        profile
    }

    #[test]
    fn the_visible_part_is_saved_for_the_stored_and_for_a_new_banner() {
        let mut stored = stored();
        let pos = |y| ImagePos {
            x: 50.,
            y,
            zoom: 1.,
        };
        let mut diddy = DiddyProfile::default();
        diddy.set_banner(Some("mxc://example.org/banner"));
        diddy.set_banner_pos(Some(pos(10.)));
        stored.diddy = Some(diddy);
        let mut form = ProfileForm::from_profile(&stored);
        assert_eq!(form.banner_pos, Some(pos(10.)));

        form.banner_pos = Some(pos(90.));
        let update = update_of(&stored, &form);
        assert_eq!(update.diddy.unwrap().banner_pos(), Some(pos(90.)));
        assert_eq!(update.banner_pos, None);
        let shown = preview_profile(&stored, &form).diddy.unwrap();
        assert_eq!(shown.banner_pos(), Some(pos(90.)));

        form.banner = PictureEdit::Replace(ImageUpload {
            mime: "image/png".into(),
            data: vec![1],
        });
        assert_eq!(update_of(&stored, &form).banner_pos, Some(pos(90.)));

        form.banner = PictureEdit::Remove;
        assert_eq!(update_of(&stored, &form).diddy.unwrap().banner_pos(), None);
    }

    #[test]
    fn facts_interests_and_activity_are_edited_one_by_one() {
        let stored = about_profile();
        let form = ProfileForm::from_profile(&stored);
        assert!(matches!(
            profile_update(&stored, &form, Presence::Online),
            Ok(None)
        ));
        assert_eq!(form.facts.location, "Berlin");
        assert_eq!(form.interests, "music, rock, pop");
        assert_eq!(form.activity.kind, "game");

        let mut moved = form.clone();
        moved.facts.location = "Hamburg".into();
        moved.facts.work = "Gardener".into();
        let diddy = update_of(&stored, &moved).diddy.unwrap();
        let about = diddy.about.clone().unwrap();
        assert_eq!(about.location.as_deref(), Some("Hamburg"));
        assert_eq!(about.work.as_deref(), Some("Gardener"));
        assert_eq!(about.pronouns.as_deref(), Some("they/them"));
        assert_eq!(about.age.as_deref(), Some("27"));
        // Not touched, so not split at its comma.
        assert_eq!(diddy.interests, ["music", "rock, pop"]);
        assert_eq!(diddy.activity, stored.diddy.as_ref().unwrap().activity);
        let preview = preview_profile(&stored, &moved).diddy.unwrap();
        assert_eq!(preview.about, diddy.about);

        let mut empty = form.clone();
        empty.interests = " , ".into();
        empty.activity = ActivityForm::default();
        empty.facts = FactsForm::default();
        let diddy = update_of(&stored, &empty).diddy.unwrap();
        assert!(diddy.interests.is_empty() && diddy.activity.is_none());
        assert_eq!(diddy.about.unwrap().facts(), [("Pronouns", "they/them")]);
    }

    #[test]
    fn details_without_an_activity_are_refused() {
        let stored = stored();
        let mut form = ProfileForm::from_profile(&stored);
        form.activity.kind = "music";
        assert!(matches!(
            profile_update(&stored, &form, Presence::Online),
            Ok(None)
        ));
        form.activity.detail = "Live".into();
        assert!(profile_update(&stored, &form, Presence::Online).is_err());
        form.activity.text = "Legacy".into();
        let activity = update_of(&stored, &form).diddy.unwrap().activity.unwrap();
        assert_eq!(
            (
                activity.kind.as_str(),
                activity.text.as_str(),
                activity.detail.as_deref()
            ),
            ("music", "Legacy", Some("Live"))
        );
    }

    #[test]
    fn the_about_fields_travel_with_an_export_and_are_reset() {
        let stored = about_profile();
        let form = ProfileForm::from_profile(&stored);
        let imported = import_profile(&export_profile(&stored, &form)).unwrap();
        let mut other = ProfileForm::from_profile(&UserProfile::default());
        assert!(other.is_default());
        other.apply_import(&imported);
        assert_eq!(
            (&other.facts, &other.activity),
            (&form.facts, &form.activity)
        );
        assert!(!other.is_default());
        other.reset_customisation();
        assert!(other.is_default());
        assert_eq!(other.interests, "");
    }

    #[test]
    fn colour_bio_banner_and_picture_can_be_cleared() {
        let profile = stored();
        let mut form = ProfileForm::from_profile(&profile);
        form.color = String::new();
        form.bio = "  ".into();
        form.links = vec![String::new()];
        form.banner = PictureEdit::Remove;
        form.avatar = PictureEdit::Remove;
        let update = update_of(&profile, &form);
        assert!(matches!(update.avatar, Some(AvatarUpdate::Remove)));
        let diddy = update.diddy.unwrap();
        assert_eq!(diddy.name_color(), None);
        assert_eq!(diddy.bio, None);
        assert_eq!(diddy.banner_mxc(), None);
        assert!(diddy.links.is_empty());
    }

    #[test]
    fn removing_a_picture_that_is_not_there_saves_nothing() {
        let profile = UserProfile::default();
        let form = ProfileForm {
            avatar: PictureEdit::Remove,
            ..ProfileForm::from_profile(&profile)
        };
        assert!(
            profile_update(&profile, &form, Presence::Online)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn new_links_get_a_kind_and_bad_ones_are_refused() {
        let profile = stored();
        let mut form = ProfileForm::from_profile(&profile);
        form.links.push("gitlab.com/alice".into());
        let links = update_of(&profile, &form).diddy.unwrap().links;
        assert_eq!(links.len(), 2);
        // The stored one keeps its kind, whatever its host says.
        assert_eq!(links[0].kind, "web");
        assert_eq!(links[1].kind, "gitlab");

        form.links.push("http://insecure.example".into());
        assert!(profile_update(&profile, &form, Presence::Online).is_err());
    }

    #[test]
    fn a_new_banner_comes_with_the_stored_profile() {
        let profile = stored();
        let mut form = ProfileForm::from_profile(&profile);
        let image = ImageUpload::from_bytes(b"GIF89a....".to_vec()).unwrap();
        form.banner = PictureEdit::Replace(image);
        let update = update_of(&profile, &form);
        assert!(update.banner.is_some());
        // Without it the core would write a profile with only the banner.
        assert_eq!(update.diddy.unwrap().name_color(), Some("#ff00aa"));
    }

    #[test]
    fn an_invalid_colour_is_refused() {
        let profile = stored();
        let mut form = ProfileForm::from_profile(&profile);
        form.color = "pink".into();
        assert!(profile_update(&profile, &form, Presence::Online).is_err());
    }

    #[test]
    fn at_most_four_badges_can_be_shown() {
        let mut shown = Vec::new();
        for id in ["a", "b", "c", "d"] {
            assert!(toggle_badge(&mut shown, id));
        }
        assert!(!toggle_badge(&mut shown, "e"));
        assert!(toggle_badge(&mut shown, "b"));
        assert!(toggle_badge(&mut shown, "e"));
        assert_eq!(shown, ["a", "c", "d", "e"]);
    }

    #[test]
    fn the_preview_shows_the_unsaved_fields() {
        let mut profile = stored();
        let badge = |id: &str| Badge {
            id: id.into(),
            name: id.into(),
            emoji: None,
            image_mxc: None,
            color: None,
            given_by: None,
        };
        profile.badges = vec![badge("g.one"), badge("g.two")];
        let mut form = ProfileForm::from_profile(&profile);
        form.name = "Alicia".into();
        form.color = "#00ff00".into();
        form.bio = "new".into();
        form.shown_badges = vec!["g.two".into()];
        form.banner = PictureEdit::Remove;
        let preview = preview_profile(&profile, &form);
        assert_eq!(preview.name(), "Alicia");
        assert_eq!(preview.name_color(), Some("#00ff00"));
        assert_eq!(preview.badges[0].id, "g.two");
        let diddy = preview.diddy.unwrap();
        assert_eq!(diddy.bio.as_deref(), Some("new"));
        assert_eq!(diddy.banner_mxc(), None);
    }

    fn styled(font: &str) -> UserProfile {
        let mut profile = with_color("#e5517c");
        let style = profile.diddy.as_mut().unwrap().name_style.as_mut().unwrap();
        style.font = (font != "default").then(|| font.to_owned());
        profile
    }

    #[test]
    fn the_style_fields_show_the_stored_style_or_the_defaults() {
        assert_eq!(
            StyleForm::from_profile(&UserProfile::default()),
            StyleForm::default()
        );
        let mut stored = styled("serif");
        let style = stored.diddy.as_mut().unwrap().name_style.as_mut().unwrap();
        style.effect = Some("glow".into());
        style.bold = Some(true);
        style.gradient = Some(Gradient {
            from: "#112233".into(),
            to: "#445566".into(),
            angle: Some(45.),
        });
        let form = StyleForm::from_profile(&stored);
        assert_eq!(
            (
                form.font.as_str(),
                form.effect.as_str(),
                form.bold,
                form.italic
            ),
            ("serif", "glow", true, false)
        );
        assert!(form.gradient);
        assert_eq!(
            (form.from.as_str(), form.to.as_str(), form.angle.as_str()),
            ("#112233", "#445566", "45")
        );
    }

    #[test]
    fn changing_the_font_keeps_the_colour_and_saves_a_style() {
        let stored = with_color("#e5517c");
        let mut form = ProfileForm::from_profile(&stored);
        form.style.font = "mono".into();
        form.style.bold = true;
        let update = profile_update(&stored, &form, Presence::Online)
            .unwrap()
            .unwrap();
        let diddy = update.diddy.unwrap();
        let style = diddy.name_style.unwrap();
        assert_eq!(style.font.as_deref(), Some("mono"));
        assert_eq!(style.bold, Some(true));
        assert_eq!(style.color.as_deref(), Some("#e5517c"));
        assert!(update.display_name.is_none());
    }

    #[test]
    fn a_gradient_replaces_the_solid_fill_and_back() {
        let stored = with_color("#e5517c");
        let mut form = ProfileForm::from_profile(&stored);
        form.style.gradient = true;
        form.style.from = "#F00".into();
        form.style.angle = "270".into();
        let diddy = profile_update(&stored, &form, Presence::Online)
            .unwrap()
            .unwrap()
            .diddy
            .unwrap();
        let gradient = diddy.name_style.as_ref().unwrap().gradient.clone().unwrap();
        assert_eq!(gradient.from, "#ff0000");
        assert_eq!(gradient.to, GRADIENT_TO);
        assert_eq!(gradient.angle, Some(270.));

        // Back to a solid colour: the gradient goes, the colour field applies.
        let stored = UserProfile {
            diddy: Some(diddy),
            ..stored
        };
        let mut form = ProfileForm::from_profile(&stored);
        form.style.gradient = false;
        form.color = "#00ff00".into();
        let diddy = profile_update(&stored, &form, Presence::Online)
            .unwrap()
            .unwrap()
            .diddy
            .unwrap();
        let style = diddy.name_style.unwrap();
        assert_eq!(style.gradient, None);
        assert_eq!(style.color.as_deref(), Some("#00ff00"));
    }

    #[test]
    fn bad_style_values_are_refused_with_a_reason() {
        let stored = with_color("#e5517c");
        let edit = |change: fn(&mut StyleForm)| {
            let mut form = ProfileForm::from_profile(&stored);
            change(&mut form.style);
            profile_update(&stored, &form, Presence::Online).unwrap_err()
        };
        assert!(edit(|s| s.font = "comic".into()).contains("listed fonts"));
        assert!(edit(|s| s.effect = "sparkle".into()).contains("listed fonts"));
        assert!(
            edit(|s| {
                s.gradient = true;
                s.to = "blue".into();
            })
            .contains("gradient colours")
        );
        for angle in ["", "abc", "361", "-1", "NaN"] {
            let mut form = ProfileForm::from_profile(&stored);
            form.style.gradient = true;
            form.style.angle = angle.into();
            assert!(
                profile_update(&stored, &form, Presence::Online)
                    .unwrap_err()
                    .contains("angle"),
                "{angle}"
            );
        }
    }

    fn customised() -> UserProfile {
        let mut diddy = DiddyProfile::default();
        diddy.set_name_color(Some("#e5517c"));
        diddy.set_bio("Hello");
        diddy.set_pronouns("they/them");
        diddy.links = vec![Link::from_url("https://github.com/alice").unwrap()];
        diddy.shown_badges = vec!["early".into()];
        diddy.status = Some(ProfileStatus::Dnd);
        diddy.client_version = Some("0.1.0".into());
        UserProfile {
            user_id: "@alice:example.org".into(),
            display_name: Some("Alice".into()),
            diddy: Some(diddy),
            ..UserProfile::default()
        }
    }

    #[test]
    fn clearing_every_style_field_removes_the_style() {
        let mut stored = styled("serif");
        stored
            .diddy
            .as_mut()
            .unwrap()
            .name_style
            .as_mut()
            .unwrap()
            .color = None;
        let mut form = ProfileForm::from_profile(&stored);
        form.style = StyleForm::default();
        let diddy = profile_update(&stored, &form, Presence::Online)
            .unwrap()
            .unwrap()
            .diddy
            .unwrap();
        assert_eq!(diddy.name_style, None);
    }

    #[test]
    fn an_untouched_style_saves_nothing_and_the_preview_follows_the_fields() {
        let stored = styled("serif");
        let mut form = ProfileForm::from_profile(&stored);
        assert!(
            profile_update(&stored, &form, Presence::Online)
                .unwrap()
                .is_none()
        );
        form.style.italic = true;
        let preview = preview_profile(&stored, &form);
        assert_eq!(
            preview.diddy.unwrap().name_style.unwrap().italic,
            Some(true)
        );
        // A half-typed angle does not break the preview.
        form.style.gradient = true;
        form.style.angle = "9".repeat(4);
        let preview = preview_profile(&stored, &form);
        assert_eq!(preview.diddy.unwrap().name_style.unwrap().gradient, None);
    }

    #[test]
    fn an_export_comes_back_without_the_status_and_version() {
        let stored = customised();
        let text = export_profile(&stored, &ProfileForm::from_profile(&stored));
        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["kind"], PROFILE_FILE_KIND);
        assert!(file["profile"].get("status").is_none());
        assert!(file["profile"].get("clientVersion").is_none());

        let imported = import_profile(&text).unwrap();
        let mut form = ProfileForm::from_profile(&UserProfile::default());
        form.apply_import(&imported);
        assert_eq!(form.color, "#e5517c");
        assert_eq!(form.bio, "Hello");
        assert_eq!(form.pronouns, "they/them");
        assert_eq!(form.links, ["https://github.com/alice"]);
        assert_eq!(form.shown_badges, ["early"]);
    }

    #[test]
    fn an_export_has_the_unsaved_fields() {
        let stored = customised();
        let mut form = ProfileForm::from_profile(&stored);
        form.bio = "Typed, not saved".into();
        let imported = import_profile(&export_profile(&stored, &form)).unwrap();
        assert_eq!(imported.bio.as_deref(), Some("Typed, not saved"));
    }

    #[test]
    fn a_bare_profile_object_is_accepted_too() {
        let imported = import_profile(r#"{"v":1,"bio":"Hi","status":"dnd"}"#).unwrap();
        assert_eq!(imported.bio.as_deref(), Some("Hi"));
        assert_eq!(imported.status, None);
    }

    #[test]
    fn files_that_are_not_profiles_are_rejected_with_a_reason() {
        let huge = format!(
            r#"{{"v":1,"bio":"{}"}}"#,
            "a".repeat(MAX_PROFILE_FILE_BYTES)
        );
        assert!(import_profile(&huge).unwrap_err().contains("too big"));
        assert!(
            import_profile("not json")
                .unwrap_err()
                .contains("not valid JSON")
        );
        for text in [
            "[]",
            "42",
            r#"{"v":2,"bio":"x"}"#,
            r#"{"kind":"diddy-profile-customization"}"#,
        ] {
            assert_eq!(
                import_profile(text).unwrap_err(),
                "This is not a Diddy profile file.",
                "{text}"
            );
        }
        // Only the status travels in this one, and the status is not carried.
        assert_eq!(
            import_profile(r#"{"v":1,"status":"dnd","clientVersion":"1.0.0"}"#).unwrap_err(),
            "The file contains no profile settings."
        );
    }

    #[test]
    fn an_import_is_sanitised_like_a_foreign_profile() {
        let imported = import_profile(
            r#"{"v":1,"bio":"ok","links":[{"kind":"web","url":"javascript:alert(1)"}],"nameStyle":{"color":"url(x)"}}"#,
        )
        .unwrap();
        assert!(imported.links.is_empty());
        assert_eq!(imported.name_color(), None);
        assert_eq!(imported.bio.as_deref(), Some("ok"));
    }

    #[test]
    fn an_import_replaces_the_customisation_but_keeps_the_name() {
        let stored = customised();
        let mut form = ProfileForm::from_profile(&stored);
        form.apply_import(&import_profile(r#"{"v":1,"bio":"Only a bio"}"#).unwrap());
        assert_eq!(form.name, "Alice");
        assert_eq!(form.bio, "Only a bio");
        assert_eq!(form.color, "");
        assert!(form.links.is_empty() && form.shown_badges.is_empty());
        // Saving it clears what the file left out.
        let update = profile_update(&stored, &form, Presence::Online)
            .unwrap()
            .unwrap();
        let diddy = update.diddy.unwrap();
        assert_eq!(diddy.bio.as_deref(), Some("Only a bio"));
        assert_eq!(diddy.name_color(), None);
        assert!(update.display_name.is_none());
    }

    #[test]
    fn reset_to_default_clears_the_customisation() {
        let stored = customised();
        let mut form = ProfileForm::from_profile(&stored);
        assert!(!form.is_default());
        form.reset_customisation();
        assert!(form.is_default());
        assert_eq!(form.name, "Alice");
        form.links = vec!["  ".into()];
        assert!(form.is_default());
    }

    #[test]
    fn a_layout_change_is_saved_and_shown_in_the_preview() {
        use diddy_core::profile_layout::{CardLayout, CardTheme};
        let stored = with_color("#e5517c");
        let mut form = ProfileForm::from_profile(&stored);
        assert!(
            profile_update(&stored, &form, Presence::Online)
                .unwrap()
                .is_none()
        );
        form.layout.layout = CardLayout::Compact;
        form.layout.theme = CardTheme::Dark;
        let preview = preview_profile(&stored, &form);
        assert_eq!(
            card_layout(preview.diddy.as_ref()).layout,
            CardLayout::Compact
        );
        let diddy = profile_update(&stored, &form, Presence::Online)
            .unwrap()
            .unwrap()
            .diddy
            .unwrap();
        assert_eq!(card_layout(Some(&diddy)).theme, CardTheme::Dark);
        // The rest of the profile stays.
        assert_eq!(diddy.name_color(), Some("#e5517c"));
        // Back to all defaults removes the stored layout.
        let stored = UserProfile {
            diddy: Some(diddy),
            ..stored
        };
        let mut form = ProfileForm::from_profile(&stored);
        form.layout = CardLayoutSettings::default();
        let diddy = profile_update(&stored, &form, Presence::Online)
            .unwrap()
            .unwrap()
            .diddy
            .unwrap();
        assert!(!diddy.extra.contains_key("cardLayout"));
    }

    #[test]
    fn the_name_style_travels_with_an_export_and_is_reset() {
        let stored = styled("serif");
        let text = export_profile(&stored, &ProfileForm::from_profile(&stored));
        let mut form = ProfileForm::from_profile(&UserProfile::default());
        form.apply_import(&import_profile(&text).unwrap());
        assert_eq!(form.style.font, "serif");
        assert!(!form.is_default());
        form.reset_customisation();
        assert_eq!(form.style, StyleForm::default());
        assert!(form.is_default());
    }

    #[test]
    fn the_card_layout_travels_with_an_export_and_is_reset() {
        use diddy_core::profile_layout::CardLayout;
        let stored = with_color("#e5517c");
        let mut form = ProfileForm::from_profile(&stored);
        form.layout.layout = CardLayout::Compact;
        let text = export_profile(&stored, &form);
        let mut form = ProfileForm::from_profile(&UserProfile::default());
        form.apply_import(&import_profile(&text).unwrap());
        assert_eq!(form.layout.layout, CardLayout::Compact);
        form.reset_customisation();
        assert_eq!(form.layout, CardLayoutSettings::default());
        assert!(form.is_default());
    }

    #[test]
    fn header_edits_preserve_the_banner_and_reject_bad_input() {
        let mut stored = with_color("#e5517c");
        stored
            .diddy
            .as_mut()
            .unwrap()
            .set_banner(Some("mxc://example.org/banner"));
        let mut form = ProfileForm::from_profile(&stored);
        form.header.from = "#abc".into();
        form.header.to = "#001122".into();
        form.header.angle = "42".into();
        form.header.accent = "#ff12ff".into();
        let saved = update_of(&stored, &form).diddy.unwrap().card.unwrap();
        assert_eq!(saved.accent.as_deref(), Some("#ff12ff"));
        assert_eq!(saved.angle, Some(42.));
        assert_eq!(
            saved.banner_mxc.as_deref(),
            Some("mxc://example.org/banner")
        );
        assert_eq!(
            preview_profile(&stored, &form).diddy.unwrap().card,
            Some(saved)
        );
        form.header.angle = "361".into();
        assert!(profile_update(&stored, &form, Presence::Online).is_err());
        form.header.angle.clear();
        form.header.accent = "bad".into();
        assert!(profile_update(&stored, &form, Presence::Online).is_err());
    }

    #[test]
    fn version_sharing_is_opt_in_and_can_be_revoked() {
        let mut stored = UserProfile::default();
        let mut form = ProfileForm::from_profile(&stored);
        assert!(!form.share_version);
        form.share_version = true;
        stored.diddy = update_of(&stored, &form).diddy;
        assert!(stored.diddy.as_ref().unwrap().client_version.is_some());
        form.share_version = false;
        assert_eq!(
            update_of(&stored, &form).diddy.unwrap().client_version,
            None
        );
    }

    #[test]
    fn a_chosen_decoration_is_saved_and_previewed_untouched_ones_stay() {
        use diddy_core::profile_decor::Slot;
        let mut stored = stored();
        stored
            .diddy
            .as_mut()
            .unwrap()
            .extra
            .insert("frame".into(), serde_json::json!({"preset": "gold"}));
        let mut form = ProfileForm::from_profile(&stored);
        assert_eq!(form.decor.selected(Slot::Frame), Some("gold"));
        assert_eq!(form.decor.selected(Slot::Nameplate), None);

        form.decor.select(Slot::Nameplate, Some("aurora"));
        form.decor.select(Slot::Effect, Some("snow"));
        let previewed = preview_profile(&stored, &form).diddy.unwrap();
        assert_eq!(
            previewed.extra["nameplate"],
            serde_json::json!({"preset": "aurora"})
        );
        assert_eq!(
            previewed.extra["effect"],
            serde_json::json!({"preset": "snow"})
        );

        let saved = update_of(&stored, &form).diddy.unwrap();
        assert_eq!(
            saved.extra["nameplate"],
            serde_json::json!({"preset": "aurora"})
        );
        // What was not touched is kept exactly as stored.
        assert_eq!(saved.extra["frame"], serde_json::json!({"preset": "gold"}));

        // "None" removes the key; the unsaved choice is only a preview.
        form.decor.select(Slot::Frame, None);
        let saved = update_of(&stored, &form).diddy.unwrap();
        assert!(!saved.extra.contains_key("frame"));
        assert_eq!(
            stored.diddy.as_ref().unwrap().extra["frame"],
            serde_json::json!({"preset": "gold"})
        );
    }

    #[test]
    fn an_imported_decoration_replaces_the_choice_and_reset_clears_it() {
        use diddy_core::profile_decor::Slot;
        let stored = stored();
        let mut form = ProfileForm::from_profile(&stored);
        form.decor.set_uploaded(
            Slot::Nameplate,
            serde_json::json!({"imageMxc": "mxc://example.org/plate"}),
        );
        assert_eq!(form.decor.selected(Slot::Nameplate), Some("custom"));
        assert!(!form.is_default());
        let saved = update_of(&stored, &form).diddy.unwrap();
        assert_eq!(
            saved.extra["nameplate"],
            serde_json::json!({"imageMxc": "mxc://example.org/plate"})
        );
        form.reset_customisation();
        assert_eq!(form.decor, Decorations::default());
    }
}
