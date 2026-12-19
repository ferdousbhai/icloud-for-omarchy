//! The sync engine (`icloud-notes-sync`): linked directly in-process in
//! production builds ([`SyncEngine::Builtin`]), or run as an external process
//! when `$ICLOUD_NOTES_SYNC_BIN` overrides it for tests and QA
//! ([`SyncEngine::External`]).

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::files::{absolute_clean, os_error_text};

/// The engine's name, as the log shows a run of it.
pub const TOOL: &str = "icloud-notes-sync";
/// How long an external `vault-info` subprocess may take.
const VAULT_INFO_LIMIT: Duration = Duration::from_secs(10);

/// How `icloud-notes` invokes the sync engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEngine {
    /// Linked directly into this binary via `icloud_notes_sync`: zero
    /// subprocesses and zero JSON-pipe IPC.
    Builtin,
    /// An external executable (set via `$ICLOUD_NOTES_SYNC_BIN` in tests/QA).
    External(PathBuf),
}

impl SyncEngine {
    /// Short key identifying this engine choice for caches.
    pub fn key(&self) -> String {
        match self {
            SyncEngine::Builtin => "<builtin>".into(),
            SyncEngine::External(path) => path.display().to_string(),
        }
    }

    /// How `icloud notes status` describes the engine in text mode.
    pub fn display(&self) -> String {
        match self {
            SyncEngine::Builtin => "built-in".into(),
            SyncEngine::External(path) => path.display().to_string(),
        }
    }
}

fn executable(path: &Path) -> Option<PathBuf> {
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return None;
    };
    // SAFETY: `c_path` is a valid NUL-terminated path.
    (path.is_file() && unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } == 0).then(|| absolute_clean(path))
}

