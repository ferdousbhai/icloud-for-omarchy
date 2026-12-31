//! `commit`: marks changes made here for iCloud, with the reason for them.
//! It talks to nobody: the next sync sends what is committed, as it was
//! committed (`vault::commits`), and the vault's history keeps the commit
//! (`vault::gitlog`).
//!
//! The vault's lock is not taken, so a commit can be made while the Notes
//! window, which holds it, is open; the window then sends it.

use std::path::Path;

use serde::Serialize;

use super::plan::{PlanEntry, PlanEntryKind};
use super::push::{LocalChange, LocalChanges, is_in_dir, local_changes, too_many_deletions, too_many_notice};
use super::{Error, SyncNotice, check};
use crate::vault::commits::{self, Committed};
use crate::vault::gitlog;
use crate::vault::local::vault_path;
use crate::vault::migrate::read_vault;
use crate::vault::rt::now_ms;

#[derive(Debug, Clone, Default)]
pub struct CommitOptions {
    /// Why; without it the commit says what changed.
    pub message: Option<String>,
    /// The notes and folders to commit, from the vault's root ("." is the
    /// vault itself); everything when there is none.
    pub files: Vec<String>,
    /// Commit even when most of the notes would be deleted.
    pub allow_deletes: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitResult {
    pub message: String,
    pub committed: Vec<LocalChange>,
    /// What cannot go to iCloud as it is, with why.
    pub refused: Vec<PlanEntry>,
    /// What was left out, and stays here.
    pub uncommitted: Vec<LocalChange>,
    /// Everything committed that iCloud does not have yet.
    pub unsent: Vec<LocalChange>,
    pub notices: Vec<SyncNotice>,
}

/// `commit`.
pub fn run_commit(target_dir: &Path, options: &CommitOptions) -> Result<CommitResult, Error> {
    let state = read_vault(target_dir)?;
    let _lock = commits::lock(target_dir)?;
    let mut held = Committed::read(target_dir)?;
    let LocalChanges {
        changes,
        refused,
        mut notices,
        own,
        ..
    } = local_changes(target_dir)?;
    let paths: Vec<String> = options.files.iter().map(|f| vault_path(target_dir, f)).collect();
    let asked = |change: &LocalChange| paths.is_empty() || paths.iter().any(|p| change.touches(p));
    // A renamed folder goes with all that was in it.
    let renamed: Vec<String> = changes
        .iter()
        .filter(|c| c.kind == PlanEntryKind::RenameFolder)
        .filter(|rename| changes.iter().any(|c| asked(c) && c.touches(&rename.file)))
        .map(|rename| rename.file.clone())
        .collect();
    let (committed, uncommitted): (Vec<LocalChange>, Vec<LocalChange>) = changes
        .iter()
        .filter(|c| !held.holds(&c.key, &c.version))
        .cloned()
        .partition(|c| asked(c) || renamed.iter().any(|dir| c.touches(dir)));
    let mut refused: Vec<PlanEntry> = refused
        .into_iter()
        .filter(|e| paths.is_empty() || paths.iter().any(|p| is_in_dir(&e.file, p)))
        .collect();
    // Committed all the same: the history keeps it, and it goes once it is
    // put right.
    refused.extend(check::refusals(target_dir, &committed)?);

    let deletions = committed.iter().filter(|c| c.kind == PlanEntryKind::Delete).count();
    if !options.allow_deletes && too_many_deletions(deletions, own) {
        let total = state.notes.len();
        if !options.dry_run {
            return Err(Error::TooManyDeletions { deletions, total });
        }
        notices.push(too_many_notice(deletions, total, "commit"));
    }
    // Committed before under a name that is gone again (a note renamed, or
    // thrown away, before iCloud got it).
    let gone: Vec<String> = held
        .changes
        .iter()
        .filter(|(key, version)| {
            !changes.iter().any(|c| c.key == **key && c.version.file == version.file)
                && !state.notes.values().any(|n| n.file == version.file)
                && version.text.is_some()
        })
        .map(|(_, version)| version.file.clone())
        .collect();
    let message = match options.message.as_deref().map(str::trim) {
        Some(message) if !message.is_empty() => message.to_owned(),
        _ if committed.is_empty() => format!("Delete {}", gone.join(", ")),
        _ => gitlog::describe(&committed),
    };
    if !options.dry_run && !(committed.is_empty() && gone.is_empty()) {
        let now = now_ms();
        if let Err(e) = gitlog::record(target_dir, &state, &committed, &gone, &message, now) {
            icloud_app::cli::warning(&e.to_string());
        }
        held.at = now;
        held.changes.retain(|key, _| changes.iter().any(|c| c.key == *key));
        for change in &committed {
            held.changes.insert(change.key.clone(), change.version.clone());
        }
        held.write(target_dir)?;
    }
    let unsent = changes.into_iter().filter(|c| held.holds(&c.key, &c.version)).collect();
    Ok(CommitResult {
        message,
        committed,
        refused,
        uncommitted,
        unsent,
        notices,
    })
}

/// What changed here and is not committed.
pub fn uncommitted(target_dir: &Path) -> Result<Vec<LocalChange>, Error> {
    let held = Committed::read(target_dir)?;
    let mut changes = local_changes(target_dir)?.changes;
    changes.retain(|c| !held.holds(&c.key, &c.version));
    Ok(changes)
}

/// When `<target_dir>/.git` is a working-tree Git repository, automatically adopt
/// any note changes that have already been committed in Git (clean in `git status`)
/// into `Committed` using the latest Git commit subject, so plain `git commit -m "WHY"`
/// drives iCloud Notes sync without a separate `icloud notes commit` step.
pub fn adopt_git_commits(target_dir: &Path) {
    if !target_dir.join(".git").is_dir() {
        return;
    }
    let Ok(pending) = uncommitted(target_dir) else {
        return;
    };
    if pending.is_empty() {
        return;
    }
    let run_git = |args: &[&str]| -> Option<Vec<u8>> {
        let mut cmd = std::process::Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(k);
            }
        }
        let out = cmd
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("LC_ALL", "C.UTF-8")
            .arg("-C")
            .arg(target_dir)
            .args(args)
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)
    };
    // Verify HEAD exists (has at least one commit).
    if run_git(&["rev-parse", "--verify", "--quiet", "HEAD"]).is_none() {
        return;
    }
    let Some(status_bytes) = run_git(&["status", "--porcelain", "-z"]) else {
        return;
    };
    let mut dirty = std::collections::HashSet::new();
    let mut fields = status_bytes.split(|&b| b == 0).filter(|s| !s.is_empty());
    while let Some(entry) = fields.next() {
        if entry.len() < 4 {
            continue;
        }
        let xy = &entry[..2];
        let path = String::from_utf8_lossy(&entry[3..]).into_owned();
        dirty.insert(path);
        if (xy[0] == b'R' || xy[0] == b'C' || xy[1] == b'R' || xy[1] == b'C')
            && let Some(orig) = fields.next()
        {
            dirty.insert(String::from_utf8_lossy(orig).into_owned());
        }
    }
    let mut ready_files = Vec::new();
    for change in &pending {
        let file_clean = !dirty.contains(&change.file)
            && !dirty
                .iter()
                .any(|d| d.ends_with('/') && change.file.starts_with(d.as_str()));
        let prev_clean = change.previous_file.as_ref().is_none_or(|p| !dirty.contains(p));
        if file_clean && prev_clean {
            ready_files.push(change.file.clone());
        }
    }
    if ready_files.is_empty() {
        return;
    }
    let message = run_git(&["log", "-1", "--format=%s"])
        .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
        .filter(|s| !s.is_empty());
    let _ = run_commit(
        target_dir,
        &CommitOptions {
            message,
            files: ready_files,
            allow_deletes: false,
            dry_run: false,
        },
    );
}
