//! `icloud-sessiond`: the D-Bus user service that owns the iCloud session.
//! Started by D-Bus activation; exits when idle. Its commands are `icloud auth`
//! (src/cli.rs, mounted by the `icloud` binary).

use std::process::ExitCode;

use icloud_sessiond::daemon;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match args.first().map(String::as_str) {
        None => {}
        Some("-V" | "--version") => {
            println!("icloud-sessiond {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some(_) => {
            eprintln!("usage: icloud-sessiond   (normally started by D-Bus activation)");
            return ExitCode::FAILURE;
        }
    }
    let daemon = daemon::Daemon::new(daemon::Config::from_env());
    match daemon.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("icloud-sessiond: {e}");
            ExitCode::FAILURE
        }
    }
}
