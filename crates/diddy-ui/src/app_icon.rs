use std::sync::Arc;

use diddy_core::settings::APP_ICON_DEFAULT;
use gpui::{App, RenderImage};

use crate::native;
use crate::settings as prefs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconGroup {
    Colour,
    Occasion,
}

#[derive(Debug)]
pub struct AppIcon {
    pub id: &'static str,
    pub label: &'static str,
    pub group: IconGroup,
    /// 256 px, for windows, the tray and the picker.
    pub png: &'static [u8],
    /// 512 px with the margin of the macOS icon grid, for the Dock.
    pub dock_png: &'static [u8],
}

macro_rules! icon {
    ($id:literal, $label:expr, $group:ident) => {
        AppIcon {
            id: $id,
            label: $label,
            group: IconGroup::$group,
            png: include_bytes!(concat!("../../../assets/app-icons/", $id, ".png")),
            dock_png: include_bytes!(concat!("../../../assets/app-icons/", $id, "-mac.png")),
        }
    };
}

/// In the order of the picker: the colours, then the occasions.
pub const ALL: [AppIcon; 10] = [
    icon!("pink", diddy_i18n::t_mark!("Pink"), Colour),
    icon!("blue", diddy_i18n::t_mark!("Blue"), Colour),
    icon!("purple", diddy_i18n::t_mark!("Purple"), Colour),
    icon!("black", diddy_i18n::t_mark!("Black"), Colour),
    icon!("magenta", diddy_i18n::t_mark!("Magenta"), Colour),
    icon!("valentine", diddy_i18n::t_mark!("Valentine"), Occasion),
    icon!("easter", diddy_i18n::t_mark!("Easter"), Occasion),
    icon!("halloween", diddy_i18n::t_mark!("Halloween"), Occasion),
    icon!("christmas", diddy_i18n::t_mark!("Christmas"), Occasion),
    icon!("newyear", diddy_i18n::t_mark!("New Year"), Occasion),
];

/// The icon for a stored id; an unknown one (a settings file from another
/// version) is the default.
pub fn find(id: &str) -> &'static AppIcon {
    ALL.iter().find(|icon| icon.id == id).unwrap_or(&ALL[0])
}

pub fn is_default(icon: &AppIcon) -> bool {
    icon.id == APP_ICON_DEFAULT
}

/// Whether the icon has to be put on the Dock, taskbar and window now. The
/// default is what the installed bundle already shows, so it is left alone at
/// startup; picking it later must still put it back.
pub fn should_apply(icon: &AppIcon, at_startup: bool) -> bool {
    !(at_startup && is_default(icon))
}

/// The footer of the picker, with what is true on this system.
pub fn footer(linux: bool, phone: bool) -> &'static str {
    if phone {
        diddy_i18n::t!("Icon shown on the home screen.")
    } else if linux {
        diddy_i18n::t!(
            "Icon shown in the Dock or taskbar. Some Linux desktops (Wayland) keep the installed icon in the taskbar; the window and the tray icon follow."
        )
    } else {
        diddy_i18n::t!("Icon shown in the Dock or taskbar.")
    }
}

/// The chosen icon. A phone's home screen has the last word: it can refuse one, and keeps it when
/// the settings are gone.
pub fn current(cx: &App) -> &'static AppIcon {
    match native::native(cx) {
        Some(native) => find(&(native.app_icon)().unwrap_or_default()),
        None => find(&prefs::get(cx).app_icon),
    }
}

/// Chooses an icon. `done` hears why the system did not take it.
pub fn choose(
    icon: &'static AppIcon,
    done: impl FnOnce(Result<(), String>, &mut App) + 'static,
    cx: &mut App,
) {
    let Some(native) = native::native(cx) else {
        prefs::edit(cx, |s| s.app_icon = icon.id.to_owned());
        return;
    };
    let app = cx.to_async();
    let name = (!is_default(icon)).then_some(icon.id);
    (native.set_app_icon)(
        name,
        Box::new(move |result| {
            app.update(|cx| {
                // What the system shows now, whether it took the choice or not.
                let shown = current(cx).id;
                prefs::edit(cx, |s| s.app_icon = shown.to_owned());
                done(result, cx);
            });
        }),
    );
}

/// Which icon has the mark in the picker. A phone's system changes it only once the user has
/// closed its message, so the choice is marked at once and goes back if the system refuses.
#[derive(Clone, Debug, Default)]
pub struct IconChoice {
    asked: Option<&'static str>,
    /// Counts the choices, so that the answer to an earlier one does not end a later one.
    turn: u64,
}

