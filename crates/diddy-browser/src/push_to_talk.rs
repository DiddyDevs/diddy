//! The browser has no calls, so no key is taken for talking.

use gpui::App;

pub fn uses_key(_: &str, _: &App) -> bool {
    false
}
