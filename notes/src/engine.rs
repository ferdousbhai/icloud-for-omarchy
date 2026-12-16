//! The sync engine, icloud-notes-sync, as a separate process: where it is,
//! what it says about the vault (`vault-info`), and a run of it with the
//! vault's lock handed down.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{Access, access};
use rustix::io::{FdFlags, fcntl_setfd};
use serde_json::{Map, Value};

use crate::files::{absolute_clean, os_error_text};

/// The engine's name, as the log shows a run of it.
pub const TOOL: &str = "icloud-notes-sync";
/// Where the icloud-notes package installs it, off PATH.
const PACKAGED: &str = "/usr/lib/icloud-notes/icloud-notes-sync";
/// How long `vault-info` may take.
const VAULT_INFO_LIMIT: Duration = Duration::from_secs(10);

fn executable(path: &Path) -> Option<PathBuf> {
    (path.is_file() && access(path, Access::EXEC_OK).is_ok()).then(|| absolute_clean(path))
}

/// The engine to run: `$ICLOUD_NOTES_SYNC_BIN` when set (tests, development;
/// nothing else is tried then), else the packaged one, else icloud-notes-sync
/// on PATH (a development build). `None` when none is executable.
pub fn sync_tool_path() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("ICLOUD_NOTES_SYNC_BIN").filter(|v| !v.is_empty()) {
        return executable(Path::new(&named));
    }
    executable(Path::new(PACKAGED)).or_else(|| {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path).find_map(|dir| executable(&dir.join(TOOL)))
    })
}

/// Why the last sync failed, when it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncProblem {
    pub code: String,
    pub message: String,
}

/// What the engine's `background.json` recorded about the last sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastSync {
    /// When the last sync started (ms since the epoch).
    pub last_run_ms: i64,
    pub last_ok: bool,
    /// When the last successful sync started (ms since the epoch), when known.
    pub last_ok_ms: Option<i64>,
    /// Why the last sync failed, when `!last_ok`.
    pub problem: Option<SyncProblem>,
}

impl LastSync {
    /// When the vault last synced cleanly (ms since the epoch): falls back to
    /// `last_run_ms` for older `background.json` files written with `lastOk: true`
    /// and no `lastOkMs`.
    pub fn last_ok_ms(&self) -> Option<i64> {
        self.last_ok_ms.or_else(|| self.last_ok.then_some(self.last_run_ms))
    }

    /// The failure recorded on the last sync, or a generic one when an older
    /// `background.json` recorded `lastOk: false` without a `problem` object.
    pub fn problem(&self) -> Option<SyncProblem> {
        if self.last_ok {
            return None;
        }
        self.problem.clone().or_else(|| {
            Some(SyncProblem {
                code: "sync_failed".into(),
                message: "the last sync failed".into(),
            })
        })
    }
}

/// What the engine knows of the vault (the app never reads its state file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultInfo {
    /// "in-body" (a note's title is its first line) or "filename".
    pub title_mode: String,
    /// The directory of the account's default folder: "" (the vault root) since 0.18, `Notes` in a vault
    /// no pull has moved yet; `None` when no clone says (none yet, or the vault left iCloud).
    pub default_folder_dir: Option<String>,
    /// The vault-relative files the engine tracks.
    pub tracked: HashSet<String>,
    /// Why a tracked file is read-only here, by file.
    pub read_only: HashMap<String, String>,
    /// A note's body as last synced, by apple-note-id.
    pub base_files: HashMap<String, PathBuf>,
    /// The last sync recorded in `background.json`, when there was one.
    pub last_sync: Option<LastSync>,
}

impl Default for VaultInfo {
    /// No engine, or no answer yet: nothing is known.
    fn default() -> Self {
        VaultInfo::from_answer(&Map::new())
    }
}

