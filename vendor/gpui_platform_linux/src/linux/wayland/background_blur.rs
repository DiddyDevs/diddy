//! Diddy patch: tells the app whether the compositor blurs what is behind a window, so that it
//! only makes its windows see-through where that stays readable.

use std::cell::Cell;

use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::{
    Event, ExtBackgroundEffectManagerV1,
};

use super::blur_support::BlurSupport;
use super::client::{Globals, WaylandClientStatePtr};

thread_local! {
    /// What the compositor of this thread's platform has. Nothing without a Wayland connection.
    static SUPPORT: Cell<BlurSupport> = const {
        Cell::new(BlurSupport {
            effects: None,
            kde: false,
        })
    };
}

/// Whether a window with `WindowBackgroundAppearance::Blurred` has what is behind it blurred. It
/// may change while the app runs; the windows then report a changed appearance.
pub fn blurs_behind_windows() -> bool {
    SUPPORT.get().blurs()
}

/// A new connection: its compositor says what it can do right after this.
pub(super) fn connected(globals: &Globals) {
    SUPPORT.set(BlurSupport {
        effects: globals.background_effects_manager.as_ref().map(|_| false),
        kde: globals.kde_blur_manager.is_some(),
    });
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for WaylandClientStatePtr {
    fn event(
        this: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Event::Capabilities { flags } = event else {
            return;
        };
        let before = SUPPORT.get();
        // The bits as they came: with one we do not know, `flags` is `WEnum::Unknown`.
        let now = before.announced(flags.into());
        SUPPORT.set(now);
        if now.blurs() == before.blurs() {
            return;
        }
        let client = this.get_client();
        let (appearance, windows) = {
            let state = client.borrow();
            let appearance = state.common.borrow().appearance;
            let windows: Vec<_> = state.windows.values().cloned().collect();
            (appearance, windows)
        };
        for mut window in windows {
            window.set_appearance(appearance);
        }
    }
}
