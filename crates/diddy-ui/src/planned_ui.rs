//! Controls of features whose backend is still open (`diddy_core::planned`):
//! every press of one fails with "… is not implemented yet (#N)". 0.1.0
//! leaves them out rather than ship buttons that always fail; the stubs stay
//! wired, so a feature comes back by flipping [`SHOW_PLANNED_FEATURES`] (to
//! work on it) or by dropping its check once its backend lands.
//!
//! Covers: the call bar's "Use Phone as Camera & Mic" (#90) and "Watch
//! together" (#89), the call reaction "Thumbs up" (#87), Settings →
//! Appearance's translation template and language file (#82), Settings →
//! Calls' SponsorBlock row (#83) and the Settings → Plugins page (#107).

/// Shows the controls of the planned features listed above.
pub const SHOW_PLANNED_FEATURES: bool = false;
