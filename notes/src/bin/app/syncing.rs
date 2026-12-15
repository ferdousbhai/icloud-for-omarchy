//! Syncing from the window, as Notes does: what is changed in the window
//! reaches iCloud on its own, and changes made elsewhere come in, through one
//! step, the engine's `background` (the same decision the timer makes while
//! the window is closed). It commits what the window changed (the open note
//! once it is left, `icloud_notes::commit`), and syncs when a commit waits
//! and when the last sync is `pull_every` old. What other programs changed
//! stays here until it is committed (the banner's Commit…). iCloud does not tell a
//! web client that something changed, so a phone's edit is fetched by the
//! step: every minute while the window is active, every 15 minutes while it
//! is on screen but not active, and slower after each failed pull. A window
//! nobody can see (hidden, minimised, on another workspace) asks iCloud
//! nothing and runs no step on the timer: a change in the vault (a save
//! here, a file another program wrote, which the window's file monitors
//! see) still starts the step, which then only sends what is committed, and
//! the pull put off runs as the window comes back.
//! The engine runs on a worker thread; what it did comes back to the main
//! loop.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::{glib, prelude::*};
use icloud_notes::backend::Event;
use icloud_notes::lock::Taken;
use icloud_notes::notify;
use icloud_notes::sync::{Kind, Run, Started};
use icloud_notes::{session, syncmodel};
use serde_json::Value;

use omui::tr;

use crate::dialogs;
use crate::window::Ui;

/// How often the window asks the engine whether a sync is due.
const TICK: Duration = Duration::from_secs(60);
/// A sync that could not start (a dialog open, unsaved edits) is asked
/// about again after this long, as is a change seen here.
const SOON: Duration = Duration::from_secs(12);
/// How often a run waiting for another process's lock looks again.
const LOCK_RETRY: Duration = Duration::from_millis(500);
/// The longest the step waits between pulls.
const SLOWEST_SECS: u32 = 15 * 60;
/// The age no last sync reaches: the step then syncs only for a change in
/// the vault. The engine counts it in milliseconds, in 64 bits.
const NEVER_SECS: u32 = u32::MAX;

