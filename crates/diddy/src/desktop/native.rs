use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use async_channel::Sender;
use gpui::App;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem},
};

use super::{ICON_SIZE, SetTrayIcon, TrayAction, observe_unread, tray_icons};

struct DiddyTray {
    icon: TrayIcon,
    regular_icon: Icon,
    unread_icon: Icon,
    has_unread: bool,
}

pub(super) fn init(actions: Sender<TrayAction>, png: &'static [u8], cx: &mut App) -> SetTrayIcon {
    let tray = match DiddyTray::new(actions, png) {
        Ok(tray) => {
            #[cfg(target_os = "windows")]
            {
                let icon = tray.icon.clone();
                cx.on_window_closed(move |cx, _| {
                    if cx.windows().is_empty() {
                        // Explorer can reject registration even after the
                        // tray-icon builder created its event window.
                        cx.set_quit_mode(if icon.rect().is_some() {
                            gpui::QuitMode::Explicit
                        } else {
                            gpui::QuitMode::LastWindowClosed
                        });
                    }
                })
                .detach();
            }
            Some(tray)
        }
        Err(error) => {
            tracing::warn!(%error, "failed to create tray icon");
            None
        }
    };
    let tray = Rc::new(RefCell::new(tray));
    let unread_tray = tray.clone();
    observe_unread(cx, move |count| {
        #[cfg(target_os = "macos")]
        set_dock_badge(count);

        if let Some(tray) = unread_tray.borrow_mut().as_mut() {
            tray.set_unread(count > 0);
        }
    });
    Box::new(move |png| {
        if let Some(tray) = tray.borrow_mut().as_mut() {
            match tray_icons(png) {
                Ok(icons) => tray.set_icons(icons),
                Err(error) => tracing::debug!(%error, "could not render the tray icon"),
            }
        }
    })
}

impl DiddyTray {
    fn new(actions: Sender<TrayAction>, png: &[u8]) -> anyhow::Result<Self> {
        let (regular, unread) = tray_icons(png)?;
        let regular_icon = Icon::from_rgba(regular, ICON_SIZE, ICON_SIZE)?;
        let unread_icon = Icon::from_rgba(unread, ICON_SIZE, ICON_SIZE)?;
        let show = MenuItem::new(diddy_i18n::t!("Show Diddy"), true, None);
        let quit = MenuItem::new(diddy_i18n::t!("Quit"), true, None);
        let menu = Menu::new();
        menu.append_items(&[&show, &quit])?;
        let show_id = show.id().clone();
        let quit_id = quit.id().clone();

        // tray-icon requires the same thread that owns the GPUI event loop.
        let icon = TrayIconBuilder::new()
            .with_tooltip(diddy_i18n::t!("Diddy"))
            .with_menu(Box::new(menu))
            .with_icon(regular_icon.clone())
            .build()?;
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let action = if event.id == show_id {
                TrayAction::Show
            } else if event.id == quit_id {
                TrayAction::Quit
            } else {
                return;
            };
            let _ = actions.try_send(action);
        })));

        Ok(Self {
            icon,
            regular_icon,
            unread_icon,
            has_unread: false,
        })
    }

    /// Another app icon was chosen; the tray shows it right away.
    fn set_icons(&mut self, (regular, unread): (Vec<u8>, Vec<u8>)) {
        let (Ok(regular), Ok(unread)) = (
            Icon::from_rgba(regular, ICON_SIZE, ICON_SIZE),
            Icon::from_rgba(unread, ICON_SIZE, ICON_SIZE),
        ) else {
            return;
        };
        self.regular_icon = regular;
        self.unread_icon = unread;
        let icon = if self.has_unread {
            &self.unread_icon
        } else {
            &self.regular_icon
        };
        if let Err(error) = self.icon.set_icon(Some(icon.clone())) {
            tracing::debug!(%error, "failed to update tray icon");
        }
    }

    fn set_unread(&mut self, has_unread: bool) {
        if self.has_unread == has_unread {
            return;
        }
        let icon = if has_unread {
            &self.unread_icon
        } else {
            &self.regular_icon
        };
        match self.icon.set_icon(Some(icon.clone())) {
            Ok(()) => self.has_unread = has_unread,
            Err(error) => tracing::debug!(%error, "failed to update tray icon"),
        }
    }
}

#[cfg(target_os = "macos")]
fn set_dock_badge(count: u64) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    if let Some(main_thread) = MainThreadMarker::new() {
        let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
        NSApplication::sharedApplication(main_thread)
            .dockTile()
            .setBadgeLabel(label.as_deref());
    }
}
