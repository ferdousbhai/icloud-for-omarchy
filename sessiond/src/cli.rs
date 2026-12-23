//! `icloud auth status | sign-in [--find-my] | sign-out | validate | password add | password delete`, and
//! `icloud skill` and `icloud leave`: the sign-in's commands of the `icloud` binary (`cli/`), which mounts
//! [`Cli`] as `auth` and runs it with [`run`].
//!
//! Talks to icloud-sessiond over D-Bus. Output follows the shared product contract
//! ([`icloud_session::output`]); `icloud` handles the flags, `--dry-run` and `--yes` as docs/CLI.md's grammar has
//! them. Every failure exits 1; the `code` says which failure it was:
//!
//! - not signed in or credentials rejected: `sign_in_required`, `sign_in_not_completed`, `find_my_auth_required`,
//!   `find_my_auth_not_completed`, `password_rejected` (Apple refused the password given to `password add`),
//!   `session_rejected` (Apple keeps answering 401/421 although the daemon still holds the sign-in);
//! - a service unavailable: `session_service` (the daemon or the session bus unreachable), `keyring_unavailable`,
//!   `network`, `offline`, `bad_response`, `http` 5xx;
//! - anything else: a failure the daemon reported (`error`), `io`, another `http`, `skill_unmanaged`.
//!
//! `status` while signed out prints its result and exits 1 too. Progress ("finish in the window", "checking the
//! password") goes to stderr.

use std::io::{BufRead, IsTerminal, Read, Write};

use clap::Subcommand;
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{self, CliError, FIND_MY_AUTH_HINT, Mode, Response, SIGN_IN_HINT};
use icloud_session::{BUS_NAME, ERROR_PASSWORD_REJECTED, Error, INTERFACE, OBJECT_PATH, Session, Status};
use serde::Serialize;
use zeroize::Zeroizing;