impl VaultInfo {
    /// From `vault-info`'s answer `{titleMode, defaultFolderDir, vault,
    /// notes: [{id, file, readOnlyReason?, baseFile}]}`.
    pub fn from_answer(answer: &Map<String, Value>) -> VaultInfo {
        let text = |object: &Map<String, Value>, key: &str| {
            object.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
        };
        let last_sync = answer.get("lastSync").and_then(Value::as_object).and_then(|sync| {
            let last_run_ms = sync.get("lastRunMs").and_then(Value::as_i64)?;
            let last_ok = sync.get("lastOk").and_then(Value::as_bool)?;
            let last_ok_ms = sync.get("lastOkMs").and_then(Value::as_i64);
            let problem = sync
                .get("problem")
                .and_then(Value::as_object)
                .map(|p| SyncProblem {
                    code: text(p, "code"),
                    message: text(p, "message"),
                })
                .filter(|p| !p.code.is_empty() || !p.message.is_empty());
            Some(LastSync {
                last_run_ms,
                last_ok,
                last_ok_ms,
                problem,
            })
        });
        let mut info = VaultInfo {
            title_mode: if text(answer, "titleMode") == "filename" {
                "filename"
            } else {
                "in-body"
            }
            .into(),
            default_folder_dir: answer
                .get("defaultFolderDir")
                .and_then(Value::as_str)
                .map(str::to_string),
            tracked: HashSet::new(),
            read_only: HashMap::new(),
            base_files: HashMap::new(),
            last_sync,
        };
        let vault = text(answer, "vault");
        let notes = answer.get("notes").and_then(Value::as_array).into_iter().flatten();
        for note in notes.filter_map(Value::as_object) {
            let (file, reason, base) = (text(note, "file"), text(note, "readOnlyReason"), text(note, "baseFile"));
            if file.is_empty() {
                continue;
            }
            if !reason.is_empty() {
                info.read_only.insert(file.clone(), reason);
            }
            if !base.is_empty() {
                info.base_files
                    .insert(text(note, "id"), PathBuf::from(format!("{vault}/{base}")));
            }
            info.tracked.insert(file);
        }
        info
    }
}

