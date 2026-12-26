use std::path::PathBuf;
use std::time::Duration;

use diddy_core::window_state::{self, Rect, WindowState};
use gpui::{
    App, Bounds, Context, Global, Pixels, Size, Task, Window, WindowBounds, point, px, size,
};

const DEFAULT_SIZE: (f32, f32) = (1200., 800.);
/// The width the columns are laid out for: leaves 452 px for the room beside the rail, room list
/// and card edge. Drawers float above the room in narrower windows.
pub(crate) const COLUMNS_WIDTH: f32 = 800.;
/// Below [`COLUMNS_WIDTH`] the layout is that of a phone, see [`crate::phone_model`].
const MIN_SIZE: (i32, i32) = (360, 540);
/// Whether the app decides on the size of its window. A page and a phone app fill what they get.
const OWN_SIZE: bool = !cfg!(any(target_family = "wasm", target_os = "ios"));
const SAVE_DELAY: Duration = Duration::from_millis(500);

struct StateFile(PathBuf);

impl Global for StateFile {}

/// Call once before the first window opens.
pub(crate) fn init(path: PathBuf, cx: &mut App) {
    cx.set_global(StateFile(path));
    // Quitting does not close the window first, so the state is saved here too.
    cx.on_app_quit(|cx| {
        if let Some(window) = cx.windows().first() {
            let _ = window.update(cx, |_, window, cx| save_now(window, cx));
        }
        async {}
    })
    .detach();
}

pub(crate) fn min_size() -> Size<Pixels> {
    // A test makes it as low as a phone on its side.
    if cfg!(feature = "test-control") {
        return size(px(320.), px(320.));
    }
    size(px(MIN_SIZE.0 as f32), px(MIN_SIZE.1 as f32))
}

/// A window manager can ignore the native minimum (for example on X11).
/// Leave maximised, fullscreen and minimised windows to the OS.
fn resize_target(bounds: WindowBounds) -> Option<Size<Pixels>> {
    let WindowBounds::Windowed(bounds) = bounds else {
        return None;
    };
    let current = bounds.size;
    if current.width <= px(0.) || current.height <= px(0.) {
        return None;
    }
    let minimum = min_size();
    let target = size(
        current.width.max(minimum.width),
        current.height.max(minimum.height),
    );
    (target != current).then_some(target)
}

/// Where the main window opens: the saved bounds moved onto a display, or a
/// centred default window.
pub(crate) fn initial(cx: &App) -> WindowBounds {
    let saved = cx
        .try_global::<StateFile>()
        .and_then(|file| window_state::load(&file.0));
    if let Some(saved) = saved
        && let Some(rect) = window_state::restore(saved.rect(), &work_areas(cx), MIN_SIZE)
    {
        let bounds = Bounds::new(
            point(px(rect.x as f32), px(rect.y as f32)),
            size(px(rect.width as f32), px(rect.height as f32)),
        );
        return if saved.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
    }
    WindowBounds::Windowed(Bounds::centered(
        None,
        size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)),
        cx,
    ))
}

/// Saves the window's state whenever it is moved, resized or closed.
pub(crate) fn remember<T: 'static>(window: &mut Window, cx: &mut Context<T>) {
    let Some(path) = cx.try_global::<StateFile>().map(|file| file.0.clone()) else {
        return;
    };
    let mut pending: Option<Task<()>> = None;
    // Ask only once if a tiling window manager insists on smaller bounds.
    let mut correcting = false;
    cx.observe_window_bounds(window, move |_, window, cx| {
        let target = resize_target(window.window_bounds());
        if let Some(size) = target
            && OWN_SIZE
            && !correcting
        {
            window.resize(size);
        }
        correcting = target.is_some();
        let state = current(window);
        let path = path.clone();
        let executor = cx.background_executor().clone();
        let task = executor.clone().spawn(async move {
            executor.timer(SAVE_DELAY).await;
            write(&path, &state);
        });
        // Dropping the previous task cancels the write that was still waiting.
        drop(pending.replace(task));
    })
    .detach();
    window.on_window_should_close(cx, |window, cx| {
        save_now(window, cx);
        true
    });
}

/// What the close button of the window does.
pub fn close_window(window: &mut Window, cx: &mut App) {
    save_now(window, cx);
    window.remove_window();
}

fn save_now(window: &Window, cx: &App) {
    if let Some(file) = cx.try_global::<StateFile>() {
        write(&file.0, &current(window));
    }
}

fn write(path: &std::path::Path, state: &WindowState) {
    if let Err(err) = window_state::save(path, state) {
        tracing::warn!(%err, "could not save the window state");
    }
}

/// The window's restore bounds: a maximised window keeps the size it goes
/// back to.
fn current(window: &Window) -> WindowState {
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(bounds) => (bounds, false),
        WindowBounds::Maximized(bounds) => (bounds, true),
        WindowBounds::Fullscreen(bounds) => (bounds, false),
    };
    WindowState {
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        width: f32::from(bounds.size.width).round() as i32,
        height: f32::from(bounds.size.height).round() as i32,
        maximized,
    }
}

/// The work areas of all displays, the primary one first.
fn work_areas(cx: &App) -> Vec<Rect> {
    let primary = cx.primary_display().map(|display| display.id());
    let mut displays = cx.displays();
    displays.sort_by_key(|display| Some(display.id()) != primary);
    displays
        .iter()
        .map(|display| {
            let area = display.visible_bounds();
            Rect {
                x: f32::from(area.origin.x).round() as i32,
                y: f32::from(area.origin.y).round() as i32,
                width: f32::from(area.size.width).round() as i32,
                height: f32::from(area.size.height).round() as i32,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_undersized_windowed_bounds_are_corrected() {
        let small = Bounds::new(point(px(0.), px(0.)), size(px(320.), px(300.)));
        assert_eq!(
            resize_target(WindowBounds::Windowed(small)),
            Some(min_size())
        );
        assert_eq!(resize_target(WindowBounds::Maximized(small)), None);
        assert_eq!(resize_target(WindowBounds::Fullscreen(small)), None);
        let windowed = |w, h| WindowBounds::Windowed(Bounds::new(small.origin, size(px(w), px(h))));
        assert_eq!(
            resize_target(windowed(300., 600.)),
            Some(size(px(360.), px(600.)))
        );
        assert_eq!(
            resize_target(windowed(1000., 500.)),
            Some(size(px(1000.), px(540.)))
        );
        assert_eq!(resize_target(windowed(360., 540.)), None);
        assert_eq!(resize_target(windowed(1200., 800.)), None);
        assert_eq!(resize_target(windowed(0., 0.)), None);
    }
}
