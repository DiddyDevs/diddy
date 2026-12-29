//! Rules of the profile editor's page (Settings → Profile), as the previous
//! client's `editorLayout.ts` and `profilePreview.ts`: its tabs, which of
//! them hold unsaved changes, one or two columns for the width the page has,
//! and which preview fits a tab.

use diddy_core::profile::{MAX_BIO_CHARS, MAX_INTERESTS, MAX_SHOWN_BADGES};
use diddy_core::profile_layout::{CardLayout, CardLayoutSettings, CardModule, visible_modules};
use diddy_core::{Presence, UserProfile};
use diddy_i18n::t_mark;

use crate::profile_model::{ProfileForm, profile_update};

/// The tabs of the editor, in their order on the strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorTab {
    Identity,
    Card,
    Avatar,
    About,
    Status,
    Layout,
    Privacy,
}

impl EditorTab {
    pub const ALL: [EditorTab; 7] = [
        EditorTab::Identity,
        EditorTab::Card,
        EditorTab::Avatar,
        EditorTab::About,
        EditorTab::Status,
        EditorTab::Layout,
        EditorTab::Privacy,
    ];

    /// Short lists of related fields on a phone. Keep navigation independent of
    /// the desktop tab order and of which tab a wider window last displayed.
    pub const PHONE_GROUPS: [&'static [Self]; 2] = [
        &[Self::Status, Self::About, Self::Privacy],
        &[Self::Identity, Self::Avatar, Self::Card, Self::Layout],
    ];

    pub fn phone_title(self) -> &'static str {
        diddy_i18n::text(self.phone_title_key())
    }

    pub fn phone_title_key(self) -> &'static str {
        match self {
            Self::Identity => t_mark!("Name style"),
            Self::Avatar => t_mark!("Profile effects"),
            Self::About => t_mark!("Details"),
            Self::Card => t_mark!("Header & accent"),
            Self::Privacy => t_mark!("Profile visibility"),
            Self::Layout => t_mark!("Layout"),
            Self::Status => t_mark!("Status"),
        }
    }

    /// The word on the tab strip.
    pub fn label(self) -> &'static str {
        match self {
            EditorTab::Identity => diddy_i18n::t!("Identity"),
            EditorTab::Card => diddy_i18n::t!("Card"),
            EditorTab::Avatar => diddy_i18n::t!("Avatar"),
            EditorTab::About => diddy_i18n::t!("About me"),
            EditorTab::Status => diddy_i18n::t!("Status"),
            EditorTab::Layout => diddy_i18n::t!("Layout"),
            EditorTab::Privacy => diddy_i18n::t!("Privacy"),
        }
    }

    /// What the search of the settings finds on this tab: its headings and the
    /// fields people look for by name.
    pub fn titles(self) -> &'static [&'static str] {
        match self {
            EditorTab::Identity => &[
                t_mark!("Identity"),
                t_mark!("Display name"),
                t_mark!("Pronouns"),
                t_mark!("Name style"),
                t_mark!("Name colour"),
            ],
            EditorTab::Card => &[
                t_mark!("Card"),
                t_mark!("Header & accent"),
                t_mark!("Accent colour"),
                t_mark!("Banner"),
            ],
            EditorTab::Avatar => &[
                t_mark!("Avatar"),
                t_mark!("Profile picture"),
                t_mark!("Nameplate"),
                t_mark!("Profile effect"),
                t_mark!("Profile frame"),
            ],
            EditorTab::About => &[
                t_mark!("About me"),
                t_mark!("Bio"),
                t_mark!("About you"),
                t_mark!("Interests"),
                t_mark!("Activity"),
                t_mark!("Links"),
                t_mark!("Badges"),
                t_mark!("Badge library"),
                t_mark!("Create badge"),
            ],
            EditorTab::Status => &[t_mark!("Status"), t_mark!("Status message")],
            EditorTab::Layout => &[
                t_mark!("Layout"),
                t_mark!("Card layout"),
                t_mark!("Card theme"),
                t_mark!("Big profile"),
                t_mark!("Modules"),
            ],
            EditorTab::Privacy => &[
                t_mark!("Privacy"),
                t_mark!("Data room"),
                t_mark!("What others see"),
                t_mark!("Show my Diddy version"),
                t_mark!("Diagnostics"),
            ],
        }
    }

    /// The first tab with a title that `matches`.
    pub fn with_title(matches: impl Fn(&'static str) -> bool) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|tab| tab.titles().iter().any(|title| matches(title)))
    }

    /// The fields of `form` that this tab edits, put onto `base`.
    fn take(self, base: &mut ProfileForm, form: &ProfileForm) {
        match self {
            EditorTab::Identity => {
                base.name.clone_from(&form.name);
                base.pronouns.clone_from(&form.pronouns);
                base.color.clone_from(&form.color);
                base.style = form.style.clone();
            }
            EditorTab::Card => {
                base.banner = form.banner.clone();
                base.banner_pos = form.banner_pos;
                base.header = form.header.clone();
            }
            // Matrix presence is saved separately.
            EditorTab::Status => {}
            EditorTab::Privacy => base.share_version = form.share_version,
            EditorTab::Avatar => {
                base.avatar = form.avatar.clone();
                base.decor = form.decor.clone();
            }
            EditorTab::About => {
                base.bio.clone_from(&form.bio);
                base.facts = form.facts.clone();
                base.interests.clone_from(&form.interests);
                base.activity = form.activity.clone();
                base.links.clone_from(&form.links);
                base.shown_badges.clone_from(&form.shown_badges);
            }
            EditorTab::Layout => base.layout = form.layout.clone(),
        }
    }
}

