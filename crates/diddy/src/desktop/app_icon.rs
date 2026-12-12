//! Puts the app icon the user chose (Settings → Appearance → App Icon) on
//! the window, the Dock or taskbar and the tray, now and whenever the choice
//! changes. What is shown where:
//!
//! - Linux: the tray icon (StatusNotifier) and, on X11, `_NET_WM_ICON` of the
//!   window. Wayland takes the taskbar icon from the installed `.desktop`
//!   file by app id and GPUI has no way to change it at runtime.
//! - macOS: the Dock icon (`setApplicationIconImage`, with the 512 px picture
//!   that has the icon-grid margin) and the tray icon. The installed bundle
//!   is never modified.
//! - Windows: the window's big and small icon (`WM_SETICON`, which the
//!   taskbar shows) and the window class's, so a window opened later has it
//!   too, and the tray icon.
//!
//! The choice itself is saved with the other settings, so it is applied again
//! at the next start (`diddy_ui::app_icon::should_apply`).

use anyhow::{Context as _, Result};
use gpui::App;
use resvg::tiny_skia;

use super::SetTrayIcon;

/// How often the icon is put on again after the start: the window system may
/// reset it while the app finishes launching (the previous client did the
/// same).
const STARTUP_REAPPLY: [std::time::Duration; 2] = [
    std::time::Duration::from_millis(1500),
    std::time::Duration::from_millis(5000),
];

pub(super) fn init(mut set_tray_icon: SetTrayIcon, cx: &mut App) {
    diddy_ui::app_icon::observe(cx, move |icon, at_startup, cx| {
        set_tray_icon(icon.png);
        if !diddy_ui::app_icon::should_apply(icon, at_startup) {
            return;
        }
        apply(icon, cx);
        if at_startup {
            cx.spawn(async move |cx| {
                for delay in STARTUP_REAPPLY {
                    cx.background_executor().timer(delay).await;
                    cx.update(|cx| {
                        // Only if the choice is still the same.
                        let now = diddy_ui::app_icon::current(cx);
                        if now.id == icon.id {
                            apply(icon, cx);
                        }
                    });
                }
            })
            .detach();
        }
    });
}

fn apply(icon: &'static diddy_ui::app_icon::AppIcon, cx: &mut App) {
    if let Err(error) = platform_apply(icon, cx) {
        tracing::warn!(%error, icon = icon.id, "could not change the app icon");
    }
}

/// The picture as straight RGBA, `size` pixels square.
pub(super) fn rgba(png: &[u8], size: u32) -> Result<Vec<u8>> {
    let source = tiny_skia::Pixmap::decode_png(png).context("decode the app icon")?;
    let mut target = tiny_skia::Pixmap::new(size, size).context("allocate the app icon")?;
    if source.width() == size && source.height() == size {
        target = source;
    } else {
        target.draw_pixmap(
            0,
            0,
            source.as_ref(),
            &tiny_skia::PixmapPaint {
                quality: tiny_skia::FilterQuality::Bicubic,
                ..Default::default()
            },
            tiny_skia::Transform::from_scale(
                size as f32 / source.width() as f32,
                size as f32 / source.height() as f32,
            ),
            None,
        );
    }
    Ok(target.take_demultiplied())
}

/// The value of `_NET_WM_ICON`: width, height, then one 0xAARRGGBB per pixel.
#[cfg(any(target_os = "linux", test))]
fn net_wm_icon(rgba: &[u8], size: u32) -> Vec<u32> {
    let mut data = vec![size, size];
    data.extend(
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|px| u32::from_be_bytes([px[3], px[0], px[1], px[2]])),
    );
    data
}

/// What `CreateIcon` wants for 32-bit pixels: the AND mask (the inverted
/// alpha, one byte per pixel, as winit and tray-icon pass it) and the colours
/// as BGRA.
#[cfg(any(windows, test))]
fn icon_bits(rgba: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let pixels = rgba.as_chunks::<4>().0;
    let and_mask = pixels.iter().map(|px| px[3].wrapping_sub(u8::MAX));
    let bgra = pixels.iter().flat_map(|px| [px[2], px[1], px[0], px[3]]);
    (and_mask.collect(), bgra.collect())
}

#[cfg(target_os = "linux")]
fn platform_apply(icon: &diddy_ui::app_icon::AppIcon, cx: &mut App) -> Result<()> {
    let data = net_wm_icon(&rgba(icon.png, 256)?, 256);
    for window in cx.windows() {
        window.update(cx, |_, window, _| {
            if let Err(error) = set_x11_icon(window, &data) {
                tracing::debug!(%error, "could not set the window icon");
            }
        })?;
    }
    Ok(())
}

