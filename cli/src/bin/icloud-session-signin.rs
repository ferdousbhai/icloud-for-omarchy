//! `icloud-session-signin`: Apple's own sign-in page in a Chromium-family browser's window
//! of its own (`icloud_sessiond::signin`). When the page has signed in,
//! prints one JSON object to stdout and exits 0; closing the window, or any
//! other failure, exits 1, and a failure prints nothing on stdout (Omarchy's
//! 0-or-1 convention, as the command lines keep it). icloud-sessiond runs it
//! for `SignIn()` (no flags), `AuthorizeFindMy()` (`--find`) and the stored
//! password's Find My sign-in (`--find --autofill`); run it by hand to try
//! a sign-in. It stores nothing: the browser's window is a private one,
//! whose session is in memory only, and its profile is removed.
//!
//! ```json
//! {"cookies":[{"name":"X-APPLE-WEBAUTH-TOKEN","value":"…","domain":".icloud.com","path":"/","expires":1790000000}],
//!  "trust":[{"name":"DES…","value":"…","domain":"idmsa.apple.com","path":"/","expires":1800000000}],
//!  "clientId":"…","clientBuildNumber":"…","clientMasteringNumber":"…","dsid":"…"}
//! ```
//!
//! `cookies` are the icloud.com ones; `trust` the device trust of any
//! Apple domain (`cookies::is_trust_cookie`), which the daemon keeps in the
//! keyring and hands the next window, so a browser trusted once skips 2FA.
//! How the window tells that the page has signed in is in
//! `icloud_sessiond::signin`.
//!
//! - `--find` opens `www.icloud.com/find`, validates once in-page, then
//!   asks Find My's `initClient` every 5 s; it is done once that answers
//!   2xx, and prints the dsid `/validate` named as `dsid` (only here).
//! - `--autofill` reads the Apple ID and the password, one per line, from
//!   stdin, fills them in on Apple's page in a browser that draws no window,
//!   and opens the window only if that has not finished within 40 s (a 2FA
//!   code, say): the window starts with the unseen browser's cookies and
//!   fills the form in again. Apple saying the password is wrong exits 1
//!   with the error object
//!   `{"ok":false,"error":{"code":"password_rejected",…}}` as the last line
//!   of stderr, which is how the daemon tells it from a window closed.
//! - `--cookies` reads a JSON list of cookies (as printed, of icloud.com
//!   and apple.com only) from the first line of stdin, before the Apple ID,
//!   and puts them in the jar before the page loads.
//!
//! Environment:
//! - `ICLOUD_SESSION_BROWSER`: the browser, a command or a path; unset, the
//!   first of `chromium`, `google-chrome-stable`, `brave`, `brave-origin`
//!   and `microsoft-edge-stable` on `$PATH`. Its launcher's flags file
//!   (`chromium-flags.conf`, `chrome-flags.conf`, ...) is not read.
//! - `ICLOUD_SESSION_SIGNIN_UA`: `safari` for a macOS Safari user agent,
//!   any other value is used verbatim; unset keeps the browser's own.
//! - `ICLOUD_SESSION_SIGNIN_TRACE`: set (not `0`) to log each frame's form
//!   fields (never values) and the page's requests to stderr, with the
//!   browser's own messages.

use std::process::ExitCode;

use icloud_sessiond::daemon::PASSWORD_REJECTED;
use icloud_sessiond::signin::{Options, Outcome, Site, read_input, run};

fn main() -> ExitCode {
    let (mut find, mut autofill, mut with_cookies) = (false, false, false);
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--find" => find = true,
            "--autofill" => autofill = true,
            "--cookies" => with_cookies = true,
            "-V" | "--version" => {
                println!("icloud-session-signin {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!(
                    "usage: icloud-session-signin [--find] [--autofill] [--cookies]   (prints the captured session as JSON)\n\
                     --cookies reads a JSON list of cookies for the jar from the first line of stdin\n\
                     --autofill then reads the Apple ID and the password, one per line"
                );
                return ExitCode::FAILURE;
            }
        }
    }
    let site = Site::apple();
    // Read before any window opens; the credentials are kept only in the
    // page script, the cookies only in the browser's jar: neither is an
    // argument, a file or a line of the log.
    let input = match read_input(&site, std::io::stdin().lines(), with_cookies, autofill) {
        Ok(input) => input,
        Err(e) => {
            eprintln!("icloud-session-signin: {e}");
            return ExitCode::FAILURE;
        }
    };
    match run(&site, &Options::from_env(find, input)) {
        Outcome::SignedIn(capture) => {
            println!("{capture}");
            ExitCode::SUCCESS
        }
        Outcome::Rejected => {
            eprintln!("{}", password_rejected());
            ExitCode::FAILURE
        }
        Outcome::Failed(e) => {
            eprintln!("icloud-session-signin: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The error the daemon looks for on the last line of stderr (`autofill_find_my`): Apple refused the password.
fn password_rejected() -> String {
    icloud_session::output::CliError::new(
        PASSWORD_REJECTED,
        icloud_session::cli::EXIT_ERROR,
        "Apple said the Apple ID password is wrong",
    )
    .render(icloud_session::output::Mode::Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The desktop entry is named by the class the window asks the browser for.
    #[test]
    fn the_desktop_entry_is_the_window_s_name() {
        let entry = include_str!("../../../sessiond/data/icloud-session.desktop");
        for line in [
            "Exec=icloud auth sign-in",
            "StartupWMClass=icloud-session",
            "NoDisplay=true",
        ] {
            assert!(entry.lines().any(|l| l == line), "{line} is missing");
        }
        assert_eq!(icloud_sessiond::signin::NAME, "icloud-session");
    }

    #[test]
    fn a_rejected_password_is_the_error_the_daemon_looks_for() {
        let line = password_rejected();
        let error = icloud_session::output::error_line(format!("trace\n{line}\n").as_bytes()).unwrap();
        assert_eq!(error["error"]["code"], PASSWORD_REJECTED);
    }
}