/// The tabs whose fields in `form` differ from the `stored` profile, by the
/// same rules as saving: a field that saving would not change (a link with a
/// space after it, an emptied colour that was empty) is no change. A field
/// that cannot be saved as typed counts as a change, so the tab with the
/// mistake is marked.
pub fn changed_tabs(
    stored: &UserProfile,
    form: &ProfileForm,
    status_changed: bool,
) -> Vec<EditorTab> {
    EditorTab::ALL
        .into_iter()
        .filter(|tab| {
            if *tab == EditorTab::Status {
                return status_changed;
            }
            let mut only = ProfileForm::from_profile(stored);
            tab.take(&mut only, form);
            !matches!(profile_update(stored, &only, Presence::Online), Ok(None))
        })
        .collect()
}

/// Only send a presence update when the user edited it. Empty text clears
/// the Matrix status message.
pub fn edited_status(
    initial: &diddy_core::PresenceSettings,
    choice: Presence,
    message: &str,
) -> Option<diddy_core::PresenceSettings> {
    let message = message.trim();
    if choice == initial.presence
        && message == initial.status_message.as_deref().unwrap_or_default().trim()
    {
        return None;
    }
    Some(diddy_core::PresenceSettings {
        presence: choice,
        status_message: (!message.is_empty()).then(|| message.to_owned()),
    })
}

pub fn room_details(members: u64, encrypted: Option<bool>) -> String {
    let count = diddy_i18n::tn!("{{count}} member", "{{count}} members", members);
    let mode = match encrypted {
        Some(true) => diddy_i18n::t!("Encrypted messages"),
        Some(false) => diddy_i18n::t!("Unencrypted state or messages"),
        None => diddy_i18n::t!("Encryption unknown"),
    };
    diddy_i18n::t!("{{count}} · {{mode}}", count = count, mode = mode).to_owned()
}

/// The save bar's line: which tabs hold unsaved changes.
pub fn unsaved_line(changed: &[EditorTab]) -> String {
    let names: Vec<&str> = changed.iter().map(|tab| tab.label()).collect();
    match names.as_slice() {
        [] => diddy_i18n::t!("You have unsaved changes").to_owned(),
        [one] => diddy_i18n::t!("Unsaved changes in {{tab}}", tab = one),
        [rest @ .., last] => diddy_i18n::t!(
            "Unsaved changes in {{tabs}} and {{last}}",
            tabs = rest.join(", "),
            last = last
        ),
    }
}

/// Which card the preview column draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewTarget {
    /// The popover next to a clicked name.
    #[default]
    Card,
    /// The large profile window.
    Window,
}

impl PreviewTarget {
    pub const ALL: [PreviewTarget; 2] = [PreviewTarget::Card, PreviewTarget::Window];

    pub fn label(self) -> &'static str {
        match self {
            PreviewTarget::Card => diddy_i18n::t!("Card"),
            PreviewTarget::Window => diddy_i18n::t!("Big profile"),
        }
    }
}

