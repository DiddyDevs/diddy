//! Diddy patch: the short taps one feels.

use gpui_platform_apple::main_thread_marker;
use objc2::MainThreadOnly;
use objc2_ui_kit::{
    UIImpactFeedbackGenerator, UIImpactFeedbackStyle, UINotificationFeedbackGenerator,
    UINotificationFeedbackType, UISelectionFeedbackGenerator,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Haptic {
    /// Another value was chosen.
    Selection,
    /// Something was taken hold of.
    Lift,
    Success,
    Failure,
}

/// Does nothing where the device cannot, or the user switched it off.
pub fn haptic(kind: Haptic) {
    let Some(main_thread) = main_thread_marker() else {
        return;
    };
    match kind {
        Haptic::Selection => UISelectionFeedbackGenerator::new(main_thread).selectionChanged(),
        Haptic::Lift => {
            #[allow(deprecated)] // Its successor needs iOS 17.5.
            let generator = UIImpactFeedbackGenerator::initWithStyle(
                UIImpactFeedbackGenerator::alloc(main_thread),
                UIImpactFeedbackStyle::Medium,
            );
            generator.impactOccurred();
        }
        Haptic::Success | Haptic::Failure => {
            let outcome = if kind == Haptic::Success {
                UINotificationFeedbackType::Success
            } else {
                UINotificationFeedbackType::Error
            };
            UINotificationFeedbackGenerator::new(main_thread).notificationOccurred(outcome);
        }
    }
}
