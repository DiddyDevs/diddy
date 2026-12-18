//! The card layout of a Diddy profile (`cardLayout`): which of the four
//! layouts the owner chose, which modules show in which order, and how the
//! big profile window looks. Read from the profile's passthrough keys, so the
//! stored content stays exactly as the owner's client wrote it. Mirrors the
//! previous client's `profileExtras.ts` and `profilePreview.ts`; everything
//! comes from other users and is checked like the rest of the profile.

use serde_json::Value;

use crate::profile::DiddyProfile;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CardLayout {
    Compact,
    #[default]
    Standard,
    Expanded,
    Tabs,
}

impl CardLayout {
    /// The four layouts in the order of the editor.
    pub const ALL: [Self; 4] = [Self::Compact, Self::Standard, Self::Expanded, Self::Tabs];

    /// The word stored in the profile.
    pub fn id(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Standard => "standard",
            Self::Expanded => "expanded",
            Self::Tabs => "tabs",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "compact" => Self::Compact,
            "standard" => Self::Standard,
            "expanded" => Self::Expanded,
            "tabs" => Self::Tabs,
            _ => return None,
        })
    }
}

/// A part of the card below the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardModule {
    About,
    Bio,
    Activity,
    Interests,
    Links,
    SharedRooms,
}

impl CardModule {
    pub const ALL: [Self; 6] = [
        Self::About,
        Self::Bio,
        Self::Activity,
        Self::Interests,
        Self::Links,
        Self::SharedRooms,
    ];

    /// The word stored in the profile.
    pub fn id(self) -> &'static str {
        match self {
            Self::About => "about",
            Self::Bio => "bio",
            Self::Activity => "activity",
            Self::Interests => "interests",
            Self::Links => "links",
            Self::SharedRooms => "sharedRooms",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "about" => Self::About,
            "bio" => Self::Bio,
            "activity" => Self::Activity,
            "interests" => Self::Interests,
            "links" => Self::Links,
            "sharedRooms" => Self::SharedRooms,
            _ => return None,
        })
    }
}

/// Colours of the card regardless of the viewer's theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CardTheme {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BigBanner {
    Normal,
    #[default]
    Tall,
    Hero,
}

/// How the owner's big profile window looks; unset parts are the defaults
/// (expanded, tall banner, large picture).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BigProfile {
    /// `Expanded` or `Tabs`.
    pub layout: CardLayout,
    pub banner: BigBanner,
    pub large_avatar: bool,
}

impl Default for BigProfile {
    fn default() -> Self {
        Self {
            layout: CardLayout::Expanded,
            banner: BigBanner::Tall,
            large_avatar: true,
        }
    }
}

/// `cardLayout`: the layout and module choices of the owner.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardLayoutSettings {
    pub layout: CardLayout,
    /// Modules the owner switched off.
    pub hidden: Vec<CardModule>,
    /// The owner's order; modules not listed follow in their default order.
    pub order: Vec<CardModule>,
    pub theme: CardTheme,
    /// Translucent card.
    pub glass: bool,
    /// No hover or transition animations.
    pub calm: bool,
    pub big: BigProfile,
}

fn modules(raw: Option<&Value>) -> Vec<CardModule> {
    let mut out = Vec::new();
    for item in raw.and_then(Value::as_array).into_iter().flatten().take(32) {
        if let Some(module) = item.as_str().and_then(CardModule::parse)
            && !out.contains(&module)
        {
            out.push(module);
        }
    }
    out
}

