//! Files dragged onto the browser client. GPUI only keeps the browser from
//! opening them: it has no paths to hand over. Here they get the ones of
//! [`diddy_core::chosen_files`], and the window sees them as on the desktop.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{AnyWindowHandle, App, AsyncApp, ExternalPaths, FileDropEvent, InputEvent as _, point};
use gpui::{AppContext as _, Pixels, Point, px};
use web_sys::DragEvent;
use web_sys::wasm_bindgen::JsCast as _;
use web_sys::wasm_bindgen::closure::Closure;

/// Listens for as long as the page is open.
pub(crate) fn listen(window: AnyWindowHandle, cx: &App) {
    let Some(page) = web_sys::window() else {
        return;
    };
    let cx = cx.to_async();
    // Whether the window knows that files are over it.
    let inside = Rc::new(Cell::new(false));
    let on = |name: &str, handle: Box<dyn Fn(DragEvent)>| {
        let handle = Closure::<dyn Fn(DragEvent)>::new(handle);
        let listening =
            page.add_event_listener_with_callback(name, handle.as_ref().unchecked_ref());
        if listening.is_err() {
            tracing::warn!("cannot listen for {name}");
        }
        handle.forget();
    };
    on("dragover", {
        let (cx, inside) = (cx.clone(), inside.clone());
        Box::new(move |event| {
            if !has_files(&event) {
                return;
            }
            let position = position(&event);
            let news = if inside.replace(true) {
                FileDropEvent::Pending { position }
            } else {
                // Which files they are is told when they are dropped.
                entered(position, Vec::new())
            };
            tell(window, news, &cx);
        })
    });
    on("dragleave", {
        let (cx, inside) = (cx.clone(), inside.clone());
        Box::new(move |event| {
            // From one part of the page to another it is not leaving.
            if event.related_target().is_none() && inside.replace(false) {
                tell(window, FileDropEvent::Exited, &cx);
            }
        })
    });
    on(
        "drop",
        Box::new(move |event| {
            if inside.replace(false) {
                tell(window, FileDropEvent::Exited, &cx);
            }
            let files = event.data_transfer().and_then(|dragged| dragged.files());
            let Some(files) = files.filter(|files| files.length() > 0) else {
                return;
            };
            let position = position(&event);
            let held = diddy_core::chosen_files::hold(&files);
            cx.spawn(async move |cx| {
                let paths = held.await;
                tell(window, entered(position, paths), cx);
                tell(window, FileDropEvent::Submit { position }, cx);
            })
            .detach();
        }),
    );
}

/// Whether files are dragged, not text or a link.
fn has_files(event: &DragEvent) -> bool {
    event
        .data_transfer()
        .is_some_and(|dragged| dragged.types().includes(&"Files".into(), 0))
}

/// The canvas fills the page.
fn position(event: &DragEvent) -> Point<Pixels> {
    point(px(event.client_x() as f32), px(event.client_y() as f32))
}

fn entered(position: Point<Pixels>, paths: Vec<std::path::PathBuf>) -> FileDropEvent {
    FileDropEvent::Entered {
        position,
        paths: ExternalPaths(paths.into()),
    }
}

fn tell(window: AnyWindowHandle, news: FileDropEvent, cx: &AsyncApp) {
    let told = cx.clone().update_window(window, |_, window, cx| {
        window.dispatch_event(news.to_platform_input(), cx);
    });
    if let Err(error) = told {
        tracing::warn!("cannot pass on dragged files: {error:#}");
    }
}