/// Sets `_NET_WM_ICON` through a connection of our own (a window id is valid
/// on every connection to the display). Does nothing on Wayland.
#[cfg(target_os = "linux")]
fn set_x11_icon(window: &gpui::Window, data: &[u32]) -> Result<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    // GPUI's own `window_handle` is another thing.
    let handle =
        HasWindowHandle::window_handle(window).map_err(|error| anyhow::anyhow!("{error}"))?;
    let RawWindowHandle::Xcb(handle) = handle.as_raw() else {
        return Ok(());
    };
    let (connection, _) = RustConnection::connect(None)?;
    let atom = connection
        .intern_atom(false, b"_NET_WM_ICON")?
        .reply()?
        .atom;
    connection
        .change_property32(
            PropMode::REPLACE,
            handle.window.get(),
            atom,
            AtomEnum::CARDINAL,
            data,
        )?
        .check()?;
    connection.flush()?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn platform_apply(icon: &diddy_ui::app_icon::AppIcon, _cx: &mut App) -> Result<()> {
    use objc2::{AnyThread as _, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let main_thread = MainThreadMarker::new().context("not on the main thread")?;
    let data = NSData::with_bytes(icon.dock_png);
    let image = NSImage::initWithData(NSImage::alloc(), &data).context("decode the Dock icon")?;
    // SAFETY: on the main thread (checked above), with a valid image.
    #[allow(unsafe_code)]
    unsafe {
        NSApplication::sharedApplication(main_thread).setApplicationIconImage(Some(&image));
    }
    Ok(())
}

#[cfg(windows)]
fn platform_apply(icon: &diddy_ui::app_icon::AppIcon, cx: &mut App) -> Result<()> {
    let big = windows_icon(&rgba(icon.png, 256)?, 256)?;
    let small = windows_icon(&rgba(icon.png, 32)?, 32)?;
    for window in cx.windows() {
        window.update(cx, |_, window, _| {
            if let Err(error) = set_windows_icon(window, big, small) {
                tracing::debug!(%error, "could not set the window icon");
            }
        })?;
    }
    Ok(())
}

/// A native icon handle. It stays alive for the rest of the run: a window may
/// still show the previous one, and an icon is a few kilobytes.
#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_icon(rgba: &[u8], size: u32) -> Result<isize> {
    use windows::Win32::UI::WindowsAndMessaging::CreateIcon;

    let (and_mask, bgra) = icon_bits(rgba);
    // SAFETY: both buffers hold `size * size` pixels (the AND mask a byte per
    // pixel, more than the 1-bit mask needs) and outlive the call, which
    // copies them.
    let icon = unsafe {
        CreateIcon(
            None,
            size as i32,
            size as i32,
            1,
            32,
            and_mask.as_ptr(),
            bgra.as_ptr(),
        )
    }?;
    Ok(icon.0 as isize)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn set_windows_icon(window: &gpui::Window, big: isize, small: isize) -> Result<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GCLP_HICON, GCLP_HICONSM, ICON_BIG, ICON_SMALL, SendMessageW, SetClassLongPtrW, WM_SETICON,
    };

    // GPUI's own `window_handle` is another thing.
    let handle =
        HasWindowHandle::window_handle(window).map_err(|error| anyhow::anyhow!("{error}"))?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return Ok(());
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    // SAFETY: `hwnd` is the live window GPUI gave us, on the thread that owns
    // it; the icons are valid handles that are never destroyed.
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(big)),
        );
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(small)),
        );
        // The class is shared by every window, so a window opened later (from
        // the tray) has the icon too.
        SetClassLongPtrW(hwnd, GCLP_HICON, big);
        SetClassLongPtrW(hwnd, GCLP_HICONSM, small);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_scaled_to_the_asked_size_as_straight_rgba() {
        for icon in &diddy_ui::app_icon::ALL {
            for size in [32, 256] {
                let pixels = rgba(icon.png, size).expect(icon.id);
                assert_eq!(pixels.len(), (size * size * 4) as usize, "{}", icon.id);
                assert!(pixels.iter().any(|&value| value != 0), "{}", icon.id);
            }
        }
        assert!(rgba(b"not a png", 32).is_err());
    }

    #[test]
    fn the_x11_property_is_size_then_argb_pixels() {
        let rgba = [0x11, 0x22, 0x33, 0x44, 0xff, 0x00, 0x00, 0xff];
        assert_eq!(net_wm_icon(&rgba, 2), vec![2, 2, 0x4411_2233, 0xffff_0000]);
    }

    #[test]
    fn windows_wants_bgra_and_the_inverted_alpha_as_mask() {
        let (mask, bgra) = icon_bits(&[1, 2, 3, 255, 10, 20, 30, 0]);
        assert_eq!(mask, vec![0, 1]);
        assert_eq!(bgra, vec![3, 2, 1, 255, 30, 20, 10, 0]);
    }
}