/// `sanitizeCardLayout`: anything unknown falls back to the default.
pub fn parse_card_layout(raw: &Value) -> CardLayoutSettings {
    let Some(raw) = raw.as_object() else {
        return CardLayoutSettings::default();
    };
    let text = |key: &str| raw.get(key).and_then(Value::as_str);
    let mut big = BigProfile::default();
    if let Some(raw_big) = raw.get("big").and_then(Value::as_object) {
        let text = |key: &str| raw_big.get(key).and_then(Value::as_str);
        if let Some(layout @ (CardLayout::Expanded | CardLayout::Tabs)) =
            text("layout").and_then(CardLayout::parse)
        {
            big.layout = layout;
        }
        big.banner = match text("banner") {
            Some("normal") => BigBanner::Normal,
            Some("hero") => BigBanner::Hero,
            _ => BigBanner::Tall,
        };
        big.large_avatar = text("avatar") != Some("normal");
    }
    CardLayoutSettings {
        layout: text("layout")
            .and_then(CardLayout::parse)
            .unwrap_or_default(),
        hidden: modules(raw.get("hidden")),
        order: modules(raw.get("order")),
        theme: match text("theme") {
            Some("light") => CardTheme::Light,
            Some("dark") => CardTheme::Dark,
            _ => CardTheme::Auto,
        },
        glass: raw.get("glass") == Some(&Value::Bool(true)),
        calm: raw.get("calm") == Some(&Value::Bool(true)),
        big,
    }
}

/// The card layout settings of a profile.
pub fn card_layout(profile: Option<&DiddyProfile>) -> CardLayoutSettings {
    profile
        .and_then(|p| p.extra.get("cardLayout"))
        .map(parse_card_layout)
        .unwrap_or_default()
}

/// The layout a card is drawn in: the big window has its own (expanded
/// unless the owner chose tabs), the popover the owner's card layout.
pub fn shown_layout(settings: &CardLayoutSettings, large: bool) -> CardLayout {
    if large {
        settings.big.layout
    } else {
        settings.layout
    }
}

/// The modules each layout shows; the owner can switch more off, never more
/// on.
pub fn layout_modules(layout: CardLayout) -> &'static [CardModule] {
    use CardModule::*;
    match layout {
        CardLayout::Compact => &[Bio],
        CardLayout::Standard => &[Bio, About, Links, SharedRooms],
        CardLayout::Expanded | CardLayout::Tabs => &CardModule::ALL,
    }
}

/// The modules to draw in `layout`, in order: the owner's order first, the
/// rest in the layout's order, the hidden ones left out.
pub fn visible_modules(settings: &CardLayoutSettings, layout: CardLayout) -> Vec<CardModule> {
    let allowed = layout_modules(layout);
    settings
        .order
        .iter()
        .copied()
        .filter(|module| allowed.contains(module))
        .chain(
            allowed
                .iter()
                .copied()
                .filter(|module| !settings.order.contains(module)),
        )
        .filter(|module| !settings.hidden.contains(module))
        .collect()
}

/// The modules of `layout` in the order they show, hidden ones included: the
/// owner's order first, the rest in the layout's order. This is the list the
/// editor reorders.
pub fn ordered_modules(settings: &CardLayoutSettings, layout: CardLayout) -> Vec<CardModule> {
    let allowed = layout_modules(layout);
    settings
        .order
        .iter()
        .copied()
        .filter(|module| allowed.contains(module))
        .chain(
            allowed
                .iter()
                .copied()
                .filter(|module| !settings.order.contains(module)),
        )
        .collect()
}

/// `settings` with the module at `index` of the shown order moved one place
/// up (`-1`) or down (`1`); unchanged at the ends. The whole shown order is
/// kept as the owner's order.
pub fn move_module(settings: &CardLayoutSettings, index: usize, by: isize) -> CardLayoutSettings {
    let mut order = ordered_modules(settings, settings.layout);
    let target = index as isize + by;
    if index < order.len() && (0..order.len() as isize).contains(&target) {
        order.swap(index, target as usize);
    }
    CardLayoutSettings {
        order,
        ..settings.clone()
    }
}

/// `settings` with `module` shown or hidden.
pub fn set_module_shown(
    settings: &CardLayoutSettings,
    module: CardModule,
    shown: bool,
) -> CardLayoutSettings {
    let mut hidden = settings.hidden.clone();
    hidden.retain(|other| *other != module);
    if !shown {
        hidden.push(module);
    }
    CardLayoutSettings {
        hidden,
        ..settings.clone()
    }
}

