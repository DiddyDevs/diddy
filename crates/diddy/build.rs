//! Build script: gives `diddy.exe` its icon and version resource on Windows.
//!
//! The icon is generated from `assets/icons/diddy-pink-rounded.svg` by
//! `packaging/windows/make-icon.sh` (CI does this before the build). Without it
//! the executable is built without an icon, so local builds keep working.

#[cfg(windows)]
fn main() {
    use std::path::Path;

    let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/windows/diddy.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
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
    resource.set("FileDescription", "Diddy, a Matrix client");
    resource.set("OriginalFilename", "diddy.exe");
    resource.set("InternalName", "diddy");
    if let Err(error) = resource.compile() {
        panic!("embedding the Windows resources into diddy.exe failed: {error}");
    }
}

#[cfg(not(windows))]
fn main() {}
