use crate::plugin_page_model::LogicalRect;
use gpui::Window;
use wry::{
    NewWindowResponse, PermissionKind, PermissionResponse, Rect, WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
    http,
};

pub struct Surface {
    view: WebView,
    placed: LogicalRect,
}

impl Surface {
    pub fn new(url: &str, window: &Window, rect: LogicalRect) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        let parent = {
            let parent = gpui_platform_linux::xlib_parent(window)
                .ok_or("Wayland has no X11 child surface")?;
            if !gtk::is_initialized() {
                gtk::gdk::set_allowed_backends("x11");
                gtk::init().map_err(|e| e.to_string())?;
            }
            parent
        };
        #[cfg(target_os = "linux")]
        let window = &parent;
        // Direct webview embeds need an app identity (YouTube error 153).
        let mut headers = http::HeaderMap::new();
        let identity = if cfg!(target_os = "ios") {
            "https://app.diddy.ios/"
        } else {
            "https://app.diddy.Diddy/"
        };
        headers.insert(
            http::header::REFERER,
            http::HeaderValue::from_static(identity),
        );
        let allowed = url.to_owned();
        let view = WebViewBuilder::new()
            .with_url_and_headers(url, headers)
            .with_bounds(bounds(rect))
            .with_autoplay(true)
            .with_permission_handler(|kind| match kind {
                PermissionKind::Autoplay => PermissionResponse::Allow,
                _ => PermissionResponse::Deny,
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_navigation_handler(move |target| target == allowed || target == "about:blank")
            .build_as_child(window)
            .map_err(|e| e.to_string())?;
        position(&view, rect)?;
        Ok(Self { view, placed: rect })
    }

    pub fn place(&mut self, rect: LogicalRect) -> Result<(), String> {
        if self.placed != rect {
            position(&self.view, rect)?;
            self.placed = rect;
        }
        Ok(())
    }
}

fn bounds(rect: LogicalRect) -> Rect {
    Rect {
        position: LogicalPosition::new(rect.x, rect.y).into(),
        size: LogicalSize::new(rect.width, rect.height).into(),
    }
}

#[cfg(not(target_os = "ios"))]
fn position(view: &WebView, rect: LogicalRect) -> Result<(), String> {
    view.set_bounds(bounds(rect)).map_err(|e| e.to_string())
}

// Wry's set_bounds is a no-op on UIKit.
#[cfg(target_os = "ios")]
fn position(view: &WebView, rect: LogicalRect) -> Result<(), String> {
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use wry::WebViewExtIOS;
    view.webview().setFrame(CGRect::new(
        CGPoint::new(rect.x, rect.y),
        CGSize::new(rect.width, rect.height),
    ));
    Ok(())
}
