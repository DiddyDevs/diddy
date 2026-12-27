use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use async_channel::Sender;
use gpui::{App, QuitMode};
use ksni::{Icon, MenuItem, TrayMethods as _, menu::StandardItem};
use zbus::{Connection, zvariant::Value};

use super::{ICON_SIZE, SetTrayIcon, TrayAction, observe_unread, tray_icons};

struct DiddyTray {
    actions: Sender<TrayAction>,
    watcher_available: Arc<AtomicBool>,
    regular_icon: Icon,
    unread_icon: Icon,
    has_unread: bool,
}

impl ksni::Tray for DiddyTray {
    fn id(&self) -> String {
        diddy_ui::APP_ID.into()
    }

    fn title(&self) -> String {
        diddy_i18n::t!("Diddy").into()
    }

    fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
        let _ = self.actions.try_send(TrayAction::Show);
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![if self.has_unread {
            self.unread_icon.clone()
        } else {
            self.regular_icon.clone()
        }]
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: diddy_i18n::t!("Show Diddy").into(),
                activate: Box::new(|tray: &mut Self, _| {
                    let _ = tray.actions.try_send(TrayAction::Show);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: diddy_i18n::t!("Quit").into(),
                activate: Box::new(|tray: &mut Self, _| {
                    let _ = tray.actions.try_send(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn tray_available(&self) {
        self.watcher_available.store(true, Ordering::Relaxed);
        let _ = self.actions.try_send(TrayAction::Available(true));
    }

    /// The panel restarts, or is not there yet after the login. The service
    /// goes on: it shows the icon again as soon as there is a panel.
    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        self.watcher_available.store(false, Ordering::Relaxed);
        let _ = self.actions.try_send(TrayAction::Available(false));
        true
    }
}

pub(super) fn init(actions: Sender<TrayAction>, png: &'static [u8], cx: &mut App) -> SetTrayIcon {
    let (counts, unread) = async_channel::bounded(1);
    let (icons, new_icons) = async_channel::unbounded::<&'static [u8]>();
    observe_unread(cx, move |count| {
        let _ = counts.force_send(count);
    });

    cx.spawn(async move |cx| {
        let watcher_available = Arc::new(AtomicBool::new(true));
        let tray = match start_tray(actions, png, watcher_available.clone()).await {
            Ok(tray) => {
                cx.update(|cx| {
                    if watcher_available.load(Ordering::Relaxed) {
                        cx.set_quit_mode(QuitMode::Explicit);
                    }
                });
                Some(tray)
            }
            Err(error) => {
                tracing::debug!(%error, "status notifier unavailable");
                None
            }
        };

        // Another app icon was chosen.
        if let Some(tray) = tray.clone() {
            cx.spawn(async move |_| {
                while let Ok(png) = new_icons.recv().await {
                    match tray_icons(png) {
                        Ok((regular, unread)) => {
                            tray.update(|item| {
                                item.regular_icon = sni_icon(regular);
                                item.unread_icon = sni_icon(unread);
                            })
                            .await;
                        }
                        Err(error) => tracing::debug!(%error, "could not render the tray icon"),
                    }
                }
            })
            .detach();
        }

        // LauncherEntry is independent of StatusNotifierItem support.
        let bus = Connection::session().await.ok();
        let mut has_unread = false;
        while let Ok(count) = unread.recv().await {
            if let Some(bus) = &bus
                && let Err(error) = send_launcher_count(bus, count).await
            {
                tracing::debug!(%error, "failed to update launcher badge");
            }
            if has_unread != (count > 0) {
                has_unread = count > 0;
                if let Some(tray) = &tray {
                    tray.update(|item| item.has_unread = has_unread).await;
                }
            }
        }
    })
    .detach();
    Box::new(move |png| {
        let _ = icons.try_send(png);
    })
}

async fn start_tray(
    actions: Sender<TrayAction>,
    png: &'static [u8],
    watcher_available: Arc<AtomicBool>,
) -> anyhow::Result<ksni::Handle<DiddyTray>> {
    let (regular, unread) = tray_icons(png)?;
    let tray = DiddyTray {
        actions,
        watcher_available,
        regular_icon: sni_icon(regular),
        unread_icon: sni_icon(unread),
        has_unread: false,
    };
    Ok(tray
        .disable_dbus_name(true)
        // Without a panel, wait for one instead of giving up.
        .assume_sni_available(true)
        .spawn()
        .await?)
}

fn sni_icon(mut pixels: Vec<u8>) -> Icon {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
    Icon {
        width: ICON_SIZE as i32,
        height: ICON_SIZE as i32,
        data: pixels,
    }
}

async fn send_launcher_count(bus: &Connection, count: u64) -> zbus::Result<()> {
    let properties = HashMap::from([
        (
            "count",
            Value::from(i64::try_from(count).unwrap_or(i64::MAX)),
        ),
        ("count-visible", Value::from(count > 0)),
    ]);
    let desktop_uri = format!("application://{}.desktop", diddy_ui::APP_ID);
    bus.emit_signal(
        None::<&str>,
        "/app/diddy/Diddy",
        "com.canonical.Unity.LauncherEntry",
        "Update",
        &(desktop_uri, properties),
    )
    .await
}

#[cfg(test)]
mod tests {
    use ksni::{Error, Tray as _};

    use super::*;

    /// Restarting the panel ended the tray service and quit a Diddy whose
    /// window was closed.
    #[test]
    fn the_tray_waits_for_the_panel_to_come_back() {
        let (actions, sent) = async_channel::unbounded();
        let icon = || Icon {
            width: 1,
            height: 1,
            data: vec![0; 4],
        };
        let tray = DiddyTray {
            actions,
            watcher_available: Arc::new(AtomicBool::new(true)),
            regular_icon: icon(),
            unread_icon: icon(),
            has_unread: false,
        };
        assert!(tray.tray_unavailable(Error::NoHost));
        assert!(matches!(sent.try_recv(), Ok(TrayAction::Available(false))));
        assert!(!tray.watcher_available.load(Ordering::Relaxed));
        tray.tray_available();
        assert!(matches!(sent.try_recv(), Ok(TrayAction::Available(true))));
        assert!(tray.watcher_available.load(Ordering::Relaxed));
    }
}
