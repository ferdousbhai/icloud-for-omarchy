//! What the two binaries link: no toolkit. The daemon, which is also the
//! `icloud-session` command line, is started for every call an app makes;
//! the sign-in window is Chromium, a program of its own, so its command
//! links no GTK and no web engine either.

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
