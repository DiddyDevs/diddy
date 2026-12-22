//! Controls of features whose backend is still open (`diddy_core::planned`):
//! every press of one fails with "… is not implemented yet (#N)". 0.1.0
//! leaves them out rather than ship buttons that always fail; the stubs stay
//! wired, so a feature comes back by flipping [`SHOW_PLANNED_FEATURES`] (to
//! work on it) or by dropping its check once its backend lands.
//!
//! No control is behind it at the moment; the settings search still asks it
//! (`views::settings::search_index`).

/// Shows the controls of the planned features listed above.
pub const SHOW_PLANNED_FEATURES: bool = false;