/// The preview that fits a tab when it is opened; `None` keeps the one the
/// user picked. Only the card shows the banner, bio and links as edited.
pub fn preview_target_for_tab(tab: EditorTab) -> Option<PreviewTarget> {
    match tab {
        EditorTab::Card | EditorTab::About | EditorTab::Status | EditorTab::Privacy => {
            Some(PreviewTarget::Card)
        }
        _ => None,
    }
}

/// The preview that shows a change on the Layout tab: the big profile for
/// its own options, the card for the card's layout; `None` when the change
/// shows in both (look, modules).
pub fn preview_target_for_layout_change(
    before: &CardLayoutSettings,
    after: &CardLayoutSettings,
) -> Option<PreviewTarget> {
    if before.big != after.big {
        Some(PreviewTarget::Window)
    } else if before.layout != after.layout {
        Some(PreviewTarget::Card)
    } else {
        None
    }
}

/// A control of the "Name colour" card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColourField {
    /// The preset swatches and "Automatic".
    Presets,
    /// The solid colour as hex.
    Custom,
    GradientStart,
    GradientEnd,
    Angle,
}

/// The controls under "Fill": the presets and the hex field for a solid
/// colour, the two stops and the angle for a gradient.
pub fn colour_fields(gradient: bool) -> &'static [ColourField] {
    if gradient {
        &[
            ColourField::GradientStart,
            ColourField::GradientEnd,
            ColourField::Angle,
        ]
    } else {
        &[ColourField::Presets, ColourField::Custom]
    }
}

/// The counter under the bio: characters used of the most allowed, and
/// whether there are too many to save.
pub fn bio_count(bio: &str) -> (String, bool) {
    let used = bio.trim().chars().count();
    (format!("{used}/{MAX_BIO_CHARS}"), used > MAX_BIO_CHARS)
}

/// The counter under the interests: how many of how many, and whether some do
/// not fit.
pub fn interest_count(list: &str) -> (String, bool) {
    let mut seen: Vec<&str> = Vec::new();
    for interest in list.split(',').map(str::trim) {
        if !interest.is_empty() && !seen.contains(&interest) {
            seen.push(interest);
        }
    }
    let used = seen.len();
    (format!("{used}/{MAX_INTERESTS}"), used > MAX_INTERESTS)
}

/// The line on the badges card: how many are shown first of how many may be.
pub fn badge_summary(shown: usize) -> String {
    match shown {
        0 => diddy_i18n::t!(
            "Pick up to {{max}} to show next to your name.",
            max = MAX_SHOWN_BADGES
        ),
        n => diddy_i18n::t!(
            "{{shown}} of {{max}} shown next to your name.",
            shown = n,
            max = MAX_SHOWN_BADGES
        ),
    }
}

/// Whether a link row gets a remove button: the empty row for a new link
/// has nothing to remove.
pub fn link_removable(row: &str) -> bool {
    !row.trim().is_empty()
}

/// The line under the modules for a card layout: what the order and the
/// switches do in it, if that is not plain.
pub fn module_hint(layout: CardLayout) -> Option<&'static str> {
    match layout {
        CardLayout::Compact => Some(diddy_i18n::t!(
            "The compact layout only shows the bio. Pick another layout to show more modules."
        )),
        CardLayout::Tabs => Some(diddy_i18n::t!(
            "In the tab layout the modules are grouped into tabs; the order applies inside a tab."
        )),
        CardLayout::Standard | CardLayout::Expanded => None,
    }
}

/// The line under the fields of a module that the card does not show as it is
/// set up, which would look like the fields do nothing.
pub fn module_note(settings: &CardLayoutSettings, module: CardModule) -> Option<&'static str> {
    if settings.hidden.contains(&module) {
        Some(diddy_i18n::t!(
            "Hidden on your profile. The Layout tab shows it again."
        ))
    } else if !visible_modules(settings, settings.layout).contains(&module) {
        Some(diddy_i18n::t!(
            "With the layout of your card only the big profile shows this."
        ))
    } else {
        None
    }
}

/// Whether the module rows do anything in a card layout: the compact card
/// shows the bio only.
pub fn modules_apply(layout: CardLayout) -> bool {
    layout != CardLayout::Compact
}

