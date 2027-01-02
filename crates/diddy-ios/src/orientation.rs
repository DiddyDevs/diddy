//! Which way up the interface is, for the camera's picture. The interface rather than gravity,
//! so that rotation lock counts for video too.
//!
//! The device's own notification comes before the interface has turned, and also for turns the
//! interface does not follow. The window scene's geometry is observed instead: it changes when
//! the interface does, half turns that resize nothing included.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{
    NSKeyValueObservingOptions, NSNotification, NSNotificationCenter, NSObject,
    NSObjectNSKeyValueObserverRegistration as _, NSOperationQueue, NSString, ns_string,
};
use objc2_ui_kit::{UIInterfaceOrientation, UIWindowDidBecomeKeyNotification, UIWindowScene};

use crate::system::{key_window, later};

/// An unknown orientation keeps the last one.
fn read(scene: &UIWindowScene) {
    use diddy_core::Held;

    let held = match scene.effectiveGeometry().interfaceOrientation() {
        UIInterfaceOrientation::Portrait => Held::Portrait,
        UIInterfaceOrientation::PortraitUpsideDown => Held::UpsideDown,
        UIInterfaceOrientation::LandscapeLeft => Held::LandscapeLeft,
        UIInterfaceOrientation::LandscapeRight => Held::LandscapeRight,
        _ => return,
    };
    diddy_core::set_held(held);
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "DiddyOrientationObserver"]
    struct Observer;

    impl Observer {
        // The one key path observed is the geometry of a window scene.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(
            &self,
            _path: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&AnyObject>,
            _context: *mut c_void,
        ) {
            if let Some(scene) = object.and_then(|object| object.downcast_ref::<UIWindowScene>()) {
                read(scene);
            }
        }
    }
);

thread_local! {
    /// The scene being observed, kept with its observer.
    static OBSERVED: RefCell<Option<(Retained<UIWindowScene>, Retained<Observer>)>> =
        const { RefCell::new(None) };
}

/// Reads the orientation of the key window's scene and observes it from now on. Again does
/// no harm.
pub fn look() {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let Some(scene) = key_window(main).and_then(|window| window.windowScene()) else {
        return;
    };
    read(&scene);
    let path = ns_string!("effectiveGeometry");
    OBSERVED.with_borrow_mut(|observed| {
        if observed.as_ref().is_some_and(|(seen, _)| *seen == scene) {
            return;
        }
        if let Some((old, observer)) = observed.take() {
            // SAFETY: added below, for the same key path.
            unsafe { old.removeObserver_forKeyPath(&observer, path) };
        }
        // SAFETY: NSObject's plain initialiser.
        let observer: Retained<Observer> = unsafe { msg_send![Observer::alloc(main), init] };
        // SAFETY: the observer answers the callback, and is kept as long as it is registered.
        // The geometry changes on the main thread.
        unsafe {
            scene.addObserver_forKeyPath_options_context(
                &observer,
                path,
                NSKeyValueObservingOptions::New,
                std::ptr::null_mut(),
            );
        }
        *observed = Some((scene, observer));
    });
}

/// [`look`] now, and whenever a window takes the keys: GPUI opens its window later.
pub fn follow() {
    let shown = RcBlock::new(|_: NonNull<NSNotification>| later(look));
    // SAFETY: UIKit supplies the notification. The center retains the block for the life of
    // the app and runs it on the main queue.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(UIWindowDidBecomeKeyNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &shown,
        );
    }
    later(look);
}
