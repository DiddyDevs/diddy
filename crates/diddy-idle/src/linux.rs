//! Linux: Wayland through `ext-idle-notify-v1`, X11 through the XScreenSaver
//! extension. The session decides, the same way GPUI picks its backend: a
//! `WAYLAND_DISPLAY` means Wayland. Where the display server's own source is
//! missing (GNOME on Wayland: mutter has no `ext-idle-notify-v1`), Mutter's
//! idle monitor on the session bus answers instead.
//!
//! The screen is kept on over the session bus: by the desktop portal, which a
//! Flatpak may use too, and where there is none by the screen saver.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use zbus::{OwnedObjectPath, Variant};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
/// The portal's flag for the session going idle, which is what blanks the screen.
const PORTAL_IDLE: u32 = 8;
const SCREEN_SAVER: &str = "org.freedesktop.ScreenSaver";
const SCREEN_SAVER_PATH: &str = "/org/freedesktop/ScreenSaver";

pub struct ScreenOn {
    /// Either kind of inhibitor ends with the connection that asked for it.
    connection: zbus::Connection,
    inhibitor: Inhibitor,
}

#[derive(Clone)]
enum Inhibitor {
    /// The portal's request, which is closed to let go.
    Portal(OwnedObjectPath),
    /// The screen saver's cookie.
    ScreenSaver(u32),
}

impl ScreenOn {
    pub fn new(reason: &str) -> Result<Self, String> {
        let connection = zbus::block_on(zbus::Connection::session())
            .map_err(|err| format!("no session bus: {err}"))?;
        let inhibitor = match inhibit_by_portal(&connection, reason) {
            Ok(request) => Inhibitor::Portal(request),
            Err(portal) => {
                let cookie = inhibit_screen_saver(&connection, reason).map_err(|saver| {
                    format!("the desktop portal: {portal}; the screen saver: {saver}")
                })?;
                Inhibitor::ScreenSaver(cookie)
            }
        };
        Ok(Self {
            connection,
            inhibitor,
        })
    }
}

impl Drop for ScreenOn {
    fn drop(&mut self) {
        let connection = self.connection.clone();
        let inhibitor = self.inhibitor.clone();
        // Not on the caller's thread, which may be the one that draws.
        let released = thread::Builder::new()
            .name("diddy-screen-off".into())
            .spawn(move || release(&connection, &inhibitor));
        if let Err(err) = released {
            // The connection closes with this, and the inhibitor with it.
            tracing::debug!("cannot start the thread that lets the screen go dark: {err}");
        }
    }
}

fn inhibit_by_portal(connection: &zbus::Connection, reason: &str) -> zbus::Result<OwnedObjectPath> {
    // No window to name, and the reason as the only option.
    let options = HashMap::from([("reason", Variant::from(reason))]);
    let answer = zbus::block_on(connection.call_method(
        Some(PORTAL),
        "/org/freedesktop/portal/desktop",
        Some("org.freedesktop.portal.Inhibit"),
        "Inhibit",
        &("", PORTAL_IDLE, options),
    ))?;
    answer.body().deserialize::<OwnedObjectPath>()
}

fn inhibit_screen_saver(connection: &zbus::Connection, reason: &str) -> zbus::Result<u32> {
    let answer = zbus::block_on(connection.call_method(
        Some(SCREEN_SAVER),
        SCREEN_SAVER_PATH,
        Some(SCREEN_SAVER),
        "Inhibit",
        &("Diddy", reason),
    ))?;
    answer.body().deserialize::<u32>()
}

fn release(connection: &zbus::Connection, inhibitor: &Inhibitor) {
    let answer = match inhibitor {
        Inhibitor::Portal(request) => zbus::block_on(connection.call_method(
            Some(PORTAL),
            request.as_str(),
            Some("org.freedesktop.portal.Request"),
            "Close",
            &(),
        )),
        Inhibitor::ScreenSaver(cookie) => zbus::block_on(connection.call_method(
            Some(SCREEN_SAVER),
            SCREEN_SAVER_PATH,
            Some(SCREEN_SAVER),
            "UnInhibit",
            cookie,
        )),
    };
    if let Err(err) = answer {
        tracing::debug!("letting the screen go dark again: {err}");
    }
}

pub enum Source {
    Wayland(Wayland),
    X11(Box<X11>),
    Gnome(Gnome),
}

impl Source {
    pub fn new(threshold: Duration) -> Result<Self, String> {
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty());
        let display = if on_wayland {
            Wayland::new(threshold).map(Self::Wayland)
        } else {
            X11::new().map(|source| Self::X11(Box::new(source)))
        };
        display.or_else(|display_reason| {
            Gnome::new().map(Self::Gnome).map_err(|gnome_reason| {
                format!("{display_reason}; GNOME's idle monitor: {gnome_reason}")
            })
        })
    }

    pub fn is_idle(&self, threshold: Duration) -> Option<bool> {
        match self {
            Self::Wayland(source) => Some(source.is_idle()),
            Self::X11(source) => source.idle_time().map(|idle| idle >= threshold),
            Self::Gnome(source) => source.idle_time().map(|idle| idle >= threshold),
        }
    }
}

/// GNOME's compositor keeps the time since the last input and answers
/// `GetIdletime` on `org.gnome.Mutter.IdleMonitor` (on Wayland and on X11). The
/// call is a round trip to the session bus, so a thread asks every
/// [`Gnome::POLL_EVERY`] and the GPUI thread only reads the last answer.
pub struct Gnome {
    /// Milliseconds since the last input at the last answer, or
    /// [`Gnome::UNKNOWN`] while the monitor does not answer.
    idle_ms: Arc<AtomicU64>,
}

