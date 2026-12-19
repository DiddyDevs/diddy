//! The icons of the app (Settings → Appearance → App Icon): five colours of
//! the Diddy mark and five for an occasion, as in the previous client. The
//! pictures are the previous client's (`src-tauri/app-icons`): 256 px for
//! windows, the tray and the picker, and 512 px with the margin of the macOS
//! icon grid for the Dock. The choice is `Settings::app_icon`; the desktop
//! integration in the `diddy` crate puts it on the window, Dock, taskbar and
//! tray.

use std::sync::Arc;

use diddy_core::settings::APP_ICON_DEFAULT;
use gpui::{App, Image, ImageFormat};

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
    ($id:literal, $label:literal, $group:ident) => {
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
    icon!("pink", "Pink", Colour),
    icon!("blue", "Blue", Colour),
    icon!("purple", "Purple", Colour),
    icon!("black", "Black", Colour),
    icon!("magenta", "Magenta", Colour),
    icon!("valentine", "Valentine", Occasion),
    icon!("easter", "Easter", Occasion),
    icon!("halloween", "Halloween", Occasion),
    icon!("christmas", "Christmas", Occasion),
    icon!("newyear", "New Year", Occasion),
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
pub fn footer(linux: bool) -> &'static str {
    if linux {
        "Icon shown in the Dock or taskbar. Some Linux desktops (Wayland) keep the installed \
         icon in the taskbar; the window and the tray icon follow."
    } else {
        "Icon shown in the Dock or taskbar."
    }
}

/// The chosen icon.
pub fn current(cx: &App) -> &'static AppIcon {
    find(&prefs::current(cx).app_icon)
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

/// The pictures of the picker, ready to draw.
pub fn previews() -> Vec<Arc<Image>> {
    ALL.iter()
        .map(|icon| Arc::new(Image::from_bytes(ImageFormat::Png, icon.png.to_vec())))
        .collect()
}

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
    fn the_installed_icon_is_only_replaced_when_the_choice_differs() {
        assert!(!should_apply(&ALL[0], true));
        assert!(should_apply(&ALL[0], false));
        assert!(should_apply(&ALL[1], true));
    }

    #[test]
    fn the_footer_mentions_wayland_only_on_linux() {
        assert_eq!(footer(false), "Icon shown in the Dock or taskbar.");
        assert!(footer(true).starts_with("Icon shown in the Dock or taskbar."));
        assert!(footer(true).contains("Wayland"));
    }
}
