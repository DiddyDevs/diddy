//! Pure logic behind profiles in the UI: the colour of a sender's name, the
//! presence a profile card shows and what saving the edit dialog changes.

use diddy_core::profile::{MAX_IMAGE_BYTES, safe_color};
use diddy_core::{ImageUpload, Presence, ProfileStatus, ProfileUpdate, UserProfile};
use gpui::{Hsla, Rgba, hsla, rgb};
use std::path::Path;

use crate::theme::Theme;

/// WCAG AA for normal text. A chosen name colour is adjusted until it has it.
pub const MIN_CONTRAST: f32 = 4.5;

/// Name colours offered in the edit dialog, besides typing a hex value.
pub const COLOR_PRESETS: [&str; 8] = [
    "#e5517c", "#e5604d", "#f08a3c", "#f0c060", "#5cc46a", "#4fd1c5", "#5bb6e8", "#9b7bff",
];

/// Cinny's `--mx-uc-1..8` for light themes as hue, saturation, lightness.
const LIGHT_PALETTE: [(f32, f32, f32); 8] = [
    (208., 70., 40.),
    (302., 50., 38.),
    (163., 70., 27.),
    (343., 62., 44.),
    (24., 75., 38.),
    (181., 70., 27.),
    (242., 50., 52.),
    (94., 60., 29.),
];

/// The same eight for dark themes.
const DARK_PALETTE: [(f32, f32, f32); 8] = [
    (208., 100., 75.),
    (301., 100., 80.),
    (163., 100., 70.),
    (343., 100., 75.),
    (24., 100., 70.),
    (181., 100., 60.),
    (243., 100., 80.),
    (94., 100., 80.),
];

/// Cinny's `hashCode(userId) % 8`, so a user has the same colour in both
/// clients. JavaScript hashes UTF-16 code units with 32-bit overflow.
fn palette_index(user_id: &str) -> usize {
    let hash = user_id.encode_utf16().fold(0_i32, |hash, unit| {
        hash.wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(i32::from(unit))
    });
    (hash.unsigned_abs() % 8) as usize
}

/// A profile colour (`#rgb`, `#rrggbb`, `#rrggbbaa`) as an opaque colour.
/// Alpha is dropped: a see-through name would be unreadable.
pub fn parse_color(value: &str) -> Option<Hsla> {
    let hex = safe_color(value)?;
    let digits = u32::from_str_radix(hex.get(1..7)?, 16).ok()?;
    Some(rgb(digits).into())
}