/// Width of the preview column (px).
pub const PREVIEW_COLUMN: f32 = 380.;
/// Narrowest the editor column may get next to the preview (px).
pub const EDITOR_MIN: f32 = 480.;
/// Gap between the editor and the preview column (px).
pub const COLUMN_GAP: f32 = 24.;
/// Below this page width labels go above their controls (px).
pub const COMPACT_BELOW: f32 = 560.;
/// How far the width has to move past a threshold before the layout flips
/// back: a flip changes the height and so the scrollbar and the width.
pub const LAYOUT_HYSTERESIS: f32 = 32.;

/// How the page is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorLayout {
    /// Editor and preview side by side; else the preview above the editor.
    pub two_columns: bool,
    /// Labels above controls, a two-row tab strip and less padding.
    pub compact: bool,
}

/// The layout for a page `width` in px; the wide layout while it is unknown.
pub fn editor_layout(width: f32) -> EditorLayout {
    if !width.is_finite() || width <= 0. {
        return EditorLayout {
            two_columns: true,
            compact: false,
        };
    }
    EditorLayout {
        two_columns: width >= EDITOR_MIN + COLUMN_GAP + PREVIEW_COLUMN,
        compact: width < COMPACT_BELOW,
    }
}

/// Like [`editor_layout`], but the columns that are shown stay until the
/// width is clearly past the threshold, so a width that jitters around it
/// does not flip them back and forth.
pub fn sticky_editor_layout(width: f32, previous: Option<EditorLayout>) -> EditorLayout {
    let next = editor_layout(width);
    let Some(previous) = previous else {
        return next;
    };
    if next.two_columns == previous.two_columns {
        return next;
    }
    let past = if previous.two_columns {
        width + LAYOUT_HYSTERESIS
    } else {
        width - LAYOUT_HYSTERESIS
    };
    if editor_layout(past).two_columns == previous.two_columns {
        EditorLayout {
            two_columns: previous.two_columns,
            ..next
        }
    } else {
        next
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn phone_lists_offer_each_editor_once_without_hiding_any_behind_a_swipe() {
        let pages: Vec<_> = EditorTab::PHONE_GROUPS
            .into_iter()
            .flatten()
            .copied()
            .collect();
        assert_eq!(pages.len(), EditorTab::ALL.len());
        assert!(EditorTab::ALL.iter().all(|tab| pages.contains(tab)));
        assert_eq!(pages[0], EditorTab::Status);
        assert!(EditorTab::PHONE_GROUPS[1].contains(&EditorTab::Identity));
        assert!(EditorTab::PHONE_GROUPS[1].contains(&EditorTab::Avatar));
    }

    use diddy_core::{DiddyProfile, ImageUpload};

    use super::*;
    use crate::profile_model::PictureEdit;

    fn stored() -> UserProfile {
        let mut diddy = DiddyProfile::default();
        diddy.set_bio("Hello");
        UserProfile {
            user_id: "@alice:example.org".into(),
            display_name: Some("Alice".into()),
            avatar_url: Some("mxc://example.org/a".into()),
            matrix_loaded: true,
            diddy: Some(diddy),
            badges: Vec::new(),
        }
    }

    #[test]
    fn an_untouched_form_changes_no_tab() {
        let stored = stored();
        let form = ProfileForm::from_profile(&stored);
        assert!(changed_tabs(&stored, &form, false).is_empty());
        assert_eq!(changed_tabs(&stored, &form, true), [EditorTab::Status]);
    }

    #[test]
    fn each_field_marks_its_own_tab() {
        let stored = stored();
        type Change = fn(&mut ProfileForm);
        let cases: [(Change, EditorTab); 15] = [
            (|f| f.header.accent = "#7aa2f7".into(), EditorTab::Card),
            (|f| f.share_version = true, EditorTab::Privacy),
            (|f| f.name = "Alicia".into(), EditorTab::Identity),
            (|f| f.pronouns = "she/her".into(), EditorTab::Identity),
            (|f| f.color = "#e5517c".into(), EditorTab::Identity),
            (|f| f.style.bold = true, EditorTab::Identity),
            (
                |f| {
                    f.banner = PictureEdit::Replace(ImageUpload {
                        mime: "image/png".into(),
                        data: vec![1],
                    })
                },
                EditorTab::Card,
            ),
            (|f| f.avatar = PictureEdit::Remove, EditorTab::Avatar),
            (|f| f.bio = "Bye".into(), EditorTab::About),
            (|f| f.facts.age = "27".into(), EditorTab::About),
            (|f| f.interests = "music".into(), EditorTab::About),
            (|f| f.activity.text = "Chess".into(), EditorTab::About),
            (
                |f| f.links = vec!["https://github.com/alice".into()],
                EditorTab::About,
            ),
            (|f| f.layout.calm = true, EditorTab::Layout),
            (
                |f| {
                    f.decor
                        .select(diddy_core::profile_decor::Slot::Frame, Some("gold"))
                },
                EditorTab::Avatar,
            ),
        ];
        for (change, tab) in cases {
            let mut form = ProfileForm::from_profile(&stored);
            change(&mut form);
            assert_eq!(changed_tabs(&stored, &form, false), vec![tab], "{tab:?}");
        }
    }

    #[test]
    fn what_saving_ignores_is_no_change() {
        let stored = stored();
        let mut form = ProfileForm::from_profile(&stored);
        // The empty row under the links and spaces around the bio.
        form.links.push(String::new());
        form.bio = " Hello ".into();
        // Removing a banner that is not there.
        form.banner = PictureEdit::Remove;
        assert!(changed_tabs(&stored, &form, false).is_empty());
    }

    #[test]
    fn a_mistake_marks_its_tab() {
        let stored = stored();
        let mut form = ProfileForm::from_profile(&stored);
        form.color = "red".into();
        form.links = vec!["not a link".into()];
        assert_eq!(
            changed_tabs(&stored, &form, false),
            vec![EditorTab::Identity, EditorTab::About]
        );
    }

    #[test]
    fn the_card_preview_fits_the_card_and_about_tabs() {
        assert_eq!(
            preview_target_for_tab(EditorTab::Card),
            Some(PreviewTarget::Card)
        );
        assert_eq!(
            preview_target_for_tab(EditorTab::About),
            Some(PreviewTarget::Card)
        );
        assert_eq!(preview_target_for_tab(EditorTab::Layout), None);
        assert_eq!(preview_target_for_tab(EditorTab::Identity), None);
    }

    #[test]
    fn a_layout_change_shows_where_it_applies() {
        use diddy_core::profile_layout::CardTheme;
        let before = CardLayoutSettings::default();
        let mut big = before.clone();
        big.big.large_avatar = !big.big.large_avatar;
        assert_eq!(
            preview_target_for_layout_change(&before, &big),
            Some(PreviewTarget::Window)
        );
        let mut tile = before.clone();
        tile.layout = if before.layout == CardLayout::Compact {
            CardLayout::Expanded
        } else {
            CardLayout::Compact
        };
        assert_eq!(
            preview_target_for_layout_change(&before, &tile),
            Some(PreviewTarget::Card)
        );
        let mut look = before.clone();
        look.theme = CardTheme::Dark;
        look.calm = !look.calm;
        assert_eq!(preview_target_for_layout_change(&before, &look), None);
        assert_eq!(preview_target_for_layout_change(&before, &before), None);
    }

    #[test]
    fn the_fill_decides_the_colour_controls() {
        assert_eq!(
            colour_fields(false),
            &[ColourField::Presets, ColourField::Custom]
        );
        assert_eq!(
            colour_fields(true),
            &[
                ColourField::GradientStart,
                ColourField::GradientEnd,
                ColourField::Angle
            ]
        );
    }

    #[test]
    fn the_bio_counter_counts_characters_and_flags_too_many() {
        assert_eq!(bio_count(" Hi "), (format!("2/{MAX_BIO_CHARS}"), false));
        let long = "é".repeat(MAX_BIO_CHARS);
        assert!(!bio_count(&long).1);
        assert!(bio_count(&format!("{long}x")).1);
    }

    #[test]
    fn the_interest_counter_counts_each_once() {
        assert_eq!(
            interest_count(" music, games,, music "),
            ("2/12".into(), false)
        );
        let many: Vec<String> = (0..13).map(|n| n.to_string()).collect();
        assert_eq!(interest_count(&many.join(",")), ("13/12".into(), true));
    }

    #[test]
    fn the_badge_line_says_how_many_are_shown() {
        assert!(badge_summary(0).starts_with("Pick up to 4"));
        assert_eq!(badge_summary(2), "2 of 4 shown next to your name.");
    }

    #[test]
    fn only_filled_link_rows_can_be_removed() {
        assert!(link_removable("https://github.com/alice"));
        assert!(!link_removable(""));
        assert!(!link_removable("  "));
    }

    #[test]
    fn a_module_that_does_not_show_says_why() {
        let mut settings = CardLayoutSettings::default();
        assert_eq!(module_note(&settings, CardModule::About), None);
        let elsewhere = module_note(&settings, CardModule::Interests).unwrap();
        assert!(elsewhere.contains("big profile"));
        settings.layout = CardLayout::Expanded;
        assert_eq!(module_note(&settings, CardModule::Interests), None);
        settings.hidden = vec![CardModule::Interests];
        let hidden = module_note(&settings, CardModule::Interests).unwrap();
        assert!(hidden.starts_with("Hidden"));
    }

    #[test]
    fn the_module_rows_explain_themselves_per_layout() {
        assert!(!modules_apply(CardLayout::Compact));
        assert!(module_hint(CardLayout::Compact).is_some());
        assert!(module_hint(CardLayout::Tabs).is_some());
        for layout in [CardLayout::Standard, CardLayout::Expanded] {
            assert!(modules_apply(layout));
            assert_eq!(module_hint(layout), None);
        }
    }

    #[test]
    fn the_save_bar_names_the_changed_tabs() {
        assert_eq!(unsaved_line(&[]), "You have unsaved changes");
        assert_eq!(
            unsaved_line(&[EditorTab::Layout]),
            "Unsaved changes in Layout"
        );
        assert_eq!(
            unsaved_line(&[EditorTab::Identity, EditorTab::About]),
            "Unsaved changes in Identity and About me"
        );
        assert_eq!(
            unsaved_line(&[EditorTab::Identity, EditorTab::Card, EditorTab::Layout]),
            "Unsaved changes in Identity, Card and Layout"
        );
    }

    #[test]
    fn two_columns_need_room_for_the_editor_and_the_preview() {
        let both = EDITOR_MIN + COLUMN_GAP + PREVIEW_COLUMN;
        assert!(editor_layout(both).two_columns);
        assert!(!editor_layout(both - 1.).two_columns);
        assert!(!editor_layout(both - 1.).compact);
        assert!(editor_layout(COMPACT_BELOW - 1.).compact);
        // Not measured yet.
        assert_eq!(
            editor_layout(0.),
            EditorLayout {
                two_columns: true,
                compact: false
            }
        );
        assert!(editor_layout(f32::NAN).two_columns);
    }

    #[test]
    fn the_columns_do_not_flip_on_a_jittering_width() {
        let both = EDITOR_MIN + COLUMN_GAP + PREVIEW_COLUMN;
        let two = editor_layout(both + 100.);
        let one = editor_layout(both - 100.);
        // Just below the threshold, two columns stay.
        assert!(sticky_editor_layout(both - 10., Some(two)).two_columns);
        // Clearly below, they go.
        assert!(!sticky_editor_layout(both - LAYOUT_HYSTERESIS - 1., Some(two)).two_columns);
        // Just above, one column stays; clearly above, two come back.
        assert!(!sticky_editor_layout(both + 10., Some(one)).two_columns);
        assert!(sticky_editor_layout(both + LAYOUT_HYSTERESIS, Some(one)).two_columns);
        // Compact follows the width at once.
        assert!(sticky_editor_layout(COMPACT_BELOW - 1., Some(two)).compact);
        assert_eq!(sticky_editor_layout(both, None), editor_layout(both));
    }

    #[test]
    fn status_edits_ignore_padding_and_can_clear_the_message() {
        let initial = diddy_core::PresenceSettings {
            presence: Presence::Idle,
            status_message: Some("away".into()),
        };
        assert_eq!(edited_status(&initial, Presence::Idle, " away "), None);
        let cleared = edited_status(&initial, Presence::DoNotDisturb, " ").unwrap();
        assert_eq!(cleared.presence, Presence::DoNotDisturb);
        assert_eq!(cleared.status_message, None);
    }

    #[test]
    fn data_room_details_do_not_guess_encryption() {
        assert_eq!(room_details(1, None), "1 member · Encryption unknown");
        assert_eq!(
            room_details(2, Some(true)),
            "2 members · Encrypted messages"
        );
    }
}
