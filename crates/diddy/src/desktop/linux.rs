use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use async_channel::Sender;
use gpui::{App, QuitMode};
use ksni::{Icon, MenuItem, TrayMethods as _, menu::StandardItem};
use zbus::{Connection, zvariant::Value};

use super::{ICON_SIZE, TrayAction, observe_unread, tray_icons};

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
        "Diddy".into()
    }

    fn activate(&mut self, _: i32, _: i32) {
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
                label: "Show Diddy".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.actions.try_send(TrayAction::Show);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.actions.try_send(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.watcher_available.store(false, Ordering::Relaxed);
        let _ = self.actions.try_send(TrayAction::Unavailable);
        false
    }
}

pub(super) fn init(actions: Sender<TrayAction>, cx: &mut App) {
    let (counts, unread) = async_channel::bounded(1);
    observe_unread(cx, move |count| {
        let _ = counts.force_send(count);
    });

    cx.spawn(async move |cx| {
        let watcher_available = Arc::new(AtomicBool::new(true));
        let tray = match start_tray(actions, watcher_available.clone()).await {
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
}

async fn start_tray(
    actions: Sender<TrayAction>,
    watcher_available: Arc<AtomicBool>,
) -> anyhow::Result<ksni::Handle<DiddyTray>> {
    let (regular, unread) = tray_icons()?;
    let tray = DiddyTray {
        actions,
        watcher_available,
        regular_icon: sni_icon(regular),
        unread_icon: sni_icon(unread),
        has_unread: false,
    };
    Ok(tray.disable_dbus_name(true).spawn().await?)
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
