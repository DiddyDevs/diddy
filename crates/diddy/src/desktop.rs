#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native;

use anyhow::Context as _;
use diddy_ui::AppState;
use gpui::App;
use resvg::{tiny_skia, usvg};

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use native as platform;

enum TrayAction {
    Show,
    Quit,
    #[cfg(target_os = "linux")]
    Unavailable,
}

pub(crate) fn init(cx: &mut App) {
    let (actions, receiver) = async_channel::unbounded();
    cx.spawn(async move |cx| {
        while let Ok(action) = receiver.recv().await {
            cx.update(|cx| match action {
                TrayAction::Show => diddy_ui::show_main_window(cx),
                TrayAction::Quit => cx.quit(),
                #[cfg(target_os = "linux")]
                TrayAction::Unavailable => {
                    cx.set_quit_mode(gpui::QuitMode::LastWindowClosed);
                    if cx.windows().is_empty() {
                        cx.quit();
                    }
                }
            });
        }
    })
    .detach();
    platform::init(actions, cx);
}

fn observe_unread(cx: &mut App, mut update: impl FnMut(u64) + 'static) {
    let state = AppState::global(cx);
    let mut previous = state.read(cx).unread_total();
    update(previous);
    cx.observe(&state, move |state, cx| {
        let unread = state.read(cx).unread_total();
        if previous != unread {
            previous = unread;
            update(unread);
        }
    })
    .detach();
}

const ICON_SIZE: u32 = 32;

fn tray_icons() -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let tree = usvg::Tree::from_data(
        include_bytes!("../../../assets/icons/diddy-pink-rounded.svg"),
        &usvg::Options::default(),
    )?;
    let mut pixmap = tiny_skia::Pixmap::new(ICON_SIZE, ICON_SIZE).context("allocate tray icon")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(
            ICON_SIZE as f32 / tree.size().width(),
            ICON_SIZE as f32 / tree.size().height(),
        ),
        &mut pixmap.as_mut(),
    );
    let regular = pixmap.take_demultiplied();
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
    fn bundled_tray_icon_renders_with_an_unread_variant() {
        let (regular, unread) = tray_icons().expect("bundled Diddy icon");
        assert_eq!(regular.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert_eq!(unread.len(), regular.len());
        assert!(regular.iter().any(|&value| value != 0));
        assert_ne!(regular, unread);
    }
}