/// The one Apple sign-in every iCloud app here uses, held by icloud-sessiond
#[derive(clap::Args, Debug)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// The sign-in: signed_in, apple_id, full_name, dsid, expires_at, signing_in, find_my_authorized,
    /// find_my_password_stored, sign_out_reason
    ///
    /// expires_at is Unix seconds (null for a sign-in without "Keep me signed in"); sign_out_reason says why the
    /// account was last signed out (null while signed in or never signed in). Signed out, the status is still
    /// printed and the exit code is 1.
    Status,
    /// Open the sign-in window (Apple's page: password and 2FA, typed by a person) and wait for it
    ///
    /// Waits until the window closes, then prints the status. Fails with sign_in_not_completed (no status printed)
    /// when it closed without a sign-in. With --find-my, opens it on Find My, where Apple asks for the password
    /// again: fails with find_my_auth_not_completed when Find My is still not authorized, and at once, with no
    /// window (sign_in_required), when signed out.
    SignIn {
        /// Authorize Find My (Apple asks for the password again) instead of signing in
        #[arg(long)]
        find_my: bool,
        /// Print the status at once instead of waiting; poll `icloud auth status` until signing_in is false
        #[arg(long)]
        no_wait: bool,
        /// Say that the window would open, and open nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Forget the account and the sign-in window's profile: every iCloud app is signed out
    ///
    /// Prints the status after. A stored password stays until `icloud auth password delete`.
    SignOut {
        /// Say what would be forgotten, and forget nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Whether Apple accepts the sign-in: {dsid, apple_id, webservices}
    ///
    /// The daemon validates first when older than 6 hours, and in the background when older than 10 minutes.
    /// Fails with sign_in_required when Apple no longer accepts the sign-in.
    Validate,
    /// The Apple ID password kept in the keyring, for automatic session renewal and Find My
    #[command(subcommand)]
    Password(PasswordCommand),
}

#[derive(Subcommand, Debug)]
enum PasswordCommand {
    /// Store the Apple ID password in the keyring for automatic session renewal and Find My
    ///
    /// The password is checked with a Find My sign-in first and not stored when Apple refuses it
    /// (password_rejected). When the check fails for another reason (Apple unreachable, say) it is stored anyway
    /// and the failure reported. Once stored, icloud-sessiond silently renews the main session before its 30-day
    /// expiry (using the trusted browser) and re-authorizes Find My on 450. It is read from the terminal without
    /// echo, or from stdin when that is not a terminal, e.g. from a password manager:
    ///
    ///     bw get password "Apple ID" | icloud auth password add
    ///     op read "op://Private/Apple ID/password" | icloud auth password add
    #[command(verbatim_doc_comment)]
    Add {
        /// Check that a password could be stored (signed in), read none and store nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove the stored password from the keyring, then print the status
    Delete {
        /// Remove it without asking: only when the person asked
        #[arg(long)]
        yes: bool,
        /// Say what would be removed, and remove nothing
        #[arg(long)]
        dry_run: bool,
    },
}

/// `icloud skill`: the agent skill for the `icloud` command.
#[derive(Subcommand, Debug)]
pub enum SkillCommand {
    /// Print the skill (SKILL.md, Markdown) as it is, in every output mode
    Show,
    /// Copy the skill to ~/.agents/skills/icloud/ and link it into ~/.claude/skills/ when Claude Code is here
    ///
    /// Only a copy `icloud` wrote (marked .managed-by-icloud) is ever changed; explicit installs refresh on upgrade.
    /// Prints {paths, notices}.
    Install {
        /// Say where it would go, and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove what `icloud skill install` made, then print {paths, notices}
    Remove {
        /// Say what would be removed, and remove nothing
        #[arg(long)]
        dry_run: bool,
    },
}

/// `icloud leave`'s arguments: every app's `leave` at once.
#[derive(clap::Args, Debug)]
pub struct LeaveArgs {
    /// The apps to leave iCloud for [default: every one used here]
    #[arg(value_enum)]
    apps: Vec<crate::leave::App>,
    /// Leave without asking: only when the person asked to leave iCloud for these
    #[arg(long)]
    yes: bool,
    /// Say what each app's state is (ready, left, not_used, not_installed, or omacloud with its code and hint) and
    /// change nothing: {apps: [{app, name, folder, state, code?, message?, hint?}]}
    #[arg(long, conflicts_with = "yes")]
    dry_run: bool,
}

const SKILL: crate::agent_skill::Skill = crate::agent_skill::Skill {
    name: "icloud",
    body: include_str!("../../docs/skills/icloud/SKILL.md"),
    references: &[
        (
            "notes-reminders.md",
            include_str!("../../docs/skills/icloud/references/notes-reminders.md"),
        ),
        (
            "mail-calendar-contacts.md",
            include_str!("../../docs/skills/icloud/references/mail-calendar-contacts.md"),
        ),
        (
            "photos-drive-findmy.md",
            include_str!("../../docs/skills/icloud/references/photos-drive-findmy.md"),
        ),
    ],
    cli: "icloud",
    version: env!("CARGO_PKG_VERSION"),
    adopts_legacy: false,
};

/// The skill as Markdown.
pub const SKILL_BODY: &str = SKILL.body;

/// What the releases before `icloud` marked their copy of the skill with: a copy so marked is this command's.
const OLD_MARKER: &str = ".managed-by-icloud-session";

/// Distinct from `agent_skill`'s `.managed-by-icloud` marker, which pre-0.21.2
/// releases installed automatically in `install.sh`. Automatic upgrade refreshes
/// require this explicit opt-in marker so copies whose original consent cannot be
/// established are never silently rewritten.
const SKILL_OPT_IN_MARKER: &str = ".opted-in-by-icloud";

type Outcome = Result<Response, CliError>;

fn skill_dir(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".agents/skills").join(SKILL.name)
}

fn skill_opted_in(home: &std::path::Path) -> bool {
    let dir = skill_dir(home);
    std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
        && std::fs::symlink_metadata(dir.join(SKILL_OPT_IN_MARKER)).is_ok_and(|m| m.is_file())
}

fn record_skill_opt_in(home: &std::path::Path) -> std::io::Result<()> {
    let marker = skill_dir(home).join(SKILL_OPT_IN_MARKER);
    if let Ok(m) = std::fs::symlink_metadata(&marker)
        && !m.is_file()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} exists and is not a regular file", marker.display()),
        ));
    }
    std::fs::write(
        &marker,
        "Explicit opt-in recorded by `icloud skill install`. Upgrades may refresh SKILL.md.\n",
    )
}

