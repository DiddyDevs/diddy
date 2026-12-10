//! Build script: links GIO, GObject and GLib for libwebrtc on Linux.
//!
//! LiveKit's prebuilt libwebrtc reaches the screen-capture portal (xdg-desktop-portal,
//! PipeWire) over GDBus. `webrtc-sys` compiles its glue against the GLib headers but leaves
//! linking the libraries to the application, so every binary that can share the screen
//! failed to link with undefined `g_dbus_*`/`g_variant_*` symbols. Test binaries never reach
//! the capturer, which is why only `diddy` itself showed it.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let linux = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "linux");
    let livekit = std::env::var_os("CARGO_FEATURE_LIVEKIT").is_some();
    if !(linux && livekit) {
        return;
    }
    // gio-2.0's pkg-config entry brings gobject-2.0 and glib-2.0 along.
    if let Err(error) = pkg_config::Config::new().probe("gio-2.0") {
        panic!(
            "GIO not found ({error}); install the GLib development files \
             (libglib2.0-dev on Debian/Ubuntu, glib2-devel on Fedora)"
        );
    }
}
