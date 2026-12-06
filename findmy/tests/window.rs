//! What the window's binary links: GTK and libshumate, and never libadwaita (the window is omui's).

use std::process::Command;

#[test]
fn the_window_links_gtk_and_never_libadwaita() {
    // Built only with the `ui` feature.
    let Some(app) = option_env!("CARGO_BIN_EXE_icloud-findmy-app") else {
        return;
    };
    let Ok(out) = Command::new("ldd").arg(app).output() else {
        return; // no ldd here
    };
    let libs = String::from_utf8_lossy(&out.stdout);
    assert!(libs.contains("libgtk-4.") && libs.contains("libshumate-1.0."), "{libs}");
    assert!(!libs.contains("libadwaita-1."), "{libs}");
}