fn clear_skill_opt_in(home: &std::path::Path) -> std::io::Result<()> {
    let dir = skill_dir(home);
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
        || !std::fs::symlink_metadata(dir.join(format!(".managed-by-{}", SKILL.cli))).is_ok_and(|m| m.is_file())
    {
        return Ok(());
    }
    let marker = dir.join(SKILL_OPT_IN_MARKER);
    if std::fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file()) {
        std::fs::remove_file(&marker)?;
    }
    Ok(())
}

/// Refreshes an opted-in installed copy of the skill to this release's.
pub fn refresh_skill() {
    if let Some(home) = crate::agent_skill::home()
        && skill_opted_in(&home)
    {
        crate::agent_skill::refresh(&home, &SKILL);
    }
}

/// A copy the old `icloud-session` installed carries its marker: it becomes `icloud`'s.
fn adopt_old_copy(home: &std::path::Path) {
    let dir = skill_dir(home);
    let old = dir.join(OLD_MARKER);
    let new = dir.join(format!(".managed-by-{}", SKILL.cli));
    let real_dir = std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir());
    if real_dir && std::fs::symlink_metadata(&old).is_ok_and(|m| m.is_file()) {
        match std::fs::symlink_metadata(&new) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = std::fs::rename(&old, &new);
            }
            Ok(m) if m.is_file() => {
                let _ = std::fs::remove_file(&old);
            }
            _ => {}
        }
    }
}

/// `icloud auth ...`.
pub fn run(cli: Cli, mode: Mode) -> Outcome {
    match cli.command {
        // Signed out: the status is still the result, and the exit is 1, so `if icloud auth status` reads as
        // "is signed in".
        Command::Status => icloud_session::status()
            .map(|s| {
                let exit = if s.signed_in { 0 } else { EXIT_ERROR };
                status_response(&s, None).exit(exit)
            })
            .map_err(failure),
        Command::SignIn {
            dry_run: true, find_my, ..
        } => {
            let s = icloud_session::status().map_err(failure)?;
            let what = if find_my {
                "Find My's password page"
            } else {
                "Apple's sign-in page"
            };
            Ok(dry_run(
                format!("Would open the sign-in window on {what}; nothing was opened (dry run)"),
                json_status(&s),
            ))
        }
        Command::SignIn {
            find_my: false,
            no_wait: true,
            ..
        } => open_now(icloud_session::sign_in),
        Command::SignIn { find_my: false, .. } => sign_in(),
        Command::SignIn {
            find_my: true,
            no_wait: true,
            ..
        } => open_now(icloud_session::authorize_find_my),
        Command::SignIn { find_my: true, .. } => authorize_find_my(),
        Command::SignOut { dry_run: true } => {
            let s = icloud_session::status().map_err(failure)?;
            let who = s.apple_id.clone().filter(|_| s.signed_in);
            let summary = match &who {
                Some(who) => format!("Would sign {who} out of every iCloud app here; nothing changed (dry run)"),
                None => "Not signed in: signing out would change nothing (dry run)".into(),
            };
            Ok(dry_run(summary, json_status(&s)))
        }
        Command::SignOut { dry_run: false } => icloud_session::sign_out()
            .and_then(|()| icloud_session::status())
            .map(|s| status_response(&s, Some("Signed out.")))
            .map_err(failure),
        Command::Validate => validate().map_err(failure),
        Command::Password(PasswordCommand::Add { dry_run: true }) => {
            let s = signed_in_status()?;
            Ok(dry_run(
                format!(
                    "Would read the password, check it with a Find My sign-in and store it for {}; nothing read or stored (dry run)",
                    s.apple_id.as_deref().unwrap_or_default()
                ),
                json_status(&s),
            ))
        }
        Command::Password(PasswordCommand::Add { dry_run: false }) => set_password(),
        Command::Password(PasswordCommand::Delete { dry_run: true, .. }) => {
            let s = icloud_session::status().map_err(failure)?;
            let summary = if s.find_my_password_stored {
                "Would remove the stored password from the keyring; nothing removed (dry run)"
            } else {
                "No password is stored: nothing would be removed (dry run)"
            };
            Ok(dry_run(summary.into(), json_status(&s)))
        }
        Command::Password(PasswordCommand::Delete { yes, dry_run: false }) => {
            icloud_app::cli::confirm(
                mode,
                "icloud auth password delete",
                yes,
                "Remove the stored Apple ID password from the keyring? Session renewal and Find My will ask for it again.",
            )?;
            call_daemon("ForgetPassword", &[])
                .and_then(|()| icloud_session::status())
                .map(|s| status_response(&s, Some("Removed the stored password from the keyring.")))
                .map_err(failure)
        }
    }
}

