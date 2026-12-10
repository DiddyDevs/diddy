//! Keeps the main window's size, position and maximised state across
//! restarts, like the previous client. The rules are in
//! [`diddy_core::window_state`]; this is the GPUI glue.

use std::path::PathBuf;
use std::time::Duration;

use diddy_core::window_state::{self, Rect, WindowState};
use gpui::{
    App, Bounds, Context, Global, Pixels, Size, Task, Window, WindowBounds, point, px, size,
};

/// Size of the first window, as in the previous client.
const DEFAULT_SIZE: (f32, f32) = (1200., 800.);
/// Smallest the window can be made.
pub(crate) const MIN_SIZE: (i32, i32) = (720, 480);
/// Moving and resizing report many changes; the file is written once
/// things settle, as in the previous client.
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
    size(px(MIN_SIZE.0 as f32), px(MIN_SIZE.1 as f32))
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
    cx.observe_window_bounds(window, move |_, window, cx| {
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
