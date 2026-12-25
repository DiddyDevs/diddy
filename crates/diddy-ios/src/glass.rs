//! Liquid Glass of the system under what Diddy draws, and round buttons of it. Since iOS 26.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;

use diddy_ui::native::{self, Glass, GlassButton};
use gpui::{App, AsyncApp, NativeView, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSData, NSString};
use objc2_ui_kit::{
    UIButton, UIButtonConfiguration, UIButtonConfigurationCornerStyle, UIControlEvents,
    UICornerConfiguration, UICornerRadius, UIGlassEffect, UIGlassEffectStyle, UIImage,
    UIImageRenderingMode, UIUserInterfaceStyle, UIView, UIVisualEffectView,
};

use crate::system::color;

enum Kind {
    Pane(Retained<UIVisualEffectView>),
    Button {
        button: Retained<UIButton>,
        /// The button does not keep it.
        _target: Retained<Target>,
    },
}

struct Shown {
    kind: Kind,
    view: NativeView,
    drawn: Option<Glass>,
}

thread_local! {
    static SHOWN: RefCell<HashMap<&'static str, Shown>> = RefCell::default();
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: `NSObject` has no requirements for subclasses, and this one has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "DiddyGlassTarget"]
    #[ivars = &'static str]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(pressed))]
        fn pressed(&self) {
            // iOS calls from its run loop, where the app is not busy.
            if let Some(app) = APP.with_borrow(Clone::clone) {
                app.update(|cx| native::press_glass(self.ivars(), cx));
            }
        }
    }
);

/// The glass with the name `id`, looking as `wanted`.
pub fn show(
    id: &'static str,
    wanted: &Glass,
    window: &mut Window,
    cx: &mut App,
) -> Option<NativeView> {
    AnyClass::get(c"UIGlassEffect")?;
    let main = MainThreadMarker::new()?;
    SHOWN.with_borrow_mut(|shown| {
        if !shown.contains_key(id) {
            APP.set(Some(cx.to_async()));
            shown.insert(id, Shown::new(id, wanted, main, window, cx)?);
        }
        let shown = shown.get_mut(id)?;
        shown.update(wanted, main);
        Some(shown.view.clone())
    })
}

impl Shown {
    fn new(
        id: &'static str,
        wanted: &Glass,
        main: MainThreadMarker,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Self> {
        let kind = if wanted.button.is_some() {
            let button = UIButton::initWithFrame(UIButton::alloc(main), CGRect::ZERO);
            let target = Target::alloc(main).set_ivars(id);
            // SAFETY: the initializer of `NSObject`.
            let target: Retained<Target> = unsafe { msg_send![super(target), init] };
            // SAFETY: the target has the method, and lives as long as the button.
            unsafe {
                let target: &AnyObject = &target;
                button.addTarget_action_forControlEvents(
                    Some(target),
                    sel!(pressed),
                    UIControlEvents::TouchUpInside,
                );
            }
            Kind::Button {
                button,
                _target: target,
            }
        } else {
            let effect = UIGlassEffect::effectWithStyle(UIGlassEffectStyle::Regular, main);
            let pane =
                UIVisualEffectView::initWithEffect(UIVisualEffectView::alloc(main), Some(&effect));
            // Fingers are for what Diddy draws on it.
            pane.setUserInteractionEnabled(false);
            Kind::Pane(pane)
        };
        let view: &UIView = match &kind {
            Kind::Pane(pane) => pane,
            Kind::Button { button, .. } => button,
        };
        // SAFETY: a new `UIView` without a superview, which nobody else moves.
        let view = unsafe { NativeView::new(NonNull::from(view).cast(), window, cx) }
            .inspect_err(|err| tracing::error!("no glass: {err:#}"))
            .ok()?;
        Some(Self {
            kind,
            view,
            drawn: None,
        })
    }

    fn update(&mut self, wanted: &Glass, main: MainThreadMarker) {
        if self.drawn.as_ref() == Some(wanted) {
            return;
        }
        let style = if wanted.dark {
            UIUserInterfaceStyle::Dark
        } else {
            UIUserInterfaceStyle::Light
        };
        match &self.kind {
            Kind::Pane(pane) => {
                pane.setOverrideUserInterfaceStyle(style);
                let corners = match wanted.radius {
                    Some(radius) => {
                        let radius = UICornerRadius::fixedRadius(radius.into());
                        UICornerConfiguration::configurationWithRadius(&radius)
                    }
                    None => UICornerConfiguration::capsuleConfiguration(),
                };
                pane.setCornerConfiguration(&corners);
            }
            Kind::Button { button, .. } => {
                button.setOverrideUserInterfaceStyle(style);
                if let Some(look) = &wanted.button {
                    button.setAlpha(look.opacity.into());
                    // Fading a bar should not rebuild the button's configuration every frame.
                    let previous = self.drawn.as_ref().and_then(|glass| glass.button.as_ref());
                    if previous.is_none_or(|old| !same_button(old, look)) {
                        dress(button, look, main);
                    }
                }
            }
        }
        self.drawn = Some(wanted.clone());
    }
}

fn same_button(old: &GlassButton, new: &GlassButton) -> bool {
    old.label == new.label
        && old.picture == new.picture
        && old.scale == new.scale
        && old.tint == new.tint
        && old.enabled == new.enabled
}

fn dress(button: &UIButton, look: &GlassButton, main: MainThreadMarker) {
    let configuration = UIButtonConfiguration::glassButtonConfiguration(main);
    let picture =
        UIImage::imageWithData_scale(&NSData::with_bytes(&look.picture), look.scale.into())
            .map(|picture| picture.imageWithRenderingMode(UIImageRenderingMode::AlwaysTemplate));
    configuration.setImage(picture.as_deref());
    configuration.setCornerStyle(UIButtonConfigurationCornerStyle::Capsule);
    configuration.setBaseForegroundColor(Some(&color(look.tint)));
    button.setConfiguration(Some(&configuration));
    button.setEnabled(look.enabled);
    let label = NSString::from_str(&look.label);
    // SAFETY: every `NSObject` takes a string or null for this in UIKit.
    let () = unsafe { msg_send![button, setAccessibilityLabel: &*label] };
}