fn json_status(s: &Status) -> serde_json::Value {
    serde_json::to_value(s).unwrap_or_default()
}

/// What a `--dry-run` of the sign-in's commands prints: `{dry_run: true, status}`.
fn dry_run(summary: String, status: serde_json::Value) -> Response {
    Response::new(serde_json::json!({ "dry_run": true, "status": status }), summary)
}

/// `icloud skill ...`.
pub fn skill(command: SkillCommand) -> Outcome {
    let home = crate::agent_skill::home()
        .ok_or_else(|| CliError::new("error", EXIT_ERROR, "no home directory to install the skill into"))?;
    let (result, done) = match command {
        SkillCommand::Show => unreachable!("icloud prints the skill itself"),
        SkillCommand::Install { dry_run: true } | SkillCommand::Remove { dry_run: true } => {
            let install = matches!(command, SkillCommand::Install { .. });
            let dir = skill_dir(&home);
            let mut paths = vec![dir.join("SKILL.md")];
            if std::fs::symlink_metadata(home.join(".claude")).is_ok_and(|m| m.is_dir()) {
                paths.push(home.join(".claude/skills").join(SKILL.name));
            }
            let verb = if install { "install" } else { "remove" };
            let ids: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            return Ok(Response::new(
                serde_json::json!({ "dry_run": true, "paths": paths, "notices": [] }),
                format!(
                    "Would {verb} the icloud skill at {}; nothing changed (dry run)",
                    ids.join(", ")
                ),
            )
            .ids(ids));
        }
        SkillCommand::Install { .. } => {
            adopt_old_copy(&home);
            let res = crate::agent_skill::install(&home, &SKILL).and_then(|out| {
                record_skill_opt_in(&home)?;
                Ok(out)
            });
            (res, "Installed")
        }
        SkillCommand::Remove { .. } => {
            adopt_old_copy(&home);
            let res = clear_skill_opt_in(&home).and_then(|()| crate::agent_skill::remove(&home, &SKILL));
            (res, "Removed")
        }
    };
    let out = result.map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => CliError::new("skill_unmanaged", EXIT_ERROR, e.to_string())
            .hint("move that path aside, then run `icloud skill install` again"),
        _ => CliError::new("io", EXIT_ERROR, e.to_string()),
    })?;
    let ids: Vec<String> = out.paths.iter().map(|p| p.display().to_string()).collect();
    let summary = match ids.len() {
        0 => format!("{done} nothing: the icloud skill was already in that state"),
        1 => format!("{done} the icloud skill: 1 path"),
        n => format!("{done} the icloud skill: {n} paths"),
    };
    let mut human = vec![summary.clone()];
    human.extend(ids.iter().map(|p| format!("  {p}")));
    human.extend(out.notices.iter().map(|n| format!("note: {n}")));
    let data = SkillOutcome {
        paths: out.paths,
        notices: out.notices,
    };
    Ok(Response::new(data, summary).human(human.join("\n")).ids(ids))
}

