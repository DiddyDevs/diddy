//! The app's actions, their keys and the menu bar, which only macOS shows.
//! There a key such as Cmd+H does nothing unless a menu or a binding has it.

use diddy_i18n::{t, tc};
use diddy_ui::OpenSettings;
use diddy_ui::components::{InputCopy, InputCut, InputPaste, InputRedo, InputSelectAll, InputUndo};
use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, Window, actions};

actions!(diddy, [Quit]);

// What only the menus of macOS offer.
actions!(
    diddy,
    [
        Hide,
        HideOthers,
        ShowAll,
        FullScreen,
        Minimize,
        Zoom,
        CloseWindow
    ]
);

pub fn install(cx: &mut App) {
    cx.on_action(|_: &Quit, cx: &mut App| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &FullScreen, cx| in_window(cx, |window, _| window.toggle_fullscreen()));
    cx.on_action(|_: &Minimize, cx| in_window(cx, |window, _| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_window(cx, |window, _| window.zoom_window()));
    cx.on_action(|_: &CloseWindow, cx| in_window(cx, diddy_ui::close_window));
    cx.bind_keys(keys());
    cx.set_menus(menus());
}

/// Does something to the window in front.
fn in_window(cx: &mut App, run: impl FnOnce(&mut Window, &mut App) + 'static) {
    // The window is busy with the key until it returns.
    cx.defer(|cx| {
        if let Some(window) = cx.active_window() {
            window.update(cx, |_, window, cx| run(window, cx)).ok();
        }
    });
}

fn keys() -> Vec<KeyBinding> {
    if cfg!(target_os = "macos") {
        vec![
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("ctrl-cmd-f", FullScreen, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
        ]
    } else {
        vec![
            KeyBinding::new("ctrl-q", Quit, None),
            KeyBinding::new("ctrl-,", OpenSettings, None),
        ]
    }
}

/// The menus every program on macOS has. An entry of "Edit" is grey while no
/// text field has the cursor.
fn menus() -> Vec<Menu> {
    vec![
        Menu::new(t!("Diddy")).items([
            MenuItem::action(t!("Settings…"), OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu(t!("Services"), SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(t!("Hide Diddy"), Hide),
            MenuItem::action(t!("Hide Others"), HideOthers),
            MenuItem::action(t!("Show All"), ShowAll),
            MenuItem::separator(),
            MenuItem::action(t!("Quit Diddy"), Quit),
        ]),
        Menu::new(t!("Edit")).items([
            MenuItem::os_action(t!("Undo"), InputUndo, OsAction::Undo),
            MenuItem::os_action(t!("Redo"), InputRedo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action(t!("Cut"), InputCut, OsAction::Cut),
            MenuItem::os_action(t!("Copy"), InputCopy, OsAction::Copy),
            MenuItem::os_action(t!("Paste"), InputPaste, OsAction::Paste),
            MenuItem::os_action(t!("Select All"), InputSelectAll, OsAction::SelectAll),
        ]),
        Menu::new(tc!("menu", "View")).items([MenuItem::action(t!("Full Screen"), FullScreen)]),
        Menu::new(t!("Window")).items([
            MenuItem::action(t!("Minimize"), Minimize),
            MenuItem::action(t!("Zoom"), Zoom),
            MenuItem::separator(),
            MenuItem::action(t!("Close Window"), CloseWindow),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key without an entry is one nobody finds, and macOS shows the key
    /// next to the entry.
    #[test]
    fn every_key_has_its_entry() {
        let menus = menus();
        let entries: Vec<_> = menus
            .iter()
            .flat_map(|menu| &menu.items)
            .filter_map(|item| match item {
                MenuItem::Action { action, .. } => Some(action),
                _ => None,
            })
            .collect();
        for key in keys() {
            let listed = entries.iter().any(|entry| entry.partial_eq(key.action()));
            assert!(listed, "{}", key.action().name());
        }
    }
}
