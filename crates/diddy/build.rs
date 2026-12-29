//! Build script: gives `diddy.exe` its icon and version resource on Windows.
//!
//! The icon is generated from `assets/icons/diddy-pink-rounded.svg` by
//! `packaging/windows/make-icon.sh` (CI does this before the build). Without it
//! the executable is built without an icon, so local builds keep working.

#[cfg(windows)]
fn main() {
    use std::path::Path;

    let packaging = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/windows");
    let icon = packaging.join("diddy.ico");
    // Not the icon itself while it is missing: Cargo takes a missing file for a changed one, and
    // built and linked diddy.exe again on every `cargo build`, `run` and `test`.
    let watched = if icon.exists() { &icon } else { &packaging };
    println!("cargo:rerun-if-changed={}", watched.display());
    println!("cargo:rerun-if-changed=build.rs");

    let mut resource = winresource::WindowsResource::new();
    if icon.exists() {
        if let Some(icon) = icon.to_str() {
            resource.set_icon(icon);
        }
    } else {
        println!(
            "cargo:warning=packaging/windows/diddy.ico missing, building diddy.exe without an icon"
        );
    }
    resource.set("ProductName", "Diddy");
    resource.set("FileDescription", "Diddy — Matrix chat and calls");
    resource.set("OriginalFilename", "diddy.exe");
    resource.set("InternalName", "diddy");
    if let Err(error) = resource.compile() {
        panic!("embedding the Windows resources into diddy.exe failed: {error}");
    }
}

#[cfg(not(windows))]
fn main() {}