impl Ui {
    /// The first sync, once icloud-session has said whether anyone is
    /// signed in (without it, sync anyway: the sign-in is unknown, not
    /// missing). Without a vault, an account already signed in on this
    /// computer is cloned quietly; only one with no sign-in sees the
    /// onboarding dialog.
    pub fn start_syncing(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        omui::background(session::read, move |status| {
            let Some(ui) = weak.upgrade() else { return };
            let status = status.ok().flatten();
            ui.signing_in.set(status.as_ref().is_some_and(|s| s.signing_in));
            ui.backend.borrow_mut().adopt_sign_in(status);
            ui.show_banners();
            ui.first_sync();
            ui.watch_sign_in();
        });
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(TICK, move || {
            let Some(ui) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // Off screen the timer has nothing to do: a pull waits for the
            // window to come back, and a change in the vault starts the step
            // by itself (sync_soon).
            if ui.on_screen() {
                ui.sync_if_due(ui.pull_every());
            }
            glib::ControlFlow::Continue
        });
        // Changes from other devices come in the moment the window comes to
        // the front, once the last sync is a minute old.
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |window| {
            let Some(ui) = weak.upgrade() else { return };
            if window.is_active() {
                ui.refresh_sign_in();
                ui.sync_if_due(60);
            } else {
                ui.commit_soon();
            }
        });
        // Back on screen without the keyboard (its workspace shown on another
        // monitor): the pull put off while nobody could see the window.
        let weak = Rc::downgrade(self);
        self.window.connect_suspended_notify(move |window| {
            if let Some(ui) = weak.upgrade()
                && !window.is_suspended()
            {
                ui.sync_if_due(60);
            }
        });
    }

    fn first_sync(self: &Rc<Self>) {
        if self.started.replace(true) {
            return;
        }
        let (left, cloned, engine, signed_in, expired, apple_id) = {
            let b = self.backend.borrow();
            (
                b.vault().left_icloud(),
                b.vault().cloned(),
                b.engine().is_some(),
                b.signed_in(),
                b.auth_expired(),
                b.apple_id().to_string(),
            )
        };
        if left {
            // Omacloud syncs the folder: no sync, no clone, no sign-in.
        } else if cloned {
            if engine && !expired {
                self.sync_if_due(60); // edits made while the window was closed go up first
            }
        } else if engine && signed_in {
            self.set_notice(move || tr!("Downloading your notes as {}…", apple_id));
            self.run(Kind::Clone);
        } else {
            dialogs::onboarding(self);
        }
    }

    /// Hears icloud-session's sign-in change, on a thread of its own.
    fn watch_sign_in(self: &Rc<Self>) {
        use std::cell::RefCell;
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        thread_local! {
            static WATCHERS: RefCell<HashMap<u64, std::rc::Weak<Ui>>> = RefCell::new(HashMap::new());
        }
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        WATCHERS.with(|w| w.borrow_mut().insert(id, Rc::downgrade(self)));
        let alive = Arc::new(AtomicBool::new(true));
        let alive_bg = alive.clone();
        let main = glib::MainContext::default();
        std::thread::spawn(move || {
            icloud_session::watch_forever(|status| {
                if !alive_bg.load(Ordering::Relaxed) {
                    return false;
                }
                let alive_ui = alive_bg.clone();
                main.invoke(move || {
                    let ui = WATCHERS.with(|w| w.borrow().get(&id).and_then(std::rc::Weak::upgrade));
                    if let Some(ui) = ui {
                        ui.sign_in_changed(Some(status));
                    } else {
                        alive_ui.store(false, Ordering::Relaxed);
                        WATCHERS.with(|w| w.borrow_mut().remove(&id));
                    }
                });
                true
            });
        });
    }

    /// Reads the sign-in again (the days left move on), off the main loop.
    pub fn refresh_sign_in(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        omui::background(session::read, move |status| {
            if let (Some(ui), Ok(Some(status))) = (weak.upgrade(), status) {
                ui.sign_in_changed(Some(status));
            }
        });
    }

    fn sign_in_changed(self: &Rc<Self>, status: Option<icloud_session::Status>) {
        let was_expired = self.backend.borrow().auth_expired();
        let was_signing_in = self.signing_in.get();
        let signing_in = status.as_ref().is_some_and(|s| s.signing_in);
        self.backend.borrow_mut().adopt_sign_in(status);
        self.signing_in.set(signing_in);
        if was_signing_in && !signing_in && !self.backend.borrow().signed_in() {
            self.clone_wanted.set(false);
        }
        self.show_banners();
        if self.clone_wanted.get() && self.backend.borrow().signed_in() {
            self.clone_wanted.set(false);
            self.run(Kind::Clone);
        } else if !self.started.get() {
            self.first_sync();
        } else if was_expired && !self.backend.borrow().auth_expired() {
            self.set_status(|| tr("Signed in."));
            self.sync_if_due(60);
        }
    }

    /// How old the last sync may be before the step pulls.
    fn pull_every(&self) -> u32 {
        pull_every(self.on_screen(), self.window.is_active(), self.poll_failures.get())
    }

    /// Whether anyone can see the window: shown, and not suspended by the
    /// compositor (minimised, or on a workspace no monitor shows).
    fn on_screen(&self) -> bool {
        self.window.is_visible() && !self.window.is_suspended()
    }

    /// What every sync that starts on its own waits for: a running sync,
    /// unsaved edits, an open dialog.
    fn sync_blocked(&self) -> bool {
        self.backend.borrow().sync_running() || self.editor.dirty() || self.shell.dialog_open()
    }

    /// The engine's step, when nothing blocks it; else again soon.
    pub fn sync_if_due(self: &Rc<Self>, every: u32) {
        {
            let b = self.backend.borrow();
            if !b.vault().cloned() || b.auth_expired() {
                return;
            }
        }
        if self.sync_blocked() {
            self.sync_soon();
            return;
        }
        self.run(Kind::Background { every_secs: every });
    }

    /// Asks about a sync once a change seen here has settled.
    pub fn sync_soon(self: &Rc<Self>) {
        if let Some(source) = self.soon.take() {
            source.remove();
        }
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(SOON, move || {
            if let Some(ui) = weak.upgrade() {
                ui.soon.take();
                ui.sync_if_due(ui.pull_every());
            }
        });
        self.soon.replace(Some(source));
    }

    /// The open note is left: what was typed in it goes to iCloud now.
    pub fn commit_soon(self: &Rc<Self>) {
        if self.backend.borrow().has_edits_to_commit() {
            self.sync_soon();
        }
    }

    /// Edits the latest copy: opening a note, focusing the editor or typing
    /// into an untouched note pulls first when the last pull is over a
    /// minute old. The editor waits, read-only, until the pull is in.
    pub fn pull_if_stale(self: &Rc<Self>) -> bool {
        {
            let b = self.backend.borrow();
            if !b.vault().cloned() || b.auth_expired() {
                return false;
            }
        }
        let fresh = self
            .last_sync
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_secs(60));
        if fresh || self.sync_blocked() {
            return false;
        }
        self.freshening.set(true);
        self.show_note_header();
        self.run(Kind::Background { every_secs: 60 });
        true
    }

    /// A sync asked for (Sync now): both directions, whatever is due.
    pub fn sync_now(self: &Rc<Self>) {
        if self.flush_edits() {
            self.run(Kind::Sync);
        }
    }

    /// Starts `kind`, unless a run is under way. While another process holds
    /// the vault's lock it waits for it, and saves wait with it.
    pub fn run(self: &Rc<Self>, kind: Kind) {
        let started = {
            let mut b = self.backend.borrow_mut();
            if b.sync_running() {
                return;
            }
            b.set_writing(self.window.is_active());
            b.begin(kind)
        };
        self.started(kind, started);
    }

    fn started(self: &Rc<Self>, kind: Kind, started: Started) {
        self.last_sync.set(Some(Instant::now()));
        match started {
            Started::Nothing => {
                self.freshening.set(false);
                self.show_note_header();
            }
            Started::Ended(runs) => self.ran(vec![runs]),
            Started::Waiting => {
                self.waiting_run.set(Some(kind));
                let holder = self.backend.borrow().lock_holder();
                self.set_busy_status(move || tr!("Waiting for {} to finish…", holder));
                self.spinner.set_visible(true);
                self.show_banners();
                self.show_vault();
                self.wait_for_lock();
            }
            Started::Running(running) => {
                self.run_stopper.replace(Some(running.stopper()));
                self.spinner.set_visible(true);
                self.show_banners(); // their buttons wait for the run
                if !matches!(kind, Kind::Background { .. }) {
                    self.set_busy_status(move || under_way(kind));
                }
                self.show_vault();
                let weak = Rc::downgrade(self);
                omui::background(
                    move || running.wait(),
                    move |finished| {
                        let Some(ui) = weak.upgrade() else { return };
                        ui.run_stopper.take();
                        let runs = ui.backend.borrow_mut().finish(finished.unwrap_or_default());
                        ui.reports(runs);
                    },
                );
            }
        }
    }

    /// Another process holds the vault's lock (a background sync, a command
    /// line change): looks again until the window holds it, then starts the
    /// run that waited for it, or reads what that process changed.
    pub fn wait_for_lock(self: &Rc<Self>) {
        if self.lock_retry.get() {
            return;
        }
        self.lock_retry.set(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(LOCK_RETRY, move || {
            let Some(ui) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let run = ui.waiting_run.get();
            let started = {
                let mut b = ui.backend.borrow_mut();
                match run {
                    Some(_) => b.go_on(),
                    None if b.lock_vault() == Taken::Busy => Started::Waiting,
                    None => Started::Nothing,
                }
            };
            match (run, started) {
                (_, Started::Waiting) => return glib::ControlFlow::Continue,
                (Some(kind), started) => {
                    ui.waiting_run.set(None);
                    ui.started(kind, started);
                }
                (None, _) => {
                    ui.backend.borrow_mut().refresh();
                    ui.after_reload();
                }
            }
            ui.lock_retry.set(false);
            glib::ControlFlow::Break
        });
    }

    /// A run's refused sign-ins, told to icloud-session off the main loop;
    /// when it vouches for the sign-in, one more sync.
    fn reports(self: &Rc<Self>, runs: Vec<Run>) {
        let reports = self.backend.borrow_mut().take_reports();
        if reports == 0 {
            self.ran(vec![runs]);
            return;
        }
        let weak = Rc::downgrade(self);
        omui::background(
            move || {
                (0..reports)
                    .map(|_| session::report_sign_in_required())
                    .collect::<Vec<_>>()
            },
            move |answers| {
                let Some(ui) = weak.upgrade() else { return };
                let mut next = None;
                for answer in answers.unwrap_or_default() {
                    next = ui.backend.borrow_mut().reported(answer).or(next);
                }
                ui.ran(vec![runs]);
                if let Some(kind) = next {
                    ui.run(kind);
                }
            },
        );
    }

    /// What a chain of runs did, on screen.
    fn ran(self: &Rc<Self>, chains: Vec<Vec<Run>>) {
        self.spinner.set_visible(false);
        self.freshening.set(false);
        self.last_sync.set(Some(Instant::now()));
        let runs: Vec<Run> = chains.into_iter().flatten().collect();
        self.deletions_refused.borrow_mut().clear();
        for run in &runs {
            let code = run.error.get("code").and_then(|c| c.as_str()).unwrap_or_default();
            let error_message = run.error.get("message").and_then(|m| m.as_str()).unwrap_or_default();
            match run.command {
                "pull" => {
                    let failures = if run.ok {
                        0
                    } else {
                        (self.poll_failures.get() + 1).min(4)
                    };
                    self.poll_failures.set(failures);
                }
                "commit" if code == "too_many_deletions" => {
                    self.deletions_refused.replace(error_message.to_string());
                }
                "push" => {
                    if let Some(refused) = push_refused_statuses(&run.result) {
                        self.statuses.replace(refused);
                    }
                }
                "clone" => {
                    self.clear_notice();
                    if !run.ok && !self.backend.borrow().vault().cloned() {
                        dialogs::onboarding(self);
                    }
                }
                _ => {}
            }
        }
        let outcome = decide_outcome(&runs);
        let message: Option<Box<dyn Fn() -> String>> = match &outcome {
            RunOutcome::Failed(f) => {
                match f.code.as_str() {
                    "sign_in_required" | "session_rejected" | "too_many_deletions" => {
                        self.sync_problem.replace(None);
                    }
                    _ => {
                        self.sync_problem.replace(Some((f.stored_code(), f.detail())));
                    }
                }
                let (command, exit) = (f.command, f.exit_code);
                Some(match f.code.as_str() {
                    "sign_in_required" | "session_rejected" => {
                        Box::new(|| tr("Sync paused. Sign in to iCloud to resume."))
                    }
                    "offline" | "network" => Box::new(|| tr("Offline. Notes syncs again once iCloud can be reached.")),
                    "too_many_deletions" => Box::new(|| tr("Nothing sent: most of the notes' files are gone.")),
                    "" => Box::new(move || ended(command, Ended::Exited(exit))),
                    _ => Box::new(move || ended(command, Ended::Failed)),
                })
            }
            RunOutcome::Succeeded(command) => {
                self.sync_problem.replace(None);
                let command = *command;
                Some(if runs.len() >= 2 {
                    Box::new(|| tr("Synced."))
                } else {
                    Box::new(move || ended(command, Ended::Done))
                })
            }
            RunOutcome::Empty => None,
        };
        // Notify on broken <-> working transitions off the main loop. While the
        // window is active the user already sees the banner; if it is inactive
        // (or recovers after an earlier toast) send a desktop notification.
        if !runs.is_empty() {
            let vault = self.backend.borrow().vault().path().to_path_buf();
            let active = self.window.is_active();
            let notify_outcome = match &outcome {
                RunOutcome::Failed(f) => Some((f.stored_code(), f.detail())),
                _ => None,
            };
            omui::background(
                move || match notify_outcome {
                    Some((code, detail)) => notify::report(
                        &vault,
                        notify::Outcome::Failed {
                            code: &code,
                            message: &detail,
                        },
                        active,
                    ),
                    None => notify::report(&vault, notify::Outcome::Ok, false),
                },
                |_| {},
            );
        }
        // A step that found nothing due leaves the status as it was.
        if let Some(message) = message {
            self.set_status(message);
        } else if self.status_busy() {
            self.set_status(|| tr("Ready."));
        }
        self.show_banners();
        self.after_reload();
    }

    /// The vault as a run (or another program) left it: the lists, and the
    /// open note, whose unsaved edits are merged with what changed under
    /// them rather than written over it.
    pub fn after_reload(self: &Rc<Self>) {
        self.handle_events();
        self.refresh_search();
        let on_disk = syncmodel::editor_form(self.backend.borrow().note_body());
        if on_disk != self.editor.saved() {
            if !self.editor.dirty() {
                self.load_editor();
            } else if !self.backend.borrow().sync_running() {
                self.merge_edits(&self.editor.saved());
            }
        }
        self.show_vault();
    }

    /// The open note changed under unsaved edits (a pull, another program):
    /// edits to different lines land in the note as it is, and only lines
    /// both sides changed open as versions to pick from. A note that went
    /// away keeps the edits as a new note.
    pub fn merge_edits(self: &Rc<Self>, base: &str) {
        let mine = self.editor.text();
        let merged = self.backend.borrow_mut().keep_edits_as_conflict(base, &mine);
        let mut kept = String::new();
        for event in self.backend.borrow_mut().take_events() {
            match event {
                Event::EditsKeptAsNote(message) => kept = message,
                Event::VaultChanged => self.sync_soon(),
                _ => {}
            }
        }
        if merged {
            self.load_editor();
            if !kept.is_empty() {
                self.set_notice(crate::window::as_is(kept));
            } else if self.backend.borrow().note_conflicts().is_empty() {
                self.set_notice(|| tr("Merged your edits with a change from another device."));
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RunFailure {
    code: String,
    message: String,
    command: &'static str,
    exit_code: i32,
}

impl RunFailure {
    fn stored_code(&self) -> String {
        if self.code.is_empty() {
            "sync_failed".to_string()
        } else {
            self.code.clone()
        }
    }

    fn detail(&self) -> String {
        if self.message.is_empty() {
            format!("exit {}", self.exit_code)
        } else {
            self.message.clone()
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RunOutcome {
    Empty,
    Succeeded(&'static str),
    Failed(RunFailure),
}

/// Priority when more than one half of a sync fails: sign-in beats network
/// beats deletion guardrails beats generic errors.
fn failure_rank(code: &str) -> u8 {
    match code {
        "sign_in_required" | "session_rejected" => 4,
        "offline" | "network" => 3,
        "too_many_deletions" => 2,
        _ => 1,
    }
}

/// Decides the single outcome to show for a chain of runs: any failure wins
/// over a succeeding half (so a good pull never masks a failed push).
fn decide_outcome(runs: &[Run]) -> RunOutcome {
    let mut failed: Option<(u8, RunFailure)> = None;
    let mut last_ok: Option<&'static str> = None;
    for run in runs {
        if run.ok {
            last_ok = Some(run.command);
            continue;
        }
        let code = run.error.get("code").and_then(|c| c.as_str()).unwrap_or_default();
        let message = run.error.get("message").and_then(|m| m.as_str()).unwrap_or_default();
        let rank = failure_rank(code);
        if failed.as_ref().is_none_or(|(best, _)| rank > *best) {
            failed = Some((
                rank,
                RunFailure {
                    code: code.to_string(),
                    message: message.to_string(),
                    command: run.command,
                    exit_code: run.exit_code,
                },
            ));
        }
    }
    if let Some((_, failure)) = failed {
        RunOutcome::Failed(failure)
    } else if let Some(command) = last_ok {
        RunOutcome::Succeeded(command)
    } else {
        RunOutcome::Empty
    }
}

/// Extracts non-ready entries from a push result so the note list shows
/// `push refused` / `remote changed` badges without needing Sync status first.
fn push_refused_statuses(result: &Value) -> Option<HashMap<String, String>> {
    let entries = result.get("entries")?.as_array()?;
    let refused = entries
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|e| {
            let resolution = e.get("resolution")?.as_str()?;
            let file = e.get("file")?.as_str()?;
            (!matches!(resolution, "ready" | "noop")).then(|| (file.to_string(), resolution.to_string()))
        })
        .collect();
    Some(refused)
}

/// How old the last sync may be before the step pulls: a minute while the
/// window is active, doubling after each failed pull, 15 minutes while it is
/// on screen without the keyboard, and never while it is not on screen.
fn pull_every(on_screen: bool, active: bool, failures: u32) -> u32 {
    if !on_screen {
        NEVER_SECS
    } else if !active {
        SLOWEST_SECS
    } else {
        (60 * 2u32.pow(failures)).min(SLOWEST_SECS)
    }
}

/// What the status line says while a run goes.
fn under_way(kind: Kind) -> String {
    match kind {
        Kind::Clone => tr("Clone…"),
        Kind::Pull => tr("Pull…"),
        Kind::Push => tr("Push…"),
        Kind::Sync | Kind::Background { .. } => tr("Sync…"),
    }
}

/// How a run ended, as the status line tells it.
#[derive(Clone, Copy)]
enum Ended {
    Done,
    /// Failed with no error of the engine's: how it exited.
    Exited(i32),
    Failed,
}

/// The status line once the run `command` ended, a whole sentence for each.
fn ended(command: &str, how: Ended) -> String {
    match (command, how) {
        ("push", Ended::Done) => tr("Push done."),
        ("pull", Ended::Done) => tr("Pull done."),
        ("commit", Ended::Exited(_) | Ended::Failed) => tr("Commit failed. See log."),
        (_, Ended::Done) => tr("Clone done."),
        ("push", Ended::Exited(code)) => tr!("Push failed (exit {}). See log.", code),
        ("pull", Ended::Exited(code)) => tr!("Pull failed (exit {}). See log.", code),
        (_, Ended::Exited(code)) => tr!("Clone failed (exit {}). See log.", code),
        ("push", Ended::Failed) => tr("Push failed. See log."),
        ("pull", Ended::Failed) => tr("Pull failed. See log."),
        (_, Ended::Failed) => tr("Clone failed. See log."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_off_screen_never_pulls_on_a_timer() {
        assert_eq!(pull_every(false, false, 0), NEVER_SECS);
        // Active without being on screen does not happen; were it to, nobody is looking either.
        assert_eq!(pull_every(false, true, 0), NEVER_SECS);
        // The engine's arithmetic on it, in milliseconds, has room.
        assert!(i64::from(NEVER_SECS).checked_mul(1000).is_some());
    }

    #[test]
    fn a_window_on_screen_pulls_by_who_is_looking() {
        assert_eq!(pull_every(true, true, 0), 60);
        assert_eq!(pull_every(true, true, 2), 240);
        assert_eq!(pull_every(true, true, 4), SLOWEST_SECS);
        assert_eq!(pull_every(true, false, 0), SLOWEST_SECS);
    }

    #[test]
    fn a_succeeding_pull_never_masks_a_failed_push() {
        use serde_json::json;

        let push = Run {
            command: "push",
            ok: false,
            exit_code: 1,
            result: Value::Null,
            error: json!({"code": "push_rejected", "message": "Tasks/: rejected"})
                .as_object()
                .unwrap()
                .clone(),
        };
        let pull = Run {
            command: "pull",
            ok: true,
            exit_code: 0,
            result: Value::Null,
            error: Default::default(),
        };
        assert_eq!(
            decide_outcome(&[push, pull]),
            RunOutcome::Failed(RunFailure {
                code: "push_rejected".into(),
                message: "Tasks/: rejected".into(),
                command: "push",
                exit_code: 1,
            })
        );
    }

    #[test]
    fn sign_in_failure_outranks_generic_push_failure() {
        use serde_json::json;

        let push = Run {
            command: "push",
            ok: false,
            exit_code: 1,
            result: Value::Null,
            error: json!({"code": "push_rejected", "message": "rejected"})
                .as_object()
                .unwrap()
                .clone(),
        };
        let pull = Run {
            command: "pull",
            ok: false,
            exit_code: 1,
            result: Value::Null,
            error: json!({"code": "session_rejected", "message": "HTTP 401"})
                .as_object()
                .unwrap()
                .clone(),
        };
        assert_eq!(
            decide_outcome(&[push, pull]),
            RunOutcome::Failed(RunFailure {
                code: "session_rejected".into(),
                message: "HTTP 401".into(),
                command: "pull",
                exit_code: 1,
            })
        );
    }

    #[test]
    fn push_refused_entries_extract_for_note_badges() {
        use serde_json::json;

        let result = json!({
            "entries": [
                {"file": "A.md", "resolution": "ready"},
                {"file": "B.md", "resolution": "refused", "reason": "thematic break"},
                {"file": "C.md", "resolution": "conflict"},
            ]
        });
        assert_eq!(
            push_refused_statuses(&result),
            Some(HashMap::from([
                ("B.md".to_string(), "refused".to_string()),
                ("C.md".to_string(), "conflict".to_string()),
            ]))
        );
    }
}
