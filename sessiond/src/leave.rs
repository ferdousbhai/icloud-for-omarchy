//! `icloud leave [notes|reminders|drive|photos ...] [--yes]`: every app's
//! `leave` at once (see `icloud_app::leave`). Optional, like each app's:
//! nothing offers it, a person types `leave` once for all of them, and
//! `--yes` is for when they asked.
//!
//! Omacloud is checked for every folder before anything changes; then each
//! app's own `leave --yes` runs in turn (its last sync, its checks), and the
//! first that fails stops the rest. What left stays left.

use std::path::PathBuf;
use std::process::Command;

use icloud_app::leave;
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{self, CliError, Mode, Response};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, clap::ValueEnum, Debug)]
pub enum App {
    Notes,
    Reminders,
    Drive,
    Photos,
}

impl App {
    const ALL: [App; 4] = [App::Notes, App::Reminders, App::Drive, App::Photos];

    fn name(self) -> &'static str {
        match self {
            App::Notes => "Notes",
            App::Reminders => "Reminders",
            App::Drive => "iCloud Drive",
            App::Photos => "Photos",
        }
    }

    fn word(self) -> &'static str {
        match self {
            App::Notes => "notes",
            App::Reminders => "reminders",
            App::Drive => "drive",
            App::Photos => "photos",
        }
    }

    /// The app's package name, and the data directory its left record is in.
    fn bin(self) -> &'static str {
        match self {
            App::Notes => "icloud-notes",
            App::Reminders => "icloud-reminders",
            App::Drive => "icloud-drive",
            App::Photos => "icloud-photos",
        }
    }

    fn folder(self, home: &std::path::Path) -> PathBuf {
        match self {
            App::Notes => home.join("Documents/Notes"),
            App::Reminders => home.join("Documents/Reminders"),
            App::Drive => home.join("iCloud Drive"),
            // the library folder Photos' preferences name, else ~/Pictures
            App::Photos => photos_library(home),
        }
    }

    /// Why it has nothing to leave here, if it hasn't.
    fn not_in_use(self, home: &std::path::Path) -> Option<&'static str> {
        if !self.installed() {
            return Some("not installed");
        }
        let used = match self {
            // a vault the engine cloned
            App::Notes => self.folder(home).join(".icloud-notes").is_dir(),
            App::Reminders => icloud_app::store::data_dir(self.bin()).is_some_and(|d| d.is_dir()),
            App::Drive => self.folder(home).is_dir(),
            App::Photos => icloud_app::store::data_dir(self.bin()).is_some_and(|d| d.join("catalog.db").is_file()),
        };
        (!used).then_some("not used on this computer")
    }
}

impl App {
    /// Whether the app's package is here: its window (Notes, Reminders, Photos), found where `icloud <app> open`
    /// finds it. iCloud Drive has none: its commands, `leave` among them, are all in `icloud`.
    fn installed(self) -> bool {
        self == App::Drive || icloud_app::cli::app_binary(self.bin()).is_file()
    }
}

/// `icloud`, to run an app's own `leave` and `status`.
fn icloud() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("icloud"))
}

/// Photos' library folder, as `icloud photos status` gives it (its
/// preferences, else the XDG Pictures folder); ~/Pictures if it can't say.
fn photos_library(home: &std::path::Path) -> PathBuf {
    Command::new(icloud())
        .args(["--quiet", "photos", "status"])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
        .and_then(|v| v["library_dir"].as_str().map(PathBuf::from))
        .unwrap_or_else(|| home.join("Pictures"))
}

#[derive(Serialize)]
struct Skipped {
    app: &'static str,
    why: String,
}

#[derive(Serialize)]
struct Failed {
    app: &'static str,
    code: String,
    message: String,
}

/// `--dry-run`: each app's state, changing nothing (what the Omacloud app
/// shows before anyone chooses): `ready`, `left`, `not_used`,
/// `not_installed`, or `omacloud` with the readiness error's code and hint.
pub fn check(apps: Vec<App>) -> Result<Response, CliError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| CliError::new("error", EXIT_ERROR, "no home directory ($HOME)"))?;
    let mut apps = if apps.is_empty() { App::ALL.to_vec() } else { apps };
    apps.sort();
    apps.dedup();
    let mut out = Vec::new();
    let mut ready = 0;
    for app in apps {
        let folder = app.folder(&home);
        let mut v = json!({ "app": app.word(), "name": app.name(), "folder": folder });
        let state = match leave::left(app.bin()) {
            Ok(Some(_)) => "left",
            Err(e) => {
                return Err(CliError::new(
                    "io",
                    EXIT_ERROR,
                    format!("{}: cannot read left-icloud record: {e}", app.name()),
                ));
            }
            Ok(None) => match app.not_in_use(&home) {
                Some("not installed") => "not_installed",
                Some(_) => "not_used",
                None => match leave::omacloud_ready(&folder) {
                    Ok(()) => "ready",
                    Err(e) => {
                        v["code"] = json!(e.code);
                        v["message"] = json!(e.message);
                        v["hint"] = json!(e.hint);
                        "omacloud"
                    }
                },
            },
        };
        ready += usize::from(state == "ready");
        v["state"] = json!(state);
        out.push(v);
    }
    let summary = format!("{ready} of {} ready to leave iCloud; nothing changed", out.len());
    Ok(Response::new(json!({ "apps": out }), summary))
}

