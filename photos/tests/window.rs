//! What the window's binary links.

use std::process::Command;

/// The window is omui's, and libadwaita in its process, even through a
/// library it loads, would style it over.
#[test]
fn the_window_never_links_libadwaita() {
    let Ok(out) = Command::new("ldd")
        .arg(env!("CARGO_BIN_EXE_icloud-photos-app"))
        .output()
    else {
        return; // no ldd here
    };
    let libs = String::from_utf8_lossy(&out.stdout);
    assert!(libs.contains("libgtk-4"), "{libs}");
    assert!(!libs.contains("libadwaita"), "{libs}");
}