/// The JSON object in `bytes`, empty when it is none.
pub(crate) fn object(bytes: &[u8]) -> Map<String, Value> {
    match serde_json::from_slice(bytes) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// A process's exit code, or the signal that ended it.
fn exit_code(status: ExitStatus) -> i32 {
    status.code().or(status.signal()).unwrap_or(-1)
}

/// Reads a pipe to its end on a thread of its own, so a child that fills
/// one never waits on the other.
fn drain(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// Spawns `command`, retrying briefly on `ETXTBSY` (on Linux, a sibling thread's
/// `fork` between creating an executable test script and its `exec` can hold the
/// write descriptor open for a moment).
fn spawn_command(command: &mut Command) -> io::Result<Child> {
    for attempt in 0..50 {
        match command.spawn() {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy && attempt + 1 < 50 => {
                thread::sleep(Duration::from_millis(2));
            }
            other => return other,
        }
    }
    unreachable!()
}

/// `<engine> --quiet vault-info <vault>`: its answer, or `None` when it
/// gave none in time (it is stopped then).
pub fn vault_info(tool: &Path, vault: &Path) -> Option<VaultInfo> {
    let mut command = Command::new(tool);
    command
        .args(["--quiet", "vault-info"])
        .arg(vault)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = spawn_command(&mut command).ok()?;
    let output = drain(child.stdout.take());
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < VAULT_INFO_LIMIT => thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let output = output.join().ok()?;
    if status.code() != Some(0) {
        return None;
    }
    let answer: Value = serde_json::from_slice(&output).unwrap_or(Value::Null);
    Some(VaultInfo::from_answer(answer.as_object().unwrap_or(&Map::new())))
}

/// A started run of the engine.
#[derive(Debug)]
pub struct Running {
    child: Child,
    /// The process itself, which outlives a reused pid: what [`Stopper`] signals.
    pidfd: Option<Arc<OwnedFd>>,
    stdout: thread::JoinHandle<Vec<u8>>,
    stderr: thread::JoinHandle<Vec<u8>>,
}

/// What a run left: its exit code, its whole stdout (JSON, in the machine
/// modes every run uses) and its stderr (progress and warnings).
#[derive(Debug, Default)]
pub struct Finished {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Starts `<tool> <args>` in `vault` with the lock held on `lock_fd`.
///
/// icloud-notes-sync takes the vault's lock itself (clone, pull, push,
/// restore), which the caller already holds: it gets the locked descriptor
/// as `ICLOUD_NOTES_LOCK_FD`, which it checks is open on this vault's lock
/// file and holds it before trusting it. The descriptor is close-on-exec
/// everywhere else; only this child keeps it.
pub fn start(tool: &Path, args: &[String], vault: &Path, lock_fd: RawFd) -> io::Result<Running> {
    let mut command = Command::new(tool);
    command
        .args(args)
        .current_dir(vault)
        .env("ICLOUD_NOTES_LOCK_FD", lock_fd.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: runs in the child between fork and exec, and makes one system
    // call (fcntl) on a descriptor the parent keeps open for as long as it
    // holds the lock; nothing is allocated or locked.
    unsafe {
        command.pre_exec(move || {
            fcntl_setfd(BorrowedFd::borrow_raw(lock_fd), FdFlags::empty())?;
            Ok(())
        });
    }
    // Said as the Qt app's process runner says it, which the log shows.
    let child_setup = |what: &str, e: io::Error| {
        io::Error::new(
            e.kind(),
            format!("Child process set up failed: {what}: {}", os_error_text(&e)),
        )
    };
    std::fs::read_dir(vault).map_err(|e| child_setup("chdir", e))?;
    let mut child = spawn_command(&mut command)?;
    let pid = rustix::process::Pid::from_child(&child);
    Ok(Running {
        pidfd: rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty())
            .ok()
            .map(Arc::new),
        stdout: drain(child.stdout.take()),
        stderr: drain(child.stderr.take()),
        child,
    })
}

/// Runs `<tool> <args>` in `vault` without the vault's lock, and waits for its
/// data (`args` ask for `--quiet`), also when it exits 1 with a result (a
/// `check` that found something); its error object when it failed, empty when
/// it gave none.
pub fn answer(tool: &Path, args: &[String], vault: &Path) -> Result<Map<String, Value>, Map<String, Value>> {
    let mut command = Command::new(tool);
    command.args(args).current_dir(vault).stdin(Stdio::null());
    let output = command.output().map_err(|_| Map::new())?;
    let data = object(&output.stdout);
    if output.status.success() || !data.is_empty() {
        return Ok(data);
    }
    let error = icloud_session::output::error_line(&output.stderr);
    Err(error
        .and_then(|line| line.get("error")?.as_object().cloned())
        .unwrap_or_default())
}

impl Running {
    /// Waits for the run to end.
    pub fn wait(mut self) -> Finished {
        let exit_code = self.child.wait().map_or(-1, exit_code);
        Finished {
            exit_code,
            stdout: self.stdout.join().unwrap_or_default(),
            stderr: self.stderr.join().unwrap_or_default(),
        }
    }

    /// What stops the run from another thread than the one waiting for it.
    pub fn stopper(&self) -> Stopper {
        Stopper(self.pidfd.clone())
    }
}

/// Stops a run that a thread of its own waits for: the window closing under
/// its own sync, with a save that waits for that sync.
#[derive(Debug, Clone)]
pub struct Stopper(Option<Arc<OwnedFd>>);

impl Stopper {
    /// Kills the run and returns once it has ended (the thread waiting for
    /// it still reaps it); at once when it had ended already.
    pub fn stop(&self) {
        let Some(pidfd) = &self.0 else { return };
        if rustix::process::pidfd_send_signal(pidfd.as_fd(), rustix::process::Signal::KILL).is_ok() {
            let ended = rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT;
            let _ = rustix::process::waitid(rustix::process::WaitId::PidFd(pidfd.as_fd()), ended);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn vault_info_is_read_from_the_engines_answer() {
        let answer = json!({
            "titleMode": "filename",
            "defaultFolderDir": "",
            "vault": "/v",
            "notes": [
                {"id": "a", "file": "Trips/A.md", "baseFile": ".icloud-notes/base/a.md"},
                {"id": "b", "file": "B.md", "readOnlyReason": "is too large", "baseFile": ""},
                {"id": "c", "file": ""},
                "junk",
            ],
        });
        let info = VaultInfo::from_answer(answer.as_object().unwrap());
        assert_eq!(
            (info.title_mode.as_str(), info.default_folder_dir.as_deref()),
            ("filename", Some(""))
        );
        assert_eq!(
            info.tracked,
            HashSet::from(["Trips/A.md".to_string(), "B.md".to_string()])
        );
        assert_eq!(
            info.read_only,
            HashMap::from([("B.md".to_string(), "is too large".to_string())])
        );
        assert_eq!(
            info.base_files,
            HashMap::from([("a".to_string(), PathBuf::from("/v/.icloud-notes/base/a.md"))])
        );
        let nothing = VaultInfo::default();
        assert_eq!(nothing.title_mode, "in-body");
        assert!(nothing.tracked.is_empty());
        assert_eq!(nothing.last_sync, None);
    }

    #[test]
    fn vault_info_reads_last_sync_and_legacy_records() {
        let failed = json!({
            "lastSync": {
                "lastRunMs": 2000,
                "lastOk": false,
                "lastOkMs": 1000,
                "problem": {"code": "push_rejected", "message": "Tasks/: rejected"},
            }
        });
        let last = VaultInfo::from_answer(failed.as_object().unwrap()).last_sync.unwrap();
        assert_eq!(last.last_ok_ms(), Some(1000));
        assert_eq!(
            last.problem(),
            Some(SyncProblem {
                code: "push_rejected".into(),
                message: "Tasks/: rejected".into(),
            })
        );

        let legacy_failed = json!({"lastSync": {"lastRunMs": 2000, "lastOk": false}});
        let last = VaultInfo::from_answer(legacy_failed.as_object().unwrap())
            .last_sync
            .unwrap();
        assert_eq!(last.last_ok_ms(), None);
        assert_eq!(last.problem().unwrap().code, "sync_failed");

        let legacy_ok = json!({"lastSync": {"lastRunMs": 3000, "lastOk": true}});
        let last = VaultInfo::from_answer(legacy_ok.as_object().unwrap())
            .last_sync
            .unwrap();
        assert_eq!(last.last_ok_ms(), Some(3000));
        assert_eq!(last.problem(), None);
    }
}
