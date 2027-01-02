//! Whether a compositor blurs what is behind a window: the rule that `vendor/gpui_platform_linux`
//! adds to GPUI. That crate is not part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

#[path = "../../../vendor/gpui_platform_linux/src/linux/wayland/blur_support.rs"]
mod rules;

use rules::BlurSupport;

fn blurs(effects: Option<bool>, kde: bool) -> bool {
    BlurSupport { effects, kde }.blurs()
}

#[test]
fn a_compositor_without_either_protocol_does_not_blur() {
    assert!(!BlurSupport::default().blurs());
    assert!(!blurs(None, false));
}

#[test]
fn the_kde_protocol_is_enough() {
    assert!(blurs(None, true));
}

#[test]
fn having_the_protocol_is_not_enough() {
    // The capability comes and goes, for one with the blur effect of the desktop.
    assert!(blurs(Some(true), false));
    assert!(!blurs(Some(false), false));
    // The window asks this protocol if it is there, so the other one does not count.
    assert!(!blurs(Some(false), true));
}

#[test]
fn what_else_the_compositor_can_do_does_not_matter() {
    for (capabilities, blurs) in [
        (0, false),
        (1, true),
        (2, false),
        (3, true),
        (0x8000_0001, true),
    ] {
        let support = BlurSupport::default().announced(capabilities);
        assert_eq!(support.blurs(), blurs, "{capabilities}");
    }
    // Announced again without it.
    let blurs = BlurSupport::default().announced(1);
    assert!(!blurs.announced(0).blurs());
}
