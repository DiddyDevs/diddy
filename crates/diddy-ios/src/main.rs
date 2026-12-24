//! Diddy on iPhone and iPad. ios/build-ipa.sh puts it into an app.

#[cfg(target_os = "ios")]
mod app;
#[cfg(target_os = "ios")]
mod system;

fn main() {
    #[cfg(target_os = "ios")]
    app::run();
    #[cfg(not(target_os = "ios"))]
    eprintln!("diddy-ios is the app for iPhone and iPad; run diddy here.");
}
