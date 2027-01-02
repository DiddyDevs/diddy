#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::{current_platform, linux_platform};
// Diddy patch: the icon of the windows, and whether what is behind them is blurred.
#[cfg(feature = "wayland")]
pub use linux::{blurs_behind_windows, set_toplevel_icon};

// Wry accepts only the Xlib representation of the same X11 window ID.
pub fn xlib_parent(
    window: &impl raw_window_handle::HasWindowHandle,
) -> Option<raw_window_handle::WindowHandle<'_>> {
    use raw_window_handle::{RawWindowHandle, WindowHandle, XlibWindowHandle};
    let RawWindowHandle::Xcb(parent) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    let mut handle = XlibWindowHandle::new(parent.window.get().into());
    handle.visual_id = parent.visual_id.map_or(0, |id| id.get().into());
    // SAFETY: XCB and Xlib use the same server XID. The borrow cannot
    // outlive the GPUI window and no display pointer is manufactured.
    Some(unsafe { WindowHandle::borrow_raw(handle.into()) })
}
