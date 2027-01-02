//! What a hidden window gives up: minimised, on another desktop or under other
//! windows, where the system tells. Pictures that are not on screen go, and the
//! textures of those that are; the pixels of these stay, so showing the window
//! again uploads them and looks as before in its first frame. After some minutes
//! the caches go that only save time ([`crate::unwatched::release_caches`]).
//!
//! For a window that is closed to the tray, and a user who is away, see
//! [`crate::unwatched`].

use std::time::Duration;

use gpui::{Context, Task, Window};

use crate::media_budget;
use crate::theme;
use crate::views::DiddyRoot;

/// Not for a window that is only passed by when switching.
const REST_AFTER: Duration = Duration::from_secs(5);
/// When what makes switching rooms fast goes as well. Somebody who works in
/// other windows comes back to Diddy every few minutes and must not wait then.
const RELEASE_AFTER: Duration = Duration::from_secs(5 * 60);

/// Follows whether `window` is hidden for as long as it is open.
pub fn follow(window: &mut Window, cx: &mut Context<DiddyRoot>) {
    awake(cx);
    let mut resting: Option<Task<()>> = None;
    let root = cx.weak_entity();
    window
        .observe_window_visibility(move |visibility, window, cx| {
            if visibility.is_visible() {
                resting = None;
                if theme::pictures_rest() {
                    awake(cx);
                    window.refresh();
                }
            } else if resting.is_none() {
                let root = root.clone();
                resting = Some(window.spawn(cx, async move |cx| {
                    cx.background_executor().timer(REST_AFTER).await;
                    cx.update(|window, cx| rest(&root, window, cx)).ok();
                    cx.background_executor().timer(RELEASE_AFTER).await;
                    cx.update(|_, cx| crate::unwatched::release_caches(cx)).ok();
                }));
            }
        })
        .detach();
}

fn awake(cx: &mut gpui::App) {
    theme::rest(false);
    media_budget::set_hidden(false, cx);
}

/// Every decoded picture in memory, by kind: entries and bytes.
fn log_pictures(when: &str, cx: &mut gpui::App) {
    for usage in media_budget::usage(cx) {
        tracing::debug!(when, usage.kind, usage.entries, usage.bytes, "pictures");
    }
}

fn rest(root: &gpui::WeakEntity<DiddyRoot>, window: &mut Window, cx: &mut gpui::App) {
    theme::rest(true);
    media_budget::set_hidden(true, cx);
    crate::originals::clear(cx);
    crate::nameplate_video::release(cx);
    // GPUI keeps the textures of the last frame, and draws no frame by itself
    // while the window is hidden.
    window.refresh();
    window.draw(cx).clear(cx);
    media_budget::free_textures(cx);
    log_pictures("window hidden", cx);
    if let Some(root) = root.upgrade() {
        root.read(cx)
            .backdrop()
            .update(cx, |backdrop, cx| backdrop.free_textures(window, cx));
        root.read(cx)
            .workspace()
            .update(cx, |workspace, cx| workspace.release_hidden_frames(cx));
    }
}
