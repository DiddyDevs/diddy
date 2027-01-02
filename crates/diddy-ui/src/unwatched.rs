//! Nobody looks at Diddy: its window is closed and it runs in the tray, or the user went away
//! from the computer. What is only kept to show things faster goes then; it comes back from the
//! store when it is needed.

use gpui::App;

use crate::spelling;
use crate::state::AppState;

pub(crate) fn init(cx: &mut App) {
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            crate::plugin_page::destroy_embeds(cx);
            release(cx);
        }
    })
    .detach();
}

/// What the next room that is opened or the next text that is typed loads again.
pub(crate) fn release_caches(cx: &mut App) {
    AppState::global(cx).read(cx).release_memory();
    spelling::drop_dictionaries(cx);
}

pub(crate) fn release(cx: &mut App) {
    release_caches(cx);
    crate::media_budget::release_unseen(cx);
    crate::originals::clear(cx);
    crate::nameplate_video::release(cx);
    crate::video_player::release_paused(cx);
    crate::track_player::release_paused(cx);
}
