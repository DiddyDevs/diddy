//! Diddy on iPhone and iPad. packaging/ios/build-ipa.sh puts it into an app.

#[cfg(target_os = "ios")]
mod app;
#[cfg(target_os = "ios")]
mod audio;
#[cfg(target_os = "ios")]
mod background;
#[cfg(any(target_os = "ios", test))]
mod form;
#[cfg(target_os = "ios")]
mod form_fields;
#[cfg(target_os = "ios")]
mod glass;
#[cfg(any(target_os = "ios", test))]
mod keep_alive;
#[cfg(target_os = "ios")]
mod orientation;
#[cfg(any(target_os = "ios", test))]
mod routing;
#[cfg(target_os = "ios")]
mod share;
#[cfg(any(target_os = "ios", test))]
mod sound;
#[cfg(target_os = "ios")]
mod system;
#[cfg(target_os = "ios")]
mod tab_bar;

fn main() {
    #[cfg(target_os = "ios")]
    app::run();
    #[cfg(not(target_os = "ios"))]
    eprintln!("diddy-ios is the app for iPhone and iPad; run diddy here.");
}

/// The rules of the patches to GPUI's platform, whose crate is not tested with this workspace.
#[cfg(test)]
#[path = "../../../vendor/gpui_platform_ios/src/ios/rules.rs"]
mod platform_rules;
