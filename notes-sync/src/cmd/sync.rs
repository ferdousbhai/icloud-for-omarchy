//! `sync`: push, then pull, in one process. The Notes app
//! (icloud-notes) syncs this way, pushing only what was committed: one run,
//! so one icloud-sessiond `Session()` call, one TLS connection and one vault
//! lock instead of two of each. Each half is exactly what `push` and `pull`
//! do on their own.
//!
//! The pull runs whatever the push did, except when the push found the
//! sign-in gone (every request would be refused the same way) or iCloud out
//! of reach (the pull would only fail again; the next sync retries both).
//! When the push refused a move because the note changed in iCloud since
//! the last pull, the push runs again after the pull has merged that change,
//! and its entries take the refused move's place in the push half (when it
//! fails, the first push's result stays, with its error: `push_again`).
//! Last, once per vault, notes an earlier version left out of order are put
//! right (`replica_order`).

use std::collections::HashSet;
use std::path::Path;

use super::errors::{EXIT_ERROR, EXIT_OK, Error};
use super::pull::{self, PullSummary};
use super::push::{self, LocalChange, PushOptions, PushResult};
use super::remote::{Connector, DefaultConnector, SharedConnector};
use super::replica_order;
use super::{NoticeLevel, SyncNotice, SyncProgress};
use crate::vault::base::read_base_copy;
use crate::vault::commits::Committed;
use crate::vault::gitlog::{self, Source};
use crate::vault::migrate::read_vault;
use crate::vault::state::CloneState;

/// What a sync did: the push's result or error, and the pull's (`None` when
/// it did not run; see the module docs).
#[derive(Debug)]
pub struct SyncOutcome {
    pub push: Result<PushResult, Error>,
    pub pull: Option<Result<PullSummary, Error>>,
    /// The error of the push run again after the pull (see the module
    /// docs), when it failed: the first push's result stays in `push`.
    pub push_again: Option<Error>,
}

impl SyncOutcome {
    /// The run's exit code: 0 when both halves worked, else 1. A push that
    /// had a change refused is a failure too. Which half failed, and why, is
    /// in each half's error `code`; a caller ranks those, not the number.
    pub fn exit_code(&self) -> u8 {
        let push_failed = match (&self.push, &self.push_again) {
            (Ok(_), Some(_)) | (Err(_), _) => true,
            (Ok(result), None) => !result.failures().is_empty(),
        };
        let pull_failed = matches!(self.pull, Some(Err(_)));
        if push_failed || pull_failed {
            EXIT_ERROR
        } else {
            EXIT_OK
        }
    }
}

/// Whether a failed push leaves the pull out: the pull would fail the same
/// way (the sign-in gone or refused, iCloud out of reach).
pub fn push_error_skips_pull(error: &Error) -> bool {
    matches!(
        error,
        Error::SignInRequired | Error::CloudKit(crate::cloudkit::CkError::SessionRejected { .. })
    ) || error.is_network()
}

/// `sync`.
pub fn run_sync(
    target_dir: &Path,
    progress: &mut dyn SyncProgress,
    on_status: &mut dyn FnMut(&str),
    options: &PushOptions,
) -> SyncOutcome {
    run_sync_with(&DefaultConnector, target_dir, progress, on_status, options)
}

/// `sync` over an explicit connector, which it connects once for both
/// halves. `options` are the push half's (never a dry run).
pub fn run_sync_with(
    connector: &dyn Connector,
    target_dir: &Path,
    progress: &mut dyn SyncProgress,
    on_status: &mut dyn FnMut(&str),
    options: &PushOptions,
) -> SyncOutcome {
    let shared = SharedConnector::new(connector);
    let options = PushOptions {
        dry_run: false,
        ..*options
    };
    let mut push = run_push_with(&shared, target_dir, on_status, &options);
    let pull = match &push {
        Err(error) if push_error_skips_pull(error) => None,
        _ => Some(run_pull_with(&shared, target_dir, progress, on_status)),
    };
    // A move the push refused because the note changed in iCloud since the
    // last pull: the pull has merged that change into the moved file and
    // brought the note's change tag up to date, so the move goes now rather
    // than a sync later. A plain push keeps the refusal.
    let mut push_again = None;
    if let (Ok(first), Some(Ok(_))) = (&mut push, &pull)
        && first.entries.iter().any(|e| is_move_changed_remotely(&e.entry))
    {
        match run_push_with(&shared, target_dir, on_status, &options) {
            Ok(second) => {
                first.entries.retain(|e| !is_move_changed_remotely(&e.entry));
                // What the first push already said (a change refused both
                // times) is listed once.
                for entry in second.entries {
                    if !first.entries.contains(&entry) {
                        first.entries.push(entry);
                    }
                }
                first.pushed = Some(first.pushed.unwrap_or(0) + second.pushed.unwrap_or(0));
                first.unchanged = second.unchanged;
                for notice in second.notices {
                    if !first.notices.contains(&notice) {
                        first.notices.push(notice);
                    }
                }
            }
            // What the first push did stays reported, with the error.
            Err(error) => push_again = Some(error),
        }
    }
    if let (Ok(push), Some(Ok(_)), None) = (&mut push, &pull, &push_again) {
        // Not what the sync was for: it stands, and the next one tries again.
        match replica_order::repair(&shared, target_dir) {
            Ok(0) => {}
            Ok(notes) => {
                let noun = if notes == 1 { "note" } else { "notes" };
                push.notices.push(SyncNotice {
                    level: NoticeLevel::Info,
                    message: format!(
                        "Repaired {notes} {noun} that could stop Notes syncing on an iPhone, iPad or Mac; the text is unchanged"
                    ),
                });
            }
            Err(error) => icloud_app::cli::warning(&error.to_string()),
        }
    }
    SyncOutcome { push, pull, push_again }
}