/// `icloud leave ...`.
pub fn leave(args: LeaveArgs, mode: Mode) -> Outcome {
    if args.dry_run {
        crate::leave::check(args.apps)
    } else {
        crate::leave::run(mode, args.apps, args.yes)
    }
}

/// The status, or `sign_in_required` when signed out.
fn signed_in_status() -> Result<Status, CliError> {
    let status = icloud_session::status().map_err(failure)?;
    if status.signed_in && status.apple_id.is_some() {
        return Ok(status);
    }
    Err(CliError::new(
        "sign_in_required",
        EXIT_ERROR,
        "not signed in: the password is checked against the signed-in Apple ID",
    )
    .hint(SIGN_IN_HINT))
}

// ------------------------------------------------------------ rendering

/// The status as the result: `data` is the bare status object; the summary
/// its first line (or `headline`, what the command did), the text all of it.
fn status_response(s: &Status, headline: Option<&str>) -> Response {
    let lines = status_lines(s);
    let summary = headline.map_or_else(|| lines[0].clone(), str::to_string);
    let mut text = Vec::new();
    if let Some(h) = headline {
        text.push(h.to_string());
    }
    text.extend(lines);
    Response::new(s, summary).human(text.join("\n"))
}

/// "Signed in as …", expiry, Find My, the password; or "Not signed in" and why.
fn status_lines(s: &Status) -> Vec<String> {
    let mut lines = Vec::new();
    if s.signed_in {
        let who = s.apple_id.as_deref().unwrap_or("an unknown Apple ID");
        lines.push(match &s.full_name {
            Some(name) => format!("Signed in as {who} ({name})"),
            None => format!("Signed in as {who}"),
        });
        lines.push(match s.expires_at {
            Some(t) => format!("Session expires {}", icloud_session::time::rfc3339(t as i64)),
            None => "Session has no expiry date (signed in without \"Keep me signed in\")".into(),
        });
        lines.push(if s.find_my_authorized {
            "Find My: authorized".into()
        } else {
            "Find My: not authorized (icloud auth sign-in --find-my)".into()
        });
        lines.push(if s.find_my_password_stored {
            "Password: stored in the keyring (renews the session and Find My automatically)".into()
        } else {
            "Password: not stored".into()
        });
    } else {
        lines.push(match &s.sign_out_reason {
            Some(reason) => format!("Not signed in: {reason}"),
            None => "Not signed in".into(),
        });
    }
    if s.signing_in {
        lines.push("The sign-in window is open.".into());
    }
    lines
}

// ------------------------------------------------------------ commands

const WINDOW_NOTE: &str = "icloud auth: sign in with your Apple ID and password in the \"Sign in to iCloud\" window (it may be on another workspace)";

/// Opens the window (unless one is open) and returns the status at once.
fn open_now(open: fn() -> Result<(), Error>) -> Outcome {
    let run = || -> Result<Status, Error> {
        open()?;
        eprintln!("{WINDOW_NOTE}");
        icloud_session::status()
    };
    let s = run().map_err(failure)?;
    Ok(status_response(
        &s,
        Some("Sign-in window opened; poll `icloud auth status` until signing_in is false."),
    ))
}

fn sign_in() -> Outcome {
    let s = open_window(icloud_session::sign_in).map_err(failure)?;
    if s.signed_in {
        return Ok(status_response(&s, None));
    }
    let message = match &s.sign_out_reason {
        Some(reason) => format!("sign-in did not complete: the window closed and you are still signed out ({reason})"),
        None => "sign-in did not complete: the window closed and you are still signed out".into(),
    };
    // A sign-in kept from being stored by the keyring fails again the
    // same way until the keyring answers.
    let hint = match &s.sign_out_reason {
        Some(reason) if reason.contains("keyring") => output::KEYRING_HINT,
        _ => "run `icloud auth sign-in` again and finish in the window",
    };
    Err(CliError::new("sign_in_not_completed", EXIT_ERROR, message).hint(hint))
}

