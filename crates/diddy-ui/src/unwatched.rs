//! Nobody looks at Diddy: its window is closed and it runs in the tray, or the user went away
//! from the computer. What is only kept to show things faster goes then; it comes back from the
//! store when it is needed.

use gpui::App;

use crate::spelling;
use crate::state::AppState;

pub(crate) fn init(cx: &mut App) {
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            release(cx);
        }
    })
    .detach();
}

pub(crate) fn release(cx: &mut App) {
    AppState::global(cx).read(cx).release_memory();
    crate::media_budget::release_unseen(cx);
    spelling::drop_dictionaries(cx);
}
