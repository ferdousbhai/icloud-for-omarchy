//! What the sign-in's two binaries link: no toolkit. The daemon is started for every call an app makes; the
//! sign-in window is Chromium, a program of its own, so its command links no GTK and no web engine either.

use icloud_app::testing::assert_cli_links_no_gtk;

#[test]
fn neither_the_daemon_nor_the_sign_in_window_links_a_toolkit() {
    let toolkits = [
        "libgtk-4.",
        "libwebkitgtk-6.0.",
        "libjavascriptcoregtk-6.0.",
        "libsoup-3.0.",
        "libadwaita-1.",
    ];
    for binary in [
        env!("CARGO_BIN_EXE_icloud-sessiond"),
        env!("CARGO_BIN_EXE_icloud-session-signin"),
    ] {
        assert_cli_links_no_gtk(binary, None, &toolkits, &[]);
    }
}

/// What the loader lists for `icloud` (`LD_TRACE_LOADED_OBJECTS`, which runs nothing of it): the C library and what
/// comes with it, and SQLite (the daemon's old cookies, Photos' catalog, Find My's history): no OpenSSL, no toolkit.
#[test]
fn icloud_links_nothing_beyond_the_c_library_and_sqlite() {
    let out = std::process::Command::new("/usr/bin/env")
        .args(["LD_TRACE_LOADED_OBJECTS=1", env!("CARGO_BIN_EXE_icloud")])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("libc.so"), "{text}");
    for line in text.lines() {
        let name = line.split_whitespace().next().unwrap_or_default();
        let known = [
            "linux-vdso",
            "libc.so",
            "libgcc_s.so",
            "libm.so",
            "ld-linux",
            "/lib",
            "libsqlite3.so",
        ];
        assert!(known.iter().any(|k| name.contains(k)), "{name} is linked: {text}");
    }
}
