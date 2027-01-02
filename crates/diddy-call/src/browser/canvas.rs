//! Canvases of the page on their way to the window.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use js_sys::Object;

thread_local! {
    static CANVASES: RefCell<HashMap<u32, Object>> = RefCell::default();
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// Stands for a canvas: what the page owns cannot itself be in a [`FrameSlot`], which other
/// systems share between threads. Dropping it lets go of the canvas.
///
/// [`FrameSlot`]: crate::view::FrameSlot
#[derive(Debug)]
pub struct Canvas(u32);

impl Canvas {
    pub(super) fn new(element: Object) -> Self {
        let id = NEXT.get();
        NEXT.set(id.wrapping_add(1));
        CANVASES.with_borrow_mut(|canvases| canvases.insert(id, element));
        Self(id)
    }

    /// The `HTMLCanvasElement`.
    pub fn element(&self) -> Option<Object> {
        CANVASES.with_borrow(|canvases| canvases.get(&self.0).cloned())
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        CANVASES.with_borrow_mut(|canvases| canvases.remove(&self.0));
    }
}
