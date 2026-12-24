//! A plugin's page in a child webview (macOS: WKWebView, Windows: WebView2), placed over the
//! page area of the call view. Native views draw above everything GPUI draws, so the owner
//! hides it whenever the area is not on screen or something is over it.
//!
//! wry puts a child at logical pixels from the top left of the window's content (macOS: of the
//! content view, which it flips itself; Windows: of the client area, converted with the DPI of
//! the window), the same space as GPUI's element bounds.

use gpui::Window;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{NewWindowResponse, PermissionKind, PermissionResponse, Rect, WebView, WebViewBuilder};

use crate::plugin_page_model::LogicalRect;

/// What a plugin's page gets when it asks for a permission: nothing the user would have to
/// agree to. Without a handler wry grants camera and microphone on macOS without a question, on
/// the access Diddy itself has for calls.
fn permission_answer(kind: PermissionKind) -> PermissionResponse {
    match kind {
        // Windows asks about autoplay too, and the video player needs it.
        PermissionKind::Autoplay => PermissionResponse::Default,
        _ => PermissionResponse::Deny,
    }
}

#[derive(Default)]
pub struct Embedded {
    view: Option<WebView>,
    shown: bool,
    placed: Option<LogicalRect>,
}

fn wry_rect(rect: LogicalRect) -> Rect {
    Rect {
        position: LogicalPosition::new(rect.x, rect.y).into(),
        size: LogicalSize::new(rect.width, rect.height).into(),
    }
}

impl Embedded {
    /// Shows the page at `url` in `rect`, creating the webview the first time; `allowed` decides
    /// where it may navigate (see `plugin_page_model::navigation_allowed`). An error means
    /// the platform has no webview to offer (the owner then falls back to the browser).
    pub fn show(
        &mut self,
        window: &Window,
        url: &str,
        rect: LogicalRect,
        allowed: impl Fn(String) -> bool + 'static,
    ) -> Result<(), String> {
        let Some(view) = &self.view else {
            let view = WebViewBuilder::new()
                .with_url(url)
                .with_bounds(wry_rect(rect))
                .with_autoplay(true)
                .with_permission_handler(permission_answer)
                .with_background_color((0, 0, 0, 255))
                // Links of the page (a player's "Watch on YouTube", ...) do not open windows of
                // their own; the plugin's panel can have a link for the browser.
                .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                .with_navigation_handler(move |target| {
                    let allow = allowed(target.clone());
                    if !allow {
                        tracing::info!(%target, "the plugin page may not go there");
                    }
                    allow
                })
                .build_as_child(window)
                .map_err(|error| error.to_string())?;
            self.view = Some(view);
            self.shown = true;
            self.placed = Some(rect);
            return Ok(());
        };
        if self.placed != Some(rect) {
            view.set_bounds(wry_rect(rect))
                .map_err(|error| error.to_string())?;
            self.placed = Some(rect);
        }
        if !self.shown {
            view.set_visible(true).map_err(|error| error.to_string())?;
            self.shown = true;
        }
        Ok(())
    }

    /// Takes the webview off the screen; the page keeps playing in it.
    pub fn hide(&mut self) {
        if self.shown
            && let Some(view) = &self.view
        {
            if let Err(error) = view.set_visible(false) {
                tracing::debug!(%error, "could not hide the player webview");
            }
            self.shown = false;
        }
    }

    /// Ends the page (and the video) for good.
    pub fn destroy(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_page_gets_autoplay_and_nothing_else() {
        for kind in [
            PermissionKind::Microphone,
            PermissionKind::Camera,
            PermissionKind::DisplayCapture,
            PermissionKind::Geolocation,
            PermissionKind::ClipboardRead,
            PermissionKind::Other,
        ] {
            assert_eq!(permission_answer(kind), PermissionResponse::Deny, "{kind}");
        }
        assert_eq!(
            permission_answer(PermissionKind::Autoplay),
            PermissionResponse::Default
        );
    }
}