fn authorize_find_my() -> Outcome {
    let s = open_window(icloud_session::authorize_find_my).map_err(failure)?;
    if s.find_my_authorized {
        return Ok(status_response(&s, Some("Find My is authorized.")));
    }
    let (message, hint) = match (&s.apple_id, s.signed_in) {
        (Some(who), true) => (
            format!("Find My authorization did not complete: still not authorized for {who}"),
            FIND_MY_AUTH_HINT,
        ),
        _ => (
            "Find My authorization did not complete: not signed in".to_string(),
            SIGN_IN_HINT,
        ),
    };
    Err(CliError::new("find_my_auth_not_completed", EXIT_ERROR, message).hint(hint))
}

/// `SignIn()` or `AuthorizeFindMy()`, then waits for the window to close
/// (`SigningIn` false). A window already open is waited for instead.
fn open_window(open: fn() -> Result<(), Error>) -> Result<Status, Error> {
    let mut watch = icloud_session::watch()?;
    open()?;
    eprintln!("{WINDOW_NOTE}");
    let mut opened = watch.current().is_some_and(|s| s.signing_in);
    for status in watch.by_ref() {
        if status.signing_in {
            opened = true;
        } else if opened {
            return Ok(status);
        }
    }
    icloud_session::status()
}

#[derive(Serialize)]
struct Validated {
    dsid: String,
    apple_id: String,
    /// Sorted by key, so the output is the same from run to run.
    webservices: std::collections::BTreeMap<String, String>,
}

fn validate() -> Result<Response, Error> {
    let session = Session::connect()?;
    let webservices = session.webservices()?;
    let webservices: std::collections::BTreeMap<String, String> = webservices.urls.into_iter().collect();
    let keys: Vec<String> = webservices.keys().cloned().collect();
    let summary = format!(
        "Apple accepts the sign-in of {}: {} services",
        session.apple_id(),
        keys.len()
    );
    let human = format!(
        "Apple ID: {} (dsid {})\nServices: {}",
        session.apple_id(),
        session.dsid(),
        keys.join(", ")
    );
    let data = Validated {
        dsid: session.dsid().to_string(),
        apple_id: session.apple_id().to_string(),
        webservices,
    };
    Ok(Response::new(data, summary).human(human).ids(keys))
}

#[derive(Serialize)]
struct SkillOutcome {
    paths: Vec<std::path::PathBuf>,
    notices: Vec<String>,
}

// ------------------------------------------------------------ errors

/// A client-library error as the contract's code, message and hint: the shared mapping ([`output::session_failure`]), plus
/// `password_rejected` for Apple refusing the password given to set-password.
fn failure(e: Error) -> CliError {
    match e {
        Error::Daemon { name, message } if name == ERROR_PASSWORD_REJECTED => {
            CliError::new("password_rejected", EXIT_ERROR, message)
                .hint("check the Apple ID password, then run `icloud auth password add` again")
        }
        e => output::session_failure(&e),
    }
}

// ------------------------------------------------------------ set-password

type Secret = Zeroizing<String>;

fn set_password() -> Outcome {
    let apple_id = signed_in_status()?.apple_id.unwrap_or_default();
    let password = read_password(&apple_id).map_err(|m| CliError::new("error", EXIT_ERROR, m))?;
    if password.is_empty() {
        return Err(CliError::new(
            "error",
            EXIT_ERROR,
            "the password is empty; nothing stored",
        ));
    }
    if password.contains(['\n', '\r']) {
        return Err(CliError::new(
            "usage",
            EXIT_ERROR,
            "the password cannot contain a newline; nothing stored",
        ));
    }
    eprintln!("icloud auth: checking the password with a Find My sign-in…");
    // The password travels to the daemon in the D-Bus message only.
    let result = call_daemon(
        "SetPassword",
        &[icloud_session::dbus::Value::Str(password.as_str().to_string())],
    );
    drop(password);
    result.map_err(failure)?;
    let s = icloud_session::status().map_err(failure)?;
    Ok(status_response(
        &s,
        Some(&format!(
            "Apple accepted the password; stored in the keyring for {apple_id}. The session and Find My now \
             renew automatically (`icloud auth password delete` to undo)."
        )),
    ))
}

