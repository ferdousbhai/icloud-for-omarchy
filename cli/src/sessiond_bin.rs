//! `icloud-sessiond` multicall entry point (dispatched via `argv[0]` symlink to `icloud`):
//! the D-Bus user service that owns the iCloud session. Started by D-Bus activation;
//! exits when idle. Its commands are `icloud auth` (`sessiond/src/cli.rs`).

use icloud_session::cli::{EXIT_ERROR, EXIT_OK};
use icloud_sessiond::daemon;

pub fn main() -> u8 {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match args.first().map(String::as_str) {
        None => {}
        Some("-V" | "--version") => {
            println!("icloud-sessiond {}", env!("CARGO_PKG_VERSION"));
            return EXIT_OK;
        }
        Some(_) => {
            eprintln!("usage: icloud-sessiond   (normally started by D-Bus activation)");
            return EXIT_ERROR;
        }
    }
    let daemon = daemon::Daemon::new(daemon::Config::from_env());
    match daemon.run() {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("icloud-sessiond: {e}");
            EXIT_ERROR
        }
    }
}