/// The `cardLayout` value to store for `settings`, written like the previous
/// client does: parts at their default are left out, and `None` when nothing
/// is left.
pub fn card_layout_json(settings: &CardLayoutSettings) -> Option<Value> {
    let ids = |modules: &[CardModule]| -> Vec<&'static str> {
        modules.iter().map(|module| module.id()).collect()
    };
    let mut out = serde_json::Map::new();
    if settings.layout != CardLayout::Standard {
        out.insert("layout".into(), settings.layout.id().into());
    }
    if !settings.hidden.is_empty() {
        out.insert("hidden".into(), ids(&settings.hidden).into());
    }
    if !settings.order.is_empty() {
        out.insert("order".into(), ids(&settings.order).into());
    }
    match settings.theme {
        CardTheme::Auto => {}
        CardTheme::Light => {
            out.insert("theme".into(), "light".into());
        }
        CardTheme::Dark => {
            out.insert("theme".into(), "dark".into());
        }
    }
    if settings.glass {
        out.insert("glass".into(), true.into());
    }
    if settings.calm {
        out.insert("calm".into(), true.into());
    }
    let mut big = serde_json::Map::new();
    if settings.big.layout != CardLayout::Expanded {
        big.insert("layout".into(), settings.big.layout.id().into());
    }
    match settings.big.banner {
        BigBanner::Tall => {}
        BigBanner::Normal => {
            big.insert("banner".into(), "normal".into());
        }
        BigBanner::Hero => {
            big.insert("banner".into(), "hero".into());
        }
    }
    if !settings.big.large_avatar {
        big.insert("avatar".into(), "normal".into());
    }
    if !big.is_empty() {
        out.insert("big".into(), Value::Object(big));
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

impl DiddyProfile {
    /// Stores `settings` as the card layout, or removes it when it is all
    /// defaults.
    pub fn set_card_layout(&mut self, settings: &CardLayoutSettings) {
        match card_layout_json(settings) {
            Some(value) => {
                self.extra.insert("cardLayout".into(), value);
            }
            None => {
                self.extra.remove("cardLayout");
            }
        }
    }
}

/// A tab of the tabs layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardTab {
    Info,
    Activity,
    Links,
    Shared,
}

impl CardTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Activity => "Activity",
            Self::Links => "Links",
            Self::Shared => "Shared",
        }
    }

    fn modules(self) -> &'static [CardModule] {
        use CardModule::*;
        match self {
            Self::Info => &[About, Bio],
            Self::Activity => &[Activity, Interests],
            Self::Links => &[Links],
            Self::Shared => &[SharedRooms],
        }
    }
}

/// The tabs to offer and their modules: a tab only when one of its visible
/// modules has something to show.
pub fn card_tabs(
    visible: &[CardModule],
    has_content: impl Fn(CardModule) -> bool,
) -> Vec<(CardTab, Vec<CardModule>)> {
    [
        CardTab::Info,
        CardTab::Activity,
        CardTab::Links,
        CardTab::Shared,
    ]
    .into_iter()
    .filter_map(|tab| {
        let modules: Vec<CardModule> = tab
            .modules()
            .iter()
            .copied()
            .filter(|module| visible.contains(module) && has_content(*module))
            .collect();
        (!modules.is_empty()).then_some((tab, modules))
    })
    .collect()
}

/// Banner height and picture size of the card's hero, in pixels.
pub fn hero_size(layout: CardLayout, large: Option<&BigProfile>) -> (f32, f32) {
    match large {
        Some(big) => (
            match big.banner {
                BigBanner::Normal => 104.,
                BigBanner::Tall => 180.,
                BigBanner::Hero => 260.,
            },
            if big.large_avatar { 120. } else { 88. },
        ),
        None if layout == CardLayout::Compact => (52., 60.),
        None => (104., 88.),
    }
}

/// Which chips the card shows below the modules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetaChips {
    /// Server and power chips; left out of the compact layout.
    pub server_and_power: bool,
    /// The mutual rooms chip in the row.
    pub mutual_chip: bool,
    /// The mutual rooms chip in the Shared tab instead.
    pub mutual_tab: bool,
}

/// `UserRoomProfile`'s meta row: the shared rooms module puts the mutual
/// rooms chip in the row, or in its own tab in the tabs layout.
pub fn meta_chips(layout: CardLayout, visible: &[CardModule]) -> MetaChips {
    let shared = visible.contains(&CardModule::SharedRooms);
    MetaChips {
        server_and_power: layout != CardLayout::Compact,
        mutual_chip: shared && layout != CardLayout::Tabs,
        mutual_tab: shared && layout == CardLayout::Tabs,
    }
}

