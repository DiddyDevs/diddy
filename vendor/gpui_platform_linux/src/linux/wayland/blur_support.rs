//! Diddy patch: whether the compositor blurs what is behind a window. No GPUI in here, so that
//! `crates/diddy/tests/blur_support.rs` can include it.

/// What the compositor has for blurring what is behind a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlurSupport {
    /// What `ext_background_effect_manager_v1` can do as it last said: to blur, or nothing.
    /// `None` without that protocol.
    pub(crate) effects: Option<bool>,
    /// `org_kde_kwin_blur_manager` is there, which the compositor only offers while it blurs.
    pub(crate) kde: bool,
}

/// `blur` of the protocol's `capability`, which is a set of bits.
const BLUR: u32 = 1;

impl BlurSupport {
    /// The compositor announced these `capabilities`. It may have some that we do not know.
    pub(crate) fn announced(self, capabilities: u32) -> Self {
        Self {
            effects: Some(capabilities & BLUR != 0),
            ..self
        }
    }

    /// `update_window` asks the KDE protocol only without the other one, so that one decides.
    pub(crate) fn blurs(self) -> bool {
        self.effects.unwrap_or(self.kde)
    }
}
