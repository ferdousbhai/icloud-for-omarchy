//! The apps' command-line helpers, on top of `icloud_session::output`.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{self, CliError, Mode, SIGN_IN_HINT};
use serde_json::Value;

/// The window's binary of the app `name`, `<name>-app`. A package installs
/// it as `/usr/lib/<name>/<name>-app`, beside nothing else, so that `name`
/// is the one command on `PATH` (Omarchy's one name for the command, the
/// package, the desktop entry, the icon and the window). In order:
///
/// - `$ICLOUD_<APP>_APP` (`ICLOUD_PHOTOS_APP`), for tests and development;
/// - `../lib/<name>/<name>-app` from this executable's directory, which is
///   `/usr/lib/<name>/` for `/usr/bin/<name>`;
/// - `<name>-app` beside this executable (a cargo build, `target/debug/`);
/// - `<name>-app` from `PATH` (the package keeps that command for scripts
///   and key bindings written before the move).
pub fn app_binary(name: &str) -> PathBuf {
    let variable = format!("{}_APP", name.to_uppercase().replace('-', "_"));
    if let Some(path) = std::env::var_os(&variable).filter(|p| !p.is_empty()) {
        return path.into();
    }
    let exe = std::env::current_exe().ok();
    app_binary_from(name, exe.as_deref().and_then(Path::parent))
}

/// [`app_binary`] after the variable, for an executable in `dir`.
fn app_binary_from(name: &str, dir: Option<&Path>) -> PathBuf {
    let app_name = format!("{name}-app");
    let candidates = dir
        .into_iter()
        .flat_map(|dir| [dir.join("../lib").join(name).join(&app_name), dir.join(&app_name)]);
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(&app_name))
}

/// Opens the app `name`'s window by running its binary ([`app_binary`]) in
/// this process's place, with no arguments. Only returns when it could not,
/// with why, for the caller to report as it reports its other failures.
pub fn open_app(name: &str) -> CliError {
    become_app(name, None)
}

/// [`open_app`] at one of the app's items: the window's binary is given
/// `open` and `id`, as one argument, and shows that item, in the window
/// already open when there is one. It is what `<name> open ID` runs once the
/// command has found `id` to be one of the app's (Ghost runs that for a card
/// of the item, its CONTRACTS.md, "Sources"); the window checks what it is
/// handed again.
pub fn open_app_at(name: &str, id: &str) -> CliError {
    become_app(name, Some(id))
}

fn become_app(name: &str, id: Option<&str>) -> CliError {
    let app = app_binary(name);
    let mut command = Command::new(&app);
    command.arg0(format!("{name}-app"));
    if let Some(id) = id {
        command.args(["open", id]);
    }
    // On success the window replaces this process.
    let err = command.exec();
    other(format!("cannot open the app ({}: {err})", app.display()))
}

/// Whether the window's binary for `name` is installed (from env, package dir, beside this binary, or on `PATH`).
pub fn window_installed(name: &str) -> bool {
    let app = app_binary(name);
    app.is_file()
        || (app.components().count() == 1
            && std::env::var_os("PATH")
                .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(&app).is_file())))
}

/// Opens a URL or path with the desktop's `xdg-open`, keeping stdout clean for CLI output.
pub fn xdg_open(target: impl AsRef<std::ffi::OsStr>) -> Result<(), CliError> {
    let target = target.as_ref();
    let status = Command::new("xdg-open")
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| other(format!("could not run xdg-open: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(other(format!(
            "xdg-open {} failed ({status})",
            Path::new(target).display()
        )))
    }
}

pub fn usage(msg: impl Into<String>) -> CliError {
    CliError::new("usage", EXIT_ERROR, msg)
}

pub fn other(msg: impl Into<String>) -> CliError {
    CliError::new("error", EXIT_ERROR, msg)
}

/// No `--data-dir`, and no environment to find the default one from.
pub fn no_data_dir() -> CliError {
    other("no data directory (no $XDG_DATA_HOME or $HOME)").hint("pass --data-dir DIR")
}

/// The shared sign-in hint, plus the app's own button.
pub fn sign_in_hint() -> String {
    format!("{SIGN_IN_HINT}, or Sign In in the app")
}

/// `e` with `hint` in place of the shared sign-in hint, if it carries that.
pub fn with_sign_in_hint(e: CliError, hint: impl Into<String>) -> CliError {
    if e.hint.as_deref() == Some(SIGN_IN_HINT) {
        e.hint(hint)
    } else {
        e
    }
}

