//! What was committed here and iCloud does not have yet
//! (`<state dir>/committed.json`).
//!
//! Nothing goes to iCloud on its own: `commit` marks a change, as it is
//! then, and the next sync sends what is marked. A file changed again after
//! its commit no longer is what was committed, so it waits for another one.

use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use super::local::write_atomic;
use super::state::{STATE_DIR_NAME, state_dir};
use crate::cmd::errors::Error;

const FILE_NAME: &str = "committed.json";
const LOCK_NAME: &str = "commit.lock";
/// How long a commit waits for a sync to end, and a sync for a commit.
const LOCK_WAIT: Duration = Duration::from_secs(150);

/// What a change leaves: where the note (or folder) is, and what it says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub file: String,
    /// The note's body; `None` for one that is gone, and for a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The title its frontmatter asks for (a filename-as-title vault).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Committed {
    /// When the last commit was made (ms since the epoch).
    pub at: i64,
    /// By the change's key (`cmd::push::LocalChange::key`).
    pub changes: IndexMap<String, Version>,
}

impl Committed {
    /// Nothing where there is no record. One that cannot be read is an error:
    /// what it held would silently stop being sent.
    pub fn read(target_dir: &Path) -> Result<Committed, Error> {
        let path = state_dir(target_dir).join(FILE_NAME);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Committed::default()),
            Err(e) => return Err(e.into()),
        };
        serde_json::from_slice(&bytes).map_err(|e| {
            Error::CorruptStateFile(format!(
                "{} is damaged ({e}); delete it, then commit the notes again",
                path.display()
            ))
        })
    }

    pub fn write(&self, target_dir: &Path) -> Result<(), Error> {
        let path = state_dir(target_dir).join(FILE_NAME);
        if self.changes.is_empty() {
            return super::attachments::safe_unlink(&path);
        }
        let bytes = serde_json::to_vec(self).map_err(|e| Error::Internal(e.to_string()))?;
        Ok(write_atomic(&path, &bytes, false)?)
    }

    pub fn holds(&self, key: &str, version: &Version) -> bool {
        self.changes.get(key) == Some(version)
    }
}

/// Held by a commit, and by a run that pushes or pulls: the vault's own lock
/// is the Notes window's for as long as it is open, and a commit is made
/// beside it.
pub struct CommitLock {
    /// None in a vault with nothing cloned into it, or still to be migrated:
    /// there is nothing to commit in it.
    _file: Option<File>,
}

pub fn lock(target_dir: &Path) -> Result<CommitLock, Error> {
    let dir = target_dir.join(STATE_DIR_NAME);
    if !dir.is_dir() {
        return Ok(CommitLock { _file: None });
    }
    let path = dir.join(LOCK_NAME);
    let failed = |e: std::io::Error| Error::VaultLock {
        path: path.display().to_string(),
        reason: e.to_string(),
    };
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(failed)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(CommitLock { _file: Some(file) }),
            Err(std::fs::TryLockError::Error(e)) => return Err(failed(e)),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() >= LOCK_WAIT => {
                return Err(Error::VaultBusy {
                    holder: "A sync".into(),
                    app: false,
                });
            }
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
