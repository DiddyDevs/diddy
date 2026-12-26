//! Diddy patch: the icon of the windows in the taskbar (`xdg-toplevel-icon-v1`).

use std::cell::RefCell;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::{AsFd as _, FromRawFd as _};

use anyhow::Context as _;
use wayland_client::protocol::wl_shm;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

use super::client::{Globals, WaylandClientStatePtr};
use super::icon_pixels::argb8888;

thread_local! {
    /// The connection of this thread's platform. It is gone when the platform is.
    static CLIENT: RefCell<Option<WaylandClientStatePtr>> = const { RefCell::new(None) };
}

pub(super) fn remember_client(client: WaylandClientStatePtr) {
    CLIENT.set(Some(client));
}

/// Shows a square picture (straight RGBA, `side` pixels wide) for every window that is open, where
/// the taskbar and the window switcher had the icon of the installed `.desktop` file. Windows
/// opened later take it from `WindowOptions::icon`.
///
/// `false` if there is no Wayland connection or the compositor always shows the installed icon.
pub fn set_toplevel_icon(rgba: &[u8], side: u32) -> anyhow::Result<bool> {
    let client = CLIENT.with_borrow(|client| client.as_ref()?.try_get_client());
    let Some(client) = client else {
        return Ok(false);
    };
    let (globals, windows) = {
        let state = client.try_borrow().context("the connection is in use")?;
        let windows: Vec<_> = state.windows.values().cloned().collect();
        (state.globals.clone(), windows)
    };
    let toplevels: Vec<_> = windows
        .iter()
        .filter_map(|window| window.toplevel())
        .collect();
    let shown = put_on(&globals, &toplevels, rgba, side)?;
    if shown {
        // The compositor takes the icon over with the next commit. A hidden window draws no frame
        // that would bring one.
        for window in windows.iter().filter(|window| window.toplevel().is_some()) {
            window.surface().commit();
        }
    }
    Ok(shown)
}

/// Asks for the picture on `toplevels`, from their next commit on.
pub(super) fn put_on(
    globals: &Globals,
    toplevels: &[XdgToplevel],
    rgba: &[u8],
    side: u32,
) -> anyhow::Result<bool> {
    let Some(manager) = &globals.toplevel_icon_manager else {
        return Ok(false);
    };
    let pixels = argb8888(rgba, side).context("the icon is not square")?;
    let (side, length) = (i32::try_from(side)?, i32::try_from(pixels.len())?);
    let file = shared_memory(&pixels).context("share the icon with the compositor")?;
    let pool = globals
        .shm
        .create_pool(file.as_fd(), length, &globals.qh, ());
    let format = wl_shm::Format::Argb8888;
    let buffer = pool.create_buffer(0, side, side, side * 4, format, &globals.qh, ());
    let icon = manager.create_icon(&globals.qh, ());
    icon.add_buffer(&buffer, 1);
    for toplevel in toplevels {
        manager.set_icon(toplevel, Some(&icon));
    }
    // The windows keep the picture without these, but the icon must go before its buffer.
    icon.destroy();
    buffer.destroy();
    pool.destroy();
    Ok(true)
}

fn shared_memory(bytes: &[u8]) -> std::io::Result<File> {
    // SAFETY: the name ends in a zero byte, and the new descriptor belongs to nothing else.
    let mut file = unsafe {
        let descriptor = libc::memfd_create(c"window-icon".as_ptr(), libc::MFD_CLOEXEC);
        if descriptor == -1 {
            return Err(std::io::Error::last_os_error());
        }
        File::from_raw_fd(descriptor)
    };
    file.write_all(bytes)?;
    Ok(file)
}