/// From the terminal without echo, else all of stdin (one trailing newline
/// dropped). The terminal prompt is the password's source, not a question:
/// it is asked whenever stdin is a terminal, in every output mode.
fn read_password(apple_id: &str) -> Result<Secret, String> {
    if std::io::stdin().is_terminal() {
        return prompt_password(&format!("Apple ID password for {apple_id}: "))
            .map_err(|e| format!("reading the password: {e}"));
    }
    let mut p = Zeroizing::new(String::new());
    std::io::stdin()
        .read_to_string(&mut p)
        .map_err(|e| format!("reading the password from stdin: {e}"))?;
    Ok(strip_newline(p))
}

fn prompt_password(prompt: &str) -> std::io::Result<Secret> {
    use std::os::fd::AsRawFd;
    struct EchoGuard {
        fd: libc::c_int,
        orig: libc::termios,
    }
    impl Drop for EchoGuard {
        fn drop(&mut self) {
            // SAFETY: `self.fd` is stdin and `self.orig` was returned by `tcgetattr`.
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
            }
        }
    }
    let stdin = std::io::stdin();
    let fd = stdin.as_raw_fd();
    let mut orig = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `fd` is a valid open descriptor and `orig` points to valid `termios` storage.
    if unsafe { libc::tcgetattr(fd, orig.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `tcgetattr` succeeded and initialized `orig`.
    let orig = unsafe { orig.assume_init() };
    let mut no_echo = orig;
    no_echo.c_lflag &= !libc::ECHO;
    no_echo.c_lflag |= libc::ECHONL;
    // SAFETY: `no_echo` is a valid `termios` modified from `orig`.
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &no_echo) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let _guard = EchoGuard { fd, orig };
    let mut stderr = std::io::stderr();
    stderr.write_all(prompt.as_bytes())?;
    stderr.flush()?;
    let mut line = Zeroizing::new(String::new());
    stdin.lock().read_line(&mut line)?;
    Ok(strip_newline(line))
}

fn strip_newline(mut s: Secret) -> Secret {
    if s.ends_with('\n') {
        s.pop();
        if s.ends_with('\r') {
            s.pop();
        }
    }
    s
}

/// Calls a daemon method that answers nothing. A D-Bus error the client
/// library has no variant for (e.g. `PasswordRejected`) arrives as
/// [`Error::Daemon`].
fn call_daemon(method: &str, args: &[icloud_session::dbus::Value]) -> Result<(), Error> {
    let conn = icloud_session::dbus::Connection::session()?;
    conn.call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, args)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use icloud_session::{ERROR_PASSWORD_REJECTED, Error};

    #[test]
    fn the_cli_definition_is_consistent() {
        use clap::Args;
        super::Cli::augment_args(clap::Command::new("auth")).debug_assert();
    }

    /// What this CLI adds to the shared table (`session_failure`, tested in
    /// `session/src/output.rs`): the daemon's own errors.
    #[test]
    fn the_daemons_errors_map_to_codes_and_every_one_exits_1() {
        let daemon = |name: &str| Error::Daemon {
            name: name.into(),
            message: "why".into(),
        };
        let cases = [
            (daemon("io.github.ferdousbhai.ICloudSession.Error.Failed"), "error"),
            (daemon(ERROR_PASSWORD_REJECTED), "password_rejected"),
        ];
        for (e, code) in cases {
            let what = format!("{e:?}");
            let f = super::failure(e);
            assert_eq!((f.code.as_str(), f.exit), (code, 1), "{what}");
        }
        let f = super::failure(daemon(ERROR_PASSWORD_REJECTED));
        assert_eq!(f.message, "why");
    }
}