impl IconChoice {
    /// The mark goes to `id`. Hand the turn to [`Self::answered`].
    pub fn choose(&mut self, id: &'static str) -> u64 {
        self.asked = Some(id);
        self.turn += 1;
        self.turn
    }

    /// The system has changed the icon or refused to. Whether the choice was the latest.
    pub fn answered(&mut self, turn: u64) -> bool {
        let latest = turn == self.turn;
        if latest {
            self.asked = None;
        }
        latest
    }

    /// The marked icon while the system shows `current`.
    pub fn shown(&self, current: &'static str) -> &'static str {
        self.asked.unwrap_or(current)
    }
}

/// Calls `apply` with the chosen icon now and whenever the choice changes.
pub fn observe(cx: &mut App, mut apply: impl FnMut(&'static AppIcon, bool, &mut App) + 'static) {
    let mut chosen = current(cx);
    apply(chosen, true, cx);
    cx.observe(&prefs::store(cx), move |_, cx| {
        let now = current(cx);
        if now.id != chosen.id {
            chosen = now;
            apply(now, false, cx);
        }
    })
    .detach();
}

/// The pictures of the picker, decoded to the size it draws them at.
pub fn previews() -> Vec<Arc<RenderImage>> {
    ALL.iter()
        .filter_map(|icon| crate::preview_shrink::decode(icon.png, PREVIEW_SIDE))
        .map(|frame| Arc::new(RenderImage::new(vec![frame])))
        .collect()
}

/// 44 logical pixels on a 2× screen, and 60 on the 3× screen of a phone.
const PREVIEW_SIDE: u32 = if cfg!(target_os = "ios") { 180 } else { 88 };

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_colours_then_five_occasions_with_unique_ids() {
        let colours = ALL
            .iter()
            .filter(|icon| icon.group == IconGroup::Colour)
            .count();
        assert_eq!(colours, 5);
        assert!(ALL[..5].iter().all(|icon| icon.group == IconGroup::Colour));
        assert!(
            ALL[5..]
                .iter()
                .all(|icon| icon.group == IconGroup::Occasion)
        );
        let mut ids: Vec<_> = ALL.iter().map(|icon| icon.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ALL.len());
    }

    #[test]
    fn the_default_is_the_first_icon_and_unknown_ids_fall_back_to_it() {
        assert_eq!(ALL[0].id, APP_ICON_DEFAULT);
        assert_eq!(find("halloween").label, "Halloween");
        assert_eq!(find("no-such-icon").id, APP_ICON_DEFAULT);
        assert_eq!(find("").id, APP_ICON_DEFAULT);
    }

    #[test]
    fn every_picture_is_a_png_of_the_expected_size() {
        for icon in &ALL {
            for (png, size) in [(icon.png, 256u32), (icon.dock_png, 512)] {
                assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "{}", icon.id);
                let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
                let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
                assert_eq!((width, height), (size, size), "{}", icon.id);
            }
        }
    }

    #[test]
    fn the_app_for_iphones_has_every_icon() {
        let list = include_str!("../../../packaging/ios/Info.plist");
        let icons = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/ios/icons/");
        for icon in &ALL {
            let phone = format!("<string>{}60x60</string>", icon.id);
            assert_eq!(list.matches(&phone).count(), 2, "{}", icon.id);
            let pad = format!("<string>{}76x76</string>", icon.id);
            assert_eq!(list.matches(&pad).count(), 1, "{}", icon.id);
            // The default is no alternate: without a name iOS shows it.
            let name = format!("<key>{}</key>", icon.id);
            assert_eq!(
                list.matches(&name).count(),
                if is_default(icon) { 0 } else { 2 }
            );
            assert!(std::path::Path::new(&format!("{icons}{}.png", icon.id)).exists());
        }
    }

    #[test]
    fn the_installed_icon_is_only_replaced_when_the_choice_differs() {
        assert!(!should_apply(&ALL[0], true));
        assert!(should_apply(&ALL[0], false));
        assert!(should_apply(&ALL[1], true));
    }

    #[test]
    fn the_footer_mentions_wayland_only_on_linux() {
        assert_eq!(footer(false, false), "Icon shown in the Dock or taskbar.");
        assert!(footer(true, false).starts_with("Icon shown in the Dock or taskbar."));
        assert!(footer(true, false).contains("Wayland"));
    }
}