/// The engine to run: `$ICLOUD_NOTES_SYNC_BIN` when set (tests, QA; nothing
/// else is tried then, so pointing it at a nonexistent path simulates a
/// missing engine), otherwise [`SyncEngine::Builtin`].
pub fn sync_engine() -> Option<SyncEngine> {
    if let Some(named) = std::env::var_os("ICLOUD_NOTES_SYNC_BIN").filter(|v| !v.is_empty()) {
        return executable(Path::new(&named)).map(SyncEngine::External);
    }
    Some(SyncEngine::Builtin)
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
    /// Direct in-process conversion from `icloud_notes_sync`'s `VaultInfo`
    /// without JSON serialization or spawning a child process.
    pub fn from_sync(sync_info: icloud_notes_sync::cmd::vault_info::VaultInfo) -> VaultInfo {
        let last_sync = sync_info.last_sync.map(|sync| LastSync {
            last_run_ms: sync.last_run_ms,
            last_ok: sync.last_ok,
            last_ok_ms: sync.last_ok_ms,
            problem: sync
                .problem
                .filter(|p| !p.code.is_empty() || !p.message.is_empty())
                .map(|p| SyncProblem {
                    code: p.code,
                    message: p.message,
                }),
        });
        let mut info = VaultInfo {
            title_mode: if sync_info.title_mode == "filename" {
                "filename"
            } else {
                "in-body"
            }
            .into(),
            default_folder_dir: sync_info.default_folder_dir,
            tracked: HashSet::with_capacity(sync_info.notes.len()),
            read_only: HashMap::new(),
            base_files: HashMap::with_capacity(sync_info.notes.len()),
            last_sync,
        };
        let vault = sync_info.vault;
        for note in sync_info.notes {
            if note.file.is_empty() {
                continue;
            }
            if let Some(reason) = note.read_only_reason.filter(|r| !r.is_empty()) {
                info.read_only.insert(note.file.clone(), reason);
            }
            if !note.base_file.is_empty() {
                info.base_files
                    .insert(note.id, PathBuf::from(format!("{vault}/{}", note.base_file)));
            }
            info.tracked.insert(note.file);
        }
        info
    }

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

/// Reads `vault-info` for `vault`: directly in-process for [`SyncEngine::Builtin`],
/// or via `<tool> --quiet vault-info <vault>` for [`SyncEngine::External`].
pub fn vault_info(engine: &SyncEngine, vault: &Path) -> Option<VaultInfo> {
    match engine {
        SyncEngine::Builtin => icloud_notes_sync::cmd::vault_info::run_vault_info(vault)
            .ok()
            .map(VaultInfo::from_sync),
        SyncEngine::External(tool) => external_vault_info(tool, vault),
    }
}

fn external_vault_info(tool: &Path, vault: &Path) -> Option<VaultInfo> {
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

/// A started run of the engine: either an in-process worker thread or an
/// external child process.
#[derive(Debug)]
pub enum Running {
    InProcess {
        handle: thread::JoinHandle<Finished>,
        done: Arc<(Mutex<bool>, Condvar)>,
    },
    External {
        child: Child,
        /// The process itself, which outlives a reused pid: what [`Stopper`] signals.
        pidfd: Option<Arc<OwnedFd>>,
        stdout: thread::JoinHandle<Vec<u8>>,
        stderr: thread::JoinHandle<Vec<u8>>,
    },
}

/// What a run left: its exit code, its whole stdout (JSON, in the machine
/// modes every run uses) and its stderr (progress and warnings).
#[derive(Debug, Default)]
pub struct Finished {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Starts `<engine> <args>` in `vault` with the vault lock already held by this
/// process on `lock_fd`.
pub fn start(engine: &SyncEngine, args: &[String], vault: &Path, lock_fd: RawFd) -> io::Result<Running> {
    // Said as the Qt app's process runner says it, which the log shows.
    let child_setup = |what: &str, e: io::Error| {
        io::Error::new(
            e.kind(),
            format!("Child process set up failed: {what}: {}", os_error_text(&e)),
        )
    };
    std::fs::read_dir(vault).map_err(|e| child_setup("chdir", e))?;
    match engine {
        SyncEngine::Builtin => {
            let args = args.to_vec();
            let vault = vault.to_path_buf();
            let done = Arc::new((Mutex::new(false), Condvar::new()));
            let done_worker = done.clone();
            let handle = thread::Builder::new().name("icloud-notes-sync".into()).spawn(move || {
                let captured = icloud_notes_sync::cli::run_captured(&args, &vault, true);
                let (lock, cvar) = &*done_worker;
                *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
                cvar.notify_all();
                Finished {
                    exit_code: captured.exit_code,
                    stdout: captured.stdout,
                    stderr: captured.stderr,
                }
            })?;
            Ok(Running::InProcess { handle, done })
        }
        SyncEngine::External(tool) => {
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
                    if libc::fcntl(lock_fd, libc::F_SETFD, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let mut child = spawn_command(&mut command)?;
            let pid = child.id() as libc::pid_t;
            // SAFETY: `SYS_pidfd_open` opens a pidfd for the live child process.
            let raw_pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0 as libc::c_uint) };
            let pidfd = if raw_pidfd >= 0 {
                // SAFETY: `raw_pidfd` is a newly opened owned file descriptor.
                Some(Arc::new(unsafe { OwnedFd::from_raw_fd(raw_pidfd as RawFd) }))
            } else {
                None
            };
            Ok(Running::External {
                pidfd,
                stdout: drain(child.stdout.take()),
                stderr: drain(child.stderr.take()),
                child,
            })
        }
    }
}

/// Runs `<engine> <args>` in `vault` without the vault's lock, and waits for its
/// data (`args` ask for `--quiet`), also when it exits 1 with a result (a
/// `check` that found something); its error object when it failed, empty when
/// it gave none.
pub fn answer(engine: &SyncEngine, args: &[String], vault: &Path) -> Result<Map<String, Value>, Map<String, Value>> {
    let (ok, stdout, stderr) = match engine {
        SyncEngine::Builtin => {
            let run = icloud_notes_sync::cli::run_captured(args, vault, false);
            (run.exit_code == 0, run.stdout, run.stderr)
        }
        SyncEngine::External(tool) => {
            let mut command = Command::new(tool);
            command.args(args).current_dir(vault).stdin(Stdio::null());
            let output = command.output().map_err(|_| Map::new())?;
            (output.status.success(), output.stdout, output.stderr)
        }
    };
    let data = object(&stdout);
    if ok || !data.is_empty() {
        return Ok(data);
    }
    let error = icloud_session::output::error_line(&stderr);
    Err(error
        .and_then(|line| line.get("error")?.as_object().cloned())
        .unwrap_or_default())
}

impl Running {
    /// Waits for the run to end.
    pub fn wait(self) -> Finished {
        match self {
            Running::InProcess { handle, .. } => handle.join().unwrap_or(Finished {
                exit_code: -1,
                ..Default::default()
            }),
            Running::External {
                mut child,
                stdout,
                stderr,
                ..
            } => {
                let exit_code = child.wait().map_or(-1, exit_code);
                Finished {
                    exit_code,
                    stdout: stdout.join().unwrap_or_default(),
                    stderr: stderr.join().unwrap_or_default(),
                }
            }
        }
    }

    /// What stops the run from another thread than the one waiting for it.
    pub fn stopper(&self) -> Stopper {
        match self {
            Running::InProcess { done, .. } => Stopper::InProcess(done.clone()),
            Running::External { pidfd, .. } => Stopper::External(pidfd.clone()),
        }
    }
}

/// Stops a run that a thread of its own waits for: the window closing under
/// its own sync, with a save that waits for that sync.
#[derive(Debug, Clone)]
pub enum Stopper {
    InProcess(Arc<(Mutex<bool>, Condvar)>),
    External(Option<Arc<OwnedFd>>),
}

impl Stopper {
    /// Stops an external run via `pidfd` (returning once it has ended), or waits
    /// briefly for an in-process run to finish so a queued save on window close
    /// does not race with it.
    pub fn stop(&self) {
        match self {
            Stopper::InProcess(done) => {
                let (lock, cvar) = &**done;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = cvar.wait_timeout_while(guard, Duration::from_secs(2), |finished| !*finished);
            }
            Stopper::External(pidfd) => {
                let Some(pidfd) = pidfd else { return };
                let fd = pidfd.as_raw_fd();
                // SAFETY: `fd` is a valid pidfd owned by `pidfd`.
                let sent = unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        fd,
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0 as libc::c_uint,
                    )
                };
                if sent == 0 {
                    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
                    // SAFETY: `fd` is a valid pidfd and `info` is valid writable storage.
                    unsafe {
                        libc::waitid(
                            libc::P_PIDFD,
                            fd as libc::id_t,
                            info.as_mut_ptr(),
                            libc::WEXITED | libc::WNOWAIT,
                        );
                    }
                }
            }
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
