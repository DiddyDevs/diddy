//! Linux: Wayland through `ext-idle-notify-v1`, X11 through the XScreenSaver
//! extension. The session decides, the same way GPUI picks its backend: a
//! `WAYLAND_DISPLAY` means Wayland.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

pub enum Source {
    Wayland(Wayland),
    X11(Box<X11>),
}

impl Source {
    pub fn new(threshold: Duration) -> Result<Self, String> {
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty());
        if on_wayland {
            Wayland::new(threshold).map(Self::Wayland)
        } else {
            X11::new().map(|source| Self::X11(Box::new(source)))
        }
    }

    pub fn is_idle(&self, threshold: Duration) -> Option<bool> {
        match self {
            Self::Wayland(source) => Some(source.is_idle()),
            Self::X11(source) => source.idle_time().map(|idle| idle >= threshold),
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
