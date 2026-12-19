//! `icloud-session-signin` multicall entry point (dispatched via `argv[0]` symlink to `icloud`):
//! Apple's own sign-in page in a Chromium-family browser's window of its own (`icloud_sessiond::signin`).
//! When the page has signed in, prints one JSON object to stdout and exits 0; closing the window,
//! or any other failure, exits 1, and a failure prints nothing on stdout.

use icloud_session::cli::{EXIT_ERROR, EXIT_OK};
use icloud_sessiond::daemon::PASSWORD_REJECTED;
use icloud_sessiond::signin::{Options, Outcome, Site, read_input, run};

pub fn main() -> u8 {
    let (mut find, mut autofill, mut with_cookies) = (false, false, false);
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--find" => find = true,
            "--autofill" => autofill = true,
            "--cookies" => with_cookies = true,
            "-V" | "--version" => {
                println!("icloud-session-signin {}", env!("CARGO_PKG_VERSION"));
                return EXIT_OK;
            }
            _ => {
                eprintln!(
                    "usage: icloud-session-signin [--find] [--autofill] [--cookies]   (prints the captured session as JSON)\n\
                     --cookies reads a JSON list of cookies for the jar from the first line of stdin\n\
                     --autofill then reads the Apple ID and the password, one per line"
                );
                return EXIT_ERROR;
            }
        }
    }
    let site = Site::configured();
    // Read before any window opens; the credentials are kept only in the
    // page script, the cookies only in the browser's jar: neither is an
    // argument, a file or a line of the log.
    let input = match read_input(&site, std::io::stdin().lines(), with_cookies, autofill) {
        Ok(input) => input,
        Err(e) => {
            eprintln!("icloud-session-signin: {e}");
            return EXIT_ERROR;
        }
    };
    match run(&site, &Options::from_env(find, input)) {
        Outcome::SignedIn(capture) => {
            println!("{capture}");
            EXIT_OK
        }
        Outcome::Rejected => {
            eprintln!("{}", password_rejected());
            EXIT_ERROR
        }
        Outcome::Failed(e) => {
            eprintln!("icloud-session-signin: {e}");
            EXIT_ERROR
        }
    }
}

/// The error the daemon looks for on the last line of stderr (`autofill_find_my`): Apple refused the password.
fn password_rejected() -> String {
    icloud_session::output::CliError::new(
        PASSWORD_REJECTED,
        EXIT_ERROR,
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
        let entry = include_str!("../../sessiond/data/icloud-session.desktop");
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
