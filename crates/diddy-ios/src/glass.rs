//! The system's Liquid Glass, which bends and blurs what lies under it, has light on its edge and
//! casts a shadow. Since iOS 26; what is drawn on it stays Diddy's.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ptr::NonNull;

use gpui::{App, NativeView, Window};
use gpui_platform_ios::ios;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, MainThreadOnly as _};
use objc2_ui_kit::{
    UICornerConfiguration, UIGlassEffect, UIGlassEffectStyle, UIUserInterfaceStyle,
    UIVisualEffectView,
};

thread_local! {
    static CAPSULES: RefCell<Vec<Retained<UIVisualEffectView>>> = const { RefCell::new(Vec::new()) };
}

/// Round at both ends, whatever its size becomes.
pub fn capsule(window: &mut Window, cx: &mut App) -> Option<NativeView> {
    AnyClass::get(c"UIGlassEffect")?;
    let main = MainThreadMarker::new()?;
    let effect = UIGlassEffect::effectWithStyle(UIGlassEffectStyle::Regular, main);
    let view = UIVisualEffectView::initWithEffect(UIVisualEffectView::alloc(main), Some(&effect));
    view.setCornerConfiguration(&UICornerConfiguration::capsuleConfiguration());
    view.setOverrideUserInterfaceStyle(style(ios::is_dark()));
    // SAFETY: a new `UIView` without a superview, which nobody else moves.
    let shown = unsafe { NativeView::new(NonNull::from(&*view).cast(), window, cx) };
    match shown {
        Ok(shown) => {
            CAPSULES.with_borrow_mut(|capsules| capsules.push(view));
            Some(shown)
        }
        Err(err) => {
            tracing::error!("no glass: {err:#}");
            None
        }
    }
}

/// The look of the theme, which may be another one than the system's.
pub fn set_dark(dark: bool) {
    CAPSULES.with_borrow(|capsules| {
        for capsule in capsules {
            capsule.setOverrideUserInterfaceStyle(style(dark));
        }
    });
}

fn style(dark: bool) -> UIUserInterfaceStyle {
    if dark {
        UIUserInterfaceStyle::Dark
    } else {
        UIUserInterfaceStyle::Light
    }
}
