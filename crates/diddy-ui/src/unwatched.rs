//! Nobody looks at Diddy: its window is closed and it runs in the tray, or the user went away
//! from the computer. What is only kept to show things faster goes then; it comes back from the
//! store when it is needed.

use gpui::{App, Context, EntityId, Global};

use crate::spelling;
use crate::state::AppState;

type ReleaseHook = Box<dyn Fn(&mut App)>;

#[derive(Default)]
struct Hooks(Vec<(EntityId, ReleaseHook)>);

impl Global for Hooks {}

/// Registers `release` for as long as `cx`'s view lives.
pub(crate) fn on_release<V: 'static>(cx: &mut Context<V>, release: fn(&mut V)) {
    let (id, view) = (cx.entity_id(), cx.weak_entity());
    let hook: ReleaseHook = Box::new(move |cx| {
        let _ = view.update(cx, |view, _| release(view));
    });
    cx.default_global::<Hooks>().0.push((id, hook));
    cx.on_release(move |_, cx| {
        cx.default_global::<Hooks>()
            .0
            .retain(|(hook_id, _)| *hook_id != id);
    })
    .detach();
}

pub(crate) fn init(cx: &mut App) {
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            crate::plugin_page::destroy_embeds(cx);
            release(cx);
        }
    })
    .detach();
}

/// Releases caches that are only for switching rooms or off-screen content
/// while keeping the currently open room's visible messages intact.
pub(crate) fn release_hidden(cx: &mut App) {
    AppState::global(cx).read(cx).release_memory();
    if cx.has_global::<Hooks>() {
        let hooks = std::mem::take(&mut cx.global_mut::<Hooks>().0);
        for (_, hook) in &hooks {
            hook(cx);
        }
        cx.global_mut::<Hooks>().0.extend(hooks);
    }
    crate::views::media_message::release_captions(cx);
    crate::link_cache::release_unseen(cx);
    spelling::drop_dictionaries(cx);
}

pub(crate) fn release(cx: &mut App) {
    release_hidden(cx);
    crate::media_budget::release_unseen(cx);
    crate::originals::clear(cx);
    crate::nameplate_video::release(cx);
    crate::video_player::release_paused(cx);
    crate::track_player::release_paused(cx);
}
