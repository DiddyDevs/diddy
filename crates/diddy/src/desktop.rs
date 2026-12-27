mod app_icon;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native;

use std::cell::RefCell;

use diddy_ui::AppState;
use diddy_ui::state::on_unread;
use gpui::App;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use native as platform;

enum TrayAction {
    Show,
    Quit,
    /// Whether there is a panel that shows the icon.
    #[cfg(target_os = "linux")]
    Available(bool),
}

pub(crate) fn init(cx: &mut App) {
    let (actions, receiver) = async_channel::unbounded();
    cx.spawn(async move |cx| {
        while let Ok(action) = receiver.recv().await {
            cx.update(|cx| match action {
                TrayAction::Show => diddy_ui::show_main_window(cx),
                TrayAction::Quit => cx.quit(),
                #[cfg(target_os = "linux")]
                // Without the icon, closing the window has to quit. A Diddy whose
                // window is closed already goes on: the panel is mostly back in a
                // moment, and starting Diddy again shows the window too.
                TrayAction::Available(available) => cx.set_quit_mode(if available {
                    gpui::QuitMode::Explicit
                } else {
                    gpui::QuitMode::LastWindowClosed
                }),
            });
        }
    })
    .detach();
    let set_tray_icon = platform::init(actions, diddy_ui::app_icon::current(cx).png, cx);
    app_icon::init(set_tray_icon, cx);
}

/// Replaces the icon of the tray with another app icon.
type SetTrayIcon = Box<dyn FnMut(&'static [u8])>;

fn observe_unread(cx: &mut App, mut update: impl FnMut(u64) + 'static) {
    let state = AppState::global(cx);
    let previous = state.read(cx).unread_total();
    update(previous);
    let last = RefCell::new((previous, update));
    on_unread(&state, cx, move |cx| {
        let unread = AppState::global(cx).read(cx).unread_total();
        let (previous, update) = &mut *last.borrow_mut();
        if std::mem::replace(previous, unread) != unread {
            update(unread);
        }
    });
}

const ICON_SIZE: u32 = 32;

/// The tray icon of an app icon (`png` as in `diddy_ui::app_icon`), and the
/// same with an unread dot.
fn tray_icons(png: &[u8]) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let regular = app_icon::rgba(png, ICON_SIZE)?;
    let mut unread = regular.clone();
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let dx = x as i32 - 24;
            let dy = y as i32 - 24;
            let distance_squared = dx * dx + dy * dy;
            let color = if distance_squared <= 16 {
                [198, 24, 81, 255]
            } else if distance_squared <= 36 {
                [255, 255, 255, 255]
            } else {
                continue;
            };
            let offset = ((y * ICON_SIZE + x) * 4) as usize;
            unread[offset..offset + 4].copy_from_slice(&color);
        }
    }
    Ok((regular, unread))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_icon_renders_as_a_tray_icon_with_an_unread_variant() {
        for icon in &diddy_ui::app_icon::ALL {
            let (regular, unread) = tray_icons(icon.png).expect("bundled Diddy icon");
            assert_eq!(regular.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
            assert_eq!(unread.len(), regular.len());
            assert!(regular.iter().any(|&value| value != 0), "{}", icon.id);
            assert_ne!(regular, unread);
        }
    }
}