fn luminance(color: Hsla) -> f32 {
    let color = Rgba::from(color);
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

/// WCAG contrast ratio of two opaque colours, 1 to 21.
pub fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color`, made lighter (dark theme) or darker (light theme) until text in it
/// is readable on the timeline and on the profile card. Hue stays.
fn readable(mut color: Hsla, theme: &Theme) -> Hsla {
    let step = if theme.dark { 0.02 } else { -0.02 };
    let enough = |color: Hsla| {
        [theme.background, theme.popover]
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

/// The colour a user's name is written in: the one from their profile, else
/// one of eight picked by their user id.
pub fn name_color(user_id: &str, profile: Option<&UserProfile>, theme: &Theme) -> Hsla {
    if let Some(custom) = profile
        .and_then(UserProfile::name_color)
        .and_then(parse_color)
    {
        return readable(custom, theme);
    }
    let palette = if theme.dark {
        &DARK_PALETTE
    } else {
        &LIGHT_PALETTE
    };
    let (h, s, l) = palette[palette_index(user_id)];
    hsla(h / 360., s / 100., l / 100., 1.)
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
        Presence::Online => "Online",
        Presence::Idle => "Idle",
        Presence::DoNotDisturb => "Do not disturb",
        Presence::Invisible => "Offline",
    }
}

#[derive(Clone, Debug, Default)]
pub enum BannerEdit {
    #[default]
    Keep,
    Remove,
    Replace(ImageUpload),
}

/// The state of the edit dialog's fields.
#[derive(Clone, Debug, Default)]
pub struct ProfileForm {
    pub name: String,
    /// Hex colour; empty for the automatic colour.
    pub color: String,
    pub bio: String,
    /// A newly picked avatar.
    pub avatar: Option<ImageUpload>,
    pub banner: BannerEdit,
}

impl ProfileForm {
    /// The fields as the dialog opens them. The inputs are single-line, so
    /// line breaks (the old client allows them in a bio) show as spaces.
    pub fn from_profile(profile: &UserProfile) -> Self {
        let one_line = |text: &str| text.replace("\r\n", " ").replace(['\r', '\n'], " ");
        let diddy = profile.diddy.as_ref();
        Self {
            name: one_line(profile.display_name.as_deref().unwrap_or_default()),
            color: profile.name_color().unwrap_or_default().to_owned(),
            bio: one_line(diddy.and_then(|d| d.bio.as_deref()).unwrap_or_default()),
            avatar: None,
            banner: BannerEdit::Keep,
        }
    }
}

/// What saving `form` changes compared with the `stored` profile; `None` if
/// nothing. Parts the user did not touch are left exactly as stored, including
/// a name gradient or line breaks the dialog cannot show.
pub fn profile_update(
    stored: &UserProfile,
    form: &ProfileForm,
    presence: Presence,
) -> Result<Option<ProfileUpdate>, &'static str> {
    let initial = ProfileForm::from_profile(stored);
    let name = form.name.trim();
    let display_name = (name != initial.name.trim()).then(|| name.to_owned());

    let before = stored.diddy.clone().unwrap_or_default();
    let mut diddy = before.clone();
    let color = form.color.trim();
    if !color.eq_ignore_ascii_case(&initial.color) {
        if !color.is_empty() && safe_color(color).is_none() {
            return Err("Enter a colour like #e5517c, or leave it empty.");
        }
        diddy.set_name_color((!color.is_empty()).then_some(color));
    }
    if form.bio.trim() != initial.bio.trim() {
        diddy.set_bio(&form.bio);
    }
    let banner = match &form.banner {
        BannerEdit::Keep => None,
        BannerEdit::Remove => {
            if diddy.banner_mxc().is_some() {
                diddy.set_banner(None);
            }
            None
        }
        BannerEdit::Replace(image) => Some(image.clone()),
    };
    let diddy = (diddy != before || banner.is_some()).then(|| {
        // The status may have changed since the profile was loaded.
        diddy.status = Some(ProfileStatus::from_presence(presence));
        diddy
    });

    if display_name.is_none() && form.avatar.is_none() && diddy.is_none() {
        return Ok(None);
    }
    Ok(Some(ProfileUpdate {
        display_name,
        avatar: form.avatar.clone(),
        banner,
        diddy,
    }))
}

/// Reads a picture the user picked; `Err` is a message for them.
pub fn read_picture(path: &Path) -> Result<ImageUpload, String> {
    let failed = |err: std::io::Error| format!("Could not read the file: {err}");
    // Checked first so that picking a video does not load it into memory.
    if std::fs::metadata(path).map_err(failed)?.len() > MAX_IMAGE_BYTES as u64 {
        return Err(format!(
            "This file is too large; the limit is {} MB.",
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    ImageUpload::from_bytes(std::fs::read(path).map_err(failed)?)
}

#[cfg(test)]
mod tests {
    use diddy_core::DiddyProfile;
    use diddy_core::profile::Gradient;

    use super::*;
    use crate::theme::brand;

    fn themes() -> [Theme; 2] {
        [Theme::light(brand()), Theme::dark(brand())]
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
    fn palette_matches_the_old_client() {
        // `hashCode(id) % 8` computed with the old client's function.
        for (user, index) in [
            ("@alice:example.org", 6),
            ("@bob:matrix.org", 4),
            ("@carol:example.org", 1),
            ("@zoë:example.org", 4),
            ("@😀:x.org", 1),
            ("", 0),
        ] {
            assert_eq!(palette_index(user), index, "{user}");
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
    fn without_a_custom_colour_the_palette_applies() {
        let [light, dark] = themes();
        let plain = UserProfile::default();
        let user = "@carol:example.org";
        assert_eq!(
            name_color(user, None, &light),
            hsla(302. / 360., 0.5, 0.38, 1.)
        );
        assert_eq!(
            name_color(user, Some(&plain), &dark),
            hsla(301. / 360., 1., 0.8, 1.)
        );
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
        let diddy = profile.diddy.as_mut().unwrap();
        diddy.bio = Some("line one\nline two".into());
        diddy.set_banner(Some("mxc://example.org/banner"));
        profile
    }

    #[test]
    fn an_untouched_form_saves_nothing() {
        for profile in [stored(), UserProfile::default()] {
            let form = ProfileForm::from_profile(&profile);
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
        let update = profile_update(&profile, &form, Presence::Online)
            .unwrap()
            .unwrap();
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
        assert_eq!(diddy.status, Some(ProfileStatus::Dnd));
        assert!(update.display_name.is_none());
    }

    #[test]
    fn colour_bio_and_banner_can_be_cleared() {
        let profile = stored();
        let mut form = ProfileForm::from_profile(&profile);
        form.color = String::new();
        form.bio = "  ".into();
        form.banner = BannerEdit::Remove;
        let diddy = profile_update(&profile, &form, Presence::Online)
            .unwrap()
            .unwrap()
            .diddy
            .unwrap();
        assert_eq!(diddy.name_color(), None);
        assert_eq!(diddy.bio, None);
        assert_eq!(diddy.banner_mxc(), None);
    }

    #[test]
    fn a_new_banner_comes_with_the_stored_profile() {
        let profile = stored();
        let mut form = ProfileForm::from_profile(&profile);
        let image = ImageUpload::from_bytes(b"GIF89a....".to_vec()).unwrap();
        form.banner = BannerEdit::Replace(image);
        let update = profile_update(&profile, &form, Presence::Online)
            .unwrap()
            .unwrap();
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
    fn picked_files_must_be_small_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("a.gif");
        std::fs::write(&picture, b"GIF89a....").unwrap();
        assert_eq!(read_picture(&picture).unwrap().mime, "image/gif");

        let text = dir.path().join("a.png");
        std::fs::write(&text, b"not a picture").unwrap();
        assert!(read_picture(&text).is_err());

        let large = dir.path().join("large.gif");
        let file = std::fs::File::create(&large).unwrap();
        file.set_len(MAX_IMAGE_BYTES as u64 + 1).unwrap();
        assert!(read_picture(&large).unwrap_err().contains("too large"));

        assert!(read_picture(&dir.path().join("missing")).is_err());
    }
}