/// `push`, and what follows from it here: what went through is no longer
/// waiting, and the history has it.
pub fn run_push_with(
    connector: &dyn Connector,
    target_dir: &Path,
    on_status: &mut dyn FnMut(&str),
    options: &PushOptions,
) -> Result<PushResult, Error> {
    let pushed = push::run_push_with(connector, target_dir, on_status, options);
    if !options.dry_run {
        // Pushed without a commit (the engine run by itself), it was still
        // changed here.
        let source = (!options.committed).then_some(Source::Here);
        catch_up(target_dir, &HashSet::new(), source);
    }
    pushed
}

/// `pull`, with what is committed here and not sent yet still committed
/// after it, whatever it merged into it, and iCloud's changes in the history.
pub fn run_pull_with(
    connector: &dyn Connector,
    target_dir: &Path,
    progress: &mut dyn SyncProgress,
    on_status: &mut dyn FnMut(&str),
) -> Result<PullSummary, Error> {
    let committed = Committed::read(target_dir)?;
    let mut held: Vec<LocalChange> = Vec::new();
    if !committed.changes.is_empty()
        && let Ok(here) = push::local_changes(target_dir)
    {
        held.extend(here.changes.into_iter().filter(|c| committed.holds(&c.key, &c.version)));
    }
    let pulled = pull::run_pull_with(connector, target_dir, progress, on_status);
    // Only what the pull wrote itself: a note being typed in meanwhile waits
    // for its own commit.
    let mut rewritten = HashSet::new();
    if let Ok(summary) = &pulled {
        for change in &summary.changes {
            let was = change.previous_file.as_ref().unwrap_or(&change.file);
            rewritten.extend(held.iter().filter(|c| c.file == *was).map(|c| c.key.clone()));
        }
    }
    catch_up(target_dir, &rewritten, Some(Source::ICloud));
    pulled
}

/// Brings what is committed, and the history, up to what a run did. Neither
/// fails the run: what it did is done, and the next one makes up for this.
pub fn catch_up(target_dir: &Path, rewritten: &HashSet<String>, source: Option<Source>) {
    let caught_up = read_vault(target_dir).and_then(|state| {
        settle(target_dir, &state, rewritten)?;
        source.map_or(Ok(()), |source| gitlog::follow(target_dir, &state, source))
    });
    if let Err(e) = caught_up
        && !matches!(e, Error::NotClonedDirectory { .. })
    {
        icloud_app::cli::warning(&e.to_string());
    }
}

/// What still waits to be sent: not what iCloud has now; and the changes
/// `rewritten` (by key) as the run left them.
fn settle(target_dir: &Path, state: &CloneState, rewritten: &HashSet<String>) -> Result<(), Error> {
    let mut committed = Committed::read(target_dir)?;
    if committed.changes.is_empty() {
        return Ok(());
    }
    let here = push::local_changes(target_dir)?;
    if here.unfinished_pull {
        return Ok(());
    }
    committed.changes.retain(|key, version| {
        let Some(change) = here.changes.iter().find(|c| c.key == *key) else {
            return false;
        };
        if rewritten.contains(key) {
            *version = change.version.clone();
            return true;
        }
        // Sent, and changed again since.
        let sent = version.text.is_some()
            && state.notes.get(key).is_some_and(|note| note.file == version.file)
            && read_base_copy(target_dir, key).is_ok_and(|base| base == version.text);
        !sent
    });
    committed.write(target_dir)
}

/// A move refused as changed remotely since the last pull.
fn is_move_changed_remotely(entry: &super::plan::PlanEntry) -> bool {
    entry.kind == super::plan::PlanEntryKind::Move
        && entry.reason.as_deref() == Some(super::plan::Refusal::MoveChangedRemotely.reason().as_str())
}
