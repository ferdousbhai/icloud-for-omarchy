//! What the multicall `icloud` binary (`icloud`, `icloud-sessiond`, `icloud-session-signin`) links: no toolkit and
//! no direct OpenSSL link. The daemon is started for every call an app makes; the sign-in window is Chromium, a
//! program of its own, so nothing in the `icloud` binary links GTK or a web engine either. HTTPS delegates to the
//! system's `libcurl.so.4`, keeping the binary ring-portable across OpenSSL major upgrades.

use icloud_app::testing::{assert_cli_links_no_gtk, needed_libs};

#[test]
fn neither_the_daemon_nor_the_sign_in_window_links_a_toolkit() {
    let toolkits = [
        "libgtk-4.",
        "libwebkitgtk-6.0.",
        "libjavascriptcoregtk-6.0.",
        "libsoup-3.0.",
        "libadwaita-1.",
    ];
    let never = ["libssl.", "libcrypto."];
    assert_cli_links_no_gtk(env!("CARGO_BIN_EXE_icloud"), None, &toolkits, &never);
}

/// Direct `DT_NEEDED` entries of `icloud`: only the C library (and what comes with it), SQLite (the daemon's old
/// cookies, Photos' catalog, Find My's history), and `libcurl.so.4` (TLS/HTTPS without directly linking OpenSSL).
#[test]
fn icloud_links_nothing_beyond_the_c_library_sqlite_and_curl() {
    let libs = needed_libs(env!("CARGO_BIN_EXE_icloud"));
    assert!(libs.iter().any(|l| l.starts_with("libc.so")), "{libs:?}");
    for name in &libs {
        let allowed = matches!(
            name.as_str(),
            "libc.so.6" | "libgcc_s.so.1" | "libm.so.6" | "libsqlite3.so.0" | "libcurl.so.4"
        ) || name.starts_with("ld-linux-");
        assert!(allowed, "{name} is directly linked (DT_NEEDED): {libs:?}");
    }
}