/// The heading of the activity module.
pub fn activity_label(kind: &str) -> &'static str {
    match kind {
        "music" => "Listening to",
        "game" => "Playing",
        "working" => "Working on",
        "learning" => "Learning",
        _ => "Activity",
    }
}

/// The name next to a link's icon: the service, or the site's host.
pub fn link_display_name(kind: &str, url: &str) -> String {
    match kind {
        "github" => "GitHub".into(),
        "gitlab" => "GitLab".into(),
        "linkedin" => "LinkedIn".into(),
        "spotify" => "Spotify".into(),
        "youtube" => "YouTube".into(),
        _ => {
            let host = url
                .split_once("://")
                .map_or(url, |(_, rest)| rest)
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default()
                .rsplit('@')
                .next()
                .unwrap_or_default()
                .to_lowercase();
            let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
            if host.is_empty() {
                "Website".into()
            } else {
                host
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use CardModule::*;

    #[test]
    fn parses_layout_settings() {
        let settings = parse_card_layout(&json!({
            "layout": "tabs",
            "hidden": ["links", "nonsense", "links"],
            "order": ["interests", "bio"],
            "theme": "dark",
            "glass": true,
            "calm": "yes",
            "big": {"layout": "compact", "banner": "hero", "avatar": "normal"},
        }));
        assert_eq!(settings.layout, CardLayout::Tabs);
        assert_eq!(settings.hidden, [Links]);
        assert_eq!(settings.order, [Interests, Bio]);
        assert_eq!(settings.theme, CardTheme::Dark);
        assert!(settings.glass);
        assert!(!settings.calm);
        // The big window only takes expanded or tabs.
        assert_eq!(settings.big.layout, CardLayout::Expanded);
        assert_eq!(settings.big.banner, BigBanner::Hero);
        assert!(!settings.big.large_avatar);
        assert_eq!(
            parse_card_layout(&json!("x")),
            CardLayoutSettings::default()
        );
    }

    #[test]
    fn reads_from_the_profile() {
        let profile = DiddyProfile::from_json(&json!({
            "v": 1, "cardLayout": {"layout": "compact"}
        }))
        .unwrap();
        assert_eq!(card_layout(Some(&profile)).layout, CardLayout::Compact);
        assert_eq!(card_layout(None).layout, CardLayout::Standard);
    }

    #[test]
    fn module_order() {
        let mut settings = CardLayoutSettings::default();
        assert_eq!(
            visible_modules(&settings, CardLayout::Standard),
            [Bio, About, Links, SharedRooms]
        );
        settings.order = vec![Links, Interests, Bio];
        settings.hidden = vec![SharedRooms];
        // Interests are not part of the standard layout.
        assert_eq!(
            visible_modules(&settings, CardLayout::Standard),
            [Links, Bio, About]
        );
        assert_eq!(
            visible_modules(&settings, CardLayout::Expanded),
            [Links, Interests, Bio, About, Activity]
        );
        assert_eq!(visible_modules(&settings, CardLayout::Compact), [Bio]);
    }

    #[test]
    fn layouts_by_place() {
        let mut settings = CardLayoutSettings {
            layout: CardLayout::Compact,
            ..Default::default()
        };
        assert_eq!(shown_layout(&settings, false), CardLayout::Compact);
        assert_eq!(shown_layout(&settings, true), CardLayout::Expanded);
        settings.big.layout = CardLayout::Tabs;
        assert_eq!(shown_layout(&settings, true), CardLayout::Tabs);
    }

    #[test]
    fn tabs_only_with_content() {
        let visible = visible_modules(&CardLayoutSettings::default(), CardLayout::Tabs);
        let tabs = card_tabs(&visible, |module| module != Activity && module != Links);
        let shown: Vec<_> = tabs
            .iter()
            .map(|(tab, modules)| (tab.label(), modules.clone()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Info", vec![About, Bio]),
                ("Activity", vec![Interests]),
                ("Shared", vec![SharedRooms]),
            ]
        );
        assert!(card_tabs(&visible, |_| false).is_empty());
    }

    #[test]
    fn meta_chips_by_layout() {
        use CardModule::*;
        let compact = meta_chips(CardLayout::Compact, &[Bio]);
        assert!(!compact.server_and_power && !compact.mutual_chip && !compact.mutual_tab);
        let standard = meta_chips(CardLayout::Standard, &[Bio, SharedRooms]);
        assert!(standard.server_and_power && standard.mutual_chip && !standard.mutual_tab);
        let hidden = meta_chips(CardLayout::Standard, &[Bio]);
        assert!(!hidden.mutual_chip);
        let tabs = meta_chips(CardLayout::Tabs, &[Bio, SharedRooms]);
        assert!(tabs.server_and_power && !tabs.mutual_chip && tabs.mutual_tab);
    }

    #[test]
    fn hero_sizes() {
        assert_eq!(hero_size(CardLayout::Standard, None), (104., 88.));
        assert_eq!(hero_size(CardLayout::Compact, None), (52., 60.));
        assert_eq!(
            hero_size(CardLayout::Compact, Some(&BigProfile::default())),
            (180., 120.)
        );
    }

    #[test]
    fn wording() {
        assert_eq!(activity_label("music"), "Listening to");
        assert_eq!(activity_label("custom"), "Activity");
        assert_eq!(
            link_display_name("github", "https://github.com/x"),
            "GitHub"
        );
        assert_eq!(
            link_display_name("web", "https://www.Example.org/path?q"),
            "example.org"
        );
        assert_eq!(link_display_name("web", "https://"), "Website");
    }

    #[test]
    fn layout_settings_round_trip_through_the_stored_form() {
        let settings = CardLayoutSettings {
            layout: CardLayout::Tabs,
            hidden: vec![Links],
            order: vec![Interests, Bio],
            theme: CardTheme::Light,
            glass: true,
            calm: true,
            big: BigProfile {
                layout: CardLayout::Tabs,
                banner: BigBanner::Hero,
                large_avatar: false,
            },
        };
        let json = card_layout_json(&settings).unwrap();
        assert_eq!(parse_card_layout(&json), settings);
        assert_eq!(json["big"]["avatar"], "normal");
        assert_eq!(json["order"], json!(["interests", "bio"]));
    }

    #[test]
    fn defaults_are_not_stored() {
        assert_eq!(card_layout_json(&CardLayoutSettings::default()), None);
        let mut profile = DiddyProfile::default();
        profile.set_card_layout(&CardLayoutSettings {
            glass: true,
            ..CardLayoutSettings::default()
        });
        assert_eq!(profile.extra["cardLayout"], json!({"glass": true}));
        profile.set_card_layout(&CardLayoutSettings::default());
        assert!(!profile.extra.contains_key("cardLayout"));
        assert_eq!(
            card_layout_json(&CardLayoutSettings {
                layout: CardLayout::Compact,
                ..CardLayoutSettings::default()
            }),
            Some(json!({"layout": "compact"}))
        );
    }

    #[test]
    fn modules_move_and_hide() {
        let settings = CardLayoutSettings::default();
        // Standard shows bio, about, links, shared rooms.
        let moved = move_module(&settings, 1, -1);
        assert_eq!(moved.order, [About, Bio, Links, SharedRooms]);
        assert_eq!(
            visible_modules(&moved, CardLayout::Standard),
            [About, Bio, Links, SharedRooms]
        );
        // The ends stay where they are.
        assert_eq!(
            move_module(&settings, 0, -1).order,
            ordered_modules(&settings, CardLayout::Standard)
        );
        assert_eq!(
            move_module(&settings, 3, 1).order,
            ordered_modules(&settings, CardLayout::Standard)
        );
        let hidden = set_module_shown(&moved, Bio, false);
        assert_eq!(hidden.hidden, [Bio]);
        assert_eq!(
            visible_modules(&hidden, CardLayout::Standard),
            [About, Links, SharedRooms]
        );
        assert!(set_module_shown(&hidden, Bio, true).hidden.is_empty());
        // Hiding twice does not pile up.
        assert_eq!(set_module_shown(&hidden, Bio, false).hidden, [Bio]);
    }
}