impl Gnome {
    const DESTINATION: &str = "org.gnome.Mutter.IdleMonitor";
    const PATH: &str = "/org/gnome/Mutter/IdleMonitor/Core";
    const POLL_EVERY: Duration = Duration::from_secs(2);
    const UNKNOWN: u64 = u64::MAX;

    fn new() -> Result<Self, String> {
        let connection = zbus::block_on(zbus::Connection::session())
            .map_err(|err| format!("no session bus: {err}"))?;
        // Asking once here tells a GNOME session from any other: elsewhere the
        // name is not on the bus and the call fails at once.
        let first = Self::query(&connection).map_err(|err| format!("no answer: {err}"))?;
        let idle_ms = Arc::new(AtomicU64::new(first));
        let shared = idle_ms.clone();
        thread::Builder::new()
            .name("gnome-idle".into())
            .spawn(move || {
                let mut failing = false;
                loop {
                    thread::sleep(Self::POLL_EVERY);
                    match Self::query(&connection) {
                        Ok(ms) => {
                            if failing {
                                tracing::info!("GNOME's idle monitor answers again");
                                failing = false;
                            }
                            shared.store(ms, Ordering::Relaxed);
                        }
                        Err(err) => {
                            if !failing {
                                tracing::warn!("GNOME's idle monitor stopped answering: {err}");
                                failing = true;
                            }
                            shared.store(Self::UNKNOWN, Ordering::Relaxed);
                        }
                    }
                }
            })
            .map_err(|err| format!("cannot start the GNOME idle thread: {err}"))?;
        Ok(Self { idle_ms })
    }

    fn query(connection: &zbus::Connection) -> zbus::Result<u64> {
        let answer = connection.call_method(
            Some(Self::DESTINATION),
            Self::PATH,
            Some(Self::DESTINATION),
            "GetIdletime",
            &(),
        );
        zbus::block_on(answer)?.body().deserialize::<u64>()
    }

    fn idle_time(&self) -> Option<Duration> {
        match self.idle_ms.load(Ordering::Relaxed) {
            Self::UNKNOWN => None,
            ms => Some(Duration::from_millis(ms)),
        }
    }
}

/// XScreenSaver's `QueryInfo` answers with the milliseconds since the last input.
pub struct X11 {
    connection: RustConnection,
    root: u32,
}

impl X11 {
    fn new() -> Result<Self, String> {
        let (connection, screen) =
            RustConnection::connect(None).map_err(|err| format!("no X11 display: {err}"))?;
        let root = connection.setup().roots[screen].root;
        connection
            .screensaver_query_version(1, 1)
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| format!("the X server has no XScreenSaver extension: {err}"))?;
        Ok(Self { connection, root })
    }

    fn idle_time(&self) -> Option<Duration> {
        let info = self
            .connection
            .screensaver_query_info(self.root)
            .ok()?
            .reply()
            .ok()?;
        Some(Duration::from_millis(u64::from(info.ms_since_user_input)))
    }
}

/// A compositor that implements `ext-idle-notify-v1` tells us when the user
/// has been away for the threshold and when they come back. It does not say
/// how long they have been away, so only the threshold given at the start can
/// be asked about.
pub struct Wayland {
    /// Whether the compositor reported the user as away and has not reported
    /// their return since.
    idle: Arc<AtomicBool>,
}

impl Wayland {
    fn new(threshold: Duration) -> Result<Self, String> {
        let connection = Connection::connect_to_env()
            .map_err(|err| format!("cannot connect to the Wayland compositor: {err}"))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|err| format!("cannot read the Wayland globals: {err}"))?;
        let handle = queue.handle();

        let seat: wl_seat::WlSeat = globals
            .bind(&handle, 1..=1, ())
            .map_err(|err| format!("the compositor has no seat: {err}"))?;
        // Version 2 can ignore idle inhibitors (a video player must not make
        // the user look present, nor absent): ask for input idle if it is there.
        let notifier: ExtIdleNotifierV1 = globals.bind(&handle, 1..=2, ()).map_err(|err| {
            format!("the compositor does not offer ext-idle-notify-v1 (GNOME does not yet): {err}")
        })?;
        let timeout = u32::try_from(threshold.as_millis()).unwrap_or(u32::MAX);
        let notification = if notifier.version() >= 2 {
            notifier.get_input_idle_notification(timeout, &seat, &handle, ())
        } else {
            notifier.get_idle_notification(timeout, &seat, &handle, ())
        };

        let idle = Arc::new(AtomicBool::new(false));
        let mut state = State { idle: idle.clone() };
        // Until the first reply, nothing is known; `Idled` or `Resumed` follows
        // the first time the compositor decides.
        queue
            .roundtrip(&mut state)
            .map_err(|err| format!("the Wayland compositor does not answer: {err}"))?;

        thread::Builder::new()
            .name("wayland-idle".into())
            .spawn(move || {
                // The objects must outlive the loop or the compositor stops reporting.
                let _keep = (seat, notifier, notification);
                loop {
                    if let Err(err) = queue.blocking_dispatch(&mut state) {
                        tracing::warn!("the Wayland idle connection ended: {err}");
                        // The compositor is gone: stop claiming the user is away.
                        state.idle.store(false, Ordering::Relaxed);
                        break;
                    }
                }
            })
            .map_err(|err| format!("cannot start the Wayland idle thread: {err}"))?;

        Ok(Self { idle })
    }

    fn is_idle(&self) -> bool {
        self.idle.load(Ordering::Relaxed)
    }
}

struct State {
    idle: Arc<AtomicBool>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.idle.store(true, Ordering::Relaxed),
            ext_idle_notification_v1::Event::Resumed => state.idle.store(false, Ordering::Relaxed),
            _ => {}
        }
    }
}