/// An icloud-session failure as every iCloud tool reports it
/// (`output::session_failure`), its sign-in hint naming the app's button too.
pub fn session_failure(e: &icloud_session::Error) -> CliError {
    with_sign_in_hint(output::session_failure(e), sign_in_hint())
}

/// Asks unless `yes`, and only when someone can answer
/// ([`output::interactive`]: text mode, stdin and stdout a terminal);
/// otherwise refuses (`usage`) without `--yes`.
pub fn confirm(mode: Mode, cmd: &str, yes: bool, question: &str) -> Result<(), CliError> {
    if yes {
        return Ok(());
    }
    if !output::interactive(mode) {
        return Err(usage(format!(
            "{cmd} asks before it acts, and nobody can be asked here; nothing was changed"
        ))
        .hint(format!(
            "Nothing was changed. Try: confirm with the user and pass --yes to {cmd}"
        )));
    }
    if icloud_session::cli::confirm(question) {
        Ok(())
    } else {
        Err(CliError::new("cancelled", EXIT_ERROR, "cancelled"))
    }
}

/// A problem that did not stop the command, on stderr.
pub fn warning(msg: &str) {
    eprintln!("{}", output::terminal_safe(&format!("warning: {msg}")));
}

/// A write or sync that happened but left a problem behind: on stderr, and
/// as `warning` in the JSON. The command still succeeds.
pub fn warn(out: &mut Value, w: Option<String>) {
    if let Some(w) = w {
        warning(&w);
        out["warning"] = Value::String(w);
    }
}

/// Lowercase, with typographic apostrophes as plain ones ("Dous’s" = "dous's").
pub fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let lower = s.to_lowercase();
    if lower.contains(['\u{2019}', '\u{2018}']) {
        lower.replace(['\u{2019}', '\u{2018}'], "'")
    } else {
        lower
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A package puts the window under /usr/lib/<name>/, a cargo build
    /// beside the command; with neither the command on PATH is run.
    #[test]
    fn the_app_binary_is_found_where_a_package_or_a_build_puts_it() {
        let root = icloud_session::temp::tempdir().unwrap();
        let bin = root.path().join("bin");
        let lib = root.path().join("lib/icloud-x");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        assert_eq!(app_binary_from("icloud-x", Some(&bin)), PathBuf::from("icloud-x-app"));
        assert_eq!(app_binary_from("icloud-x", None), PathBuf::from("icloud-x-app"));
        std::fs::write(bin.join("icloud-x-app"), "").unwrap();
        assert_eq!(app_binary_from("icloud-x", Some(&bin)), bin.join("icloud-x-app"));
        std::fs::write(lib.join("icloud-x-app"), "").unwrap();
        assert_eq!(
            app_binary_from("icloud-x", Some(&bin)),
            bin.join("../lib/icloud-x/icloud-x-app")
        );
    }

    #[test]
    fn only_the_sign_in_hint_is_swapped() {
        let http = |status| icloud_session::Error::Http {
            status,
            body: "x".into(),
        };
        let rejected = session_failure(&http(421));
        assert_eq!((rejected.code.as_str(), rejected.exit), ("session_rejected", 1));
        assert_eq!(rejected.hint, Some(sign_in_hint()));
        let offline = session_failure(&icloud_session::Error::Offline("x".into()));
        assert_eq!((offline.code.as_str(), offline.exit), ("offline", 1));
        assert_eq!(offline.hint.as_deref(), Some(output::NETWORK_HINT));
        assert_eq!(session_failure(&http(404)).hint, None);
    }

    #[test]
    fn confirm_refuses_where_nobody_can_answer() {
        assert!(confirm(Mode::Json, "delete", true, "Delete?").is_ok());
        let e = confirm(Mode::Json, "delete", false, "Delete?").unwrap_err();
        assert_eq!((e.code.as_str(), e.exit), ("usage", 1));
        assert!(e.message.contains("nothing was changed"), "{}", e.message);
        assert_eq!(
            e.hint.as_deref(),
            Some("Nothing was changed. Try: confirm with the user and pass --yes to delete")
        );
    }

    #[test]
    fn fold_ignores_case_and_apostrophe_style() {
        assert_eq!(fold("Dous\u{2019}s iPhone"), "dous's iphone");
        assert_eq!(fold("Plain ASCII 123"), "plain ascii 123");
        assert_eq!(fold("\u{2018}Quoted\u{2019}"), "'quoted'");
        // Unicode context-sensitive lowercasing (Greek final sigma) stays exact.
        assert_eq!(fold("ὈΔΥΣΣΕΎΣ"), "ὀδυσσεύς");
    }
}