pub fn run(mode: Mode, apps: Vec<App>, yes: bool) -> Result<Response, CliError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| CliError::new("error", EXIT_ERROR, "no home directory ($HOME)"))?;
    let named = !apps.is_empty();
    let mut apps = if named { apps } else { App::ALL.to_vec() };
    apps.sort();
    apps.dedup();

    let mut skipped = Vec::new();
    let mut todo = Vec::new();
    for app in apps {
        let why = match leave::left(app.bin()) {
            Ok(Some(_)) => Some("left iCloud already"),
            Err(e) => {
                return Err(CliError::new(
                    "io",
                    EXIT_ERROR,
                    format!("{}: cannot read left-icloud record: {e}", app.name()),
                ));
            }
            Ok(None) => app.not_in_use(&home),
        };
        match why {
            Some(why) => skipped.push(Skipped {
                app: app.word(),
                why: why.into(),
            }),
            None => todo.push(app),
        }
    }
    if todo.is_empty() {
        if named && skipped.iter().any(|s| s.why != "left iCloud already") {
            let list: Vec<String> = skipped.iter().map(|s| format!("{}: {}", s.app, s.why)).collect();
            return Err(CliError::new(
                "not_found",
                EXIT_ERROR,
                format!("nothing to leave ({})", list.join("; ")),
            ));
        }
        let summary = "Nothing left iCloud: every app had left already or isn't used here".to_string();
        return Ok(Response::new(
            json!({ "left": [], "skipped": skipped, "failed": null }),
            summary,
        ));
    }

    // Omacloud first, for every folder: nothing changes until all are ready
    let folders_by_app: Vec<(App, PathBuf)> = todo.iter().map(|&app| (app, app.folder(&home))).collect();
    let mut problems: Vec<(App, CliError)> = Vec::new();
    for (app, folder) in &folders_by_app {
        if let Err(e) = leave::omacloud_ready(folder) {
            problems.push((*app, e));
        }
    }
    if let Some((_, first)) = problems.first() {
        let mut e = CliError::new(
            &first.code,
            first.exit,
            problems
                .iter()
                .map(|(a, e)| format!("{}: {}", a.name(), e.message))
                .collect::<Vec<_>>()
                .join("; "),
        );
        let mut hints: Vec<String> = problems.iter().filter_map(|(_, e)| e.hint.clone()).collect();
        hints.sort();
        hints.dedup();
        if !hints.is_empty() {
            e = e.hint(format!("{}; nothing left iCloud", hints.join("; ")));
        }
        return Err(e);
    }

    let names: Vec<&str> = todo.iter().map(|a| a.name()).collect();
    let list = names.join(", ");
    let folders: Vec<String> = folders_by_app.iter().map(|(_, f)| f.display().to_string()).collect();
    leave::confirm(
        mode,
        yes,
        &list,
        &format!(
            "Leave iCloud for {list} on this computer? Each syncs with iCloud a last time, then Omacloud syncs {} and nothing of {list} talks to iCloud here again. iCloud keeps its copy as it is; nothing there is deleted.",
            folders.join(", ")
        ),
    )?;

    let mut left: Vec<Value> = Vec::new();
    let mut failed = None;
    let mut exit = 0;
    for &app in &todo {
        if mode == Mode::Human {
            eprintln!("Leaving iCloud for {}...", app.name());
        }
        match run_one(app) {
            Ok(data) => left.push(json!({ "app": app.word(), "result": data })),
            Err(e) => {
                exit = e.exit;
                failed = Some(Failed {
                    app: app.word(),
                    code: e.code,
                    message: e.message,
                });
                break;
            }
        }
    }
    let done: Vec<&str> = left.iter().filter_map(|l| l["app"].as_str()).collect();
    let mut summary = if done.is_empty() {
        "Nothing left iCloud".to_string()
    } else {
        format!("Left iCloud for {}; Omacloud syncs them now", done.join(", "))
    };
    if let Some(f) = &failed {
        summary.push_str(&format!(". {} did not: {} ({})", f.app, f.message, f.code));
        let rest: Vec<&str> = todo.iter().skip(done.len() + 1).map(|a| a.word()).collect();
        if !rest.is_empty() {
            summary.push_str(&format!("; not tried: {}", rest.join(", ")));
        }
    }
    Ok(Response::new(json!({ "left": left, "skipped": skipped, "failed": failed }), summary).exit(exit))
}

/// `icloud <app> leave --yes --json`, its envelope's data or error. The
/// envelope is on stdout when it succeeded; a failure leaves stdout empty and
/// puts its error object on the last line of stderr, whose `code` is kept.
fn run_one(app: App) -> Result<Value, CliError> {
    let out = Command::new(icloud())
        .args(["--json", app.word(), "leave", "--yes"])
        .output()
        .map_err(|e| {
            CliError::new(
                "error",
                EXIT_ERROR,
                format!("icloud {} leave did not run: {e}", app.word()),
            )
        })?;
    let answer = match output::error_line(&out.stderr) {
        Some(error) if !out.status.success() => Ok(error),
        _ => serde_json::from_slice::<Value>(&out.stdout),
    };
    let v: Value = answer.map_err(|_| {
        CliError::new(
            "error",
            EXIT_ERROR,
            format!(
                "icloud {} leave gave no answer: {}",
                app.word(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        )
    })?;
    if v["ok"].as_bool() == Some(true) {
        return Ok(v["data"].clone());
    }
    Err(CliError::new(
        v["error"]["code"].as_str().unwrap_or("error"),
        EXIT_ERROR,
        v["error"]["message"].as_str().unwrap_or("failed").to_string(),
    ))
}
