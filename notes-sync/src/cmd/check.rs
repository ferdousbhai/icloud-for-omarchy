//! `check`: what in the changes made here Apple Notes can't hold, before
//! anything is committed. It only reads the vault, and talks to nobody.
//!
//! What iCloud has already is as Apple Notes wrote it, so only changes are
//! read: those waiting for a commit, and those committed and not sent yet.

use std::path::Path;

use serde::Serialize;

use super::plan::{PlanEntry, PlanEntryKind, Refusal};
use super::push::{LocalChange, LocalChanges, is_in_dir, local_changes};
use super::{Error, SyncNotice};
use crate::md::check::{self, Problem};
use crate::vault::base::read_base_copy;
use crate::vault::local::vault_path;
use crate::vault::migrate::read_vault;
use crate::vault::state::CloneState;

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    /// How many changes were read.
    pub checked: usize,
    pub problems: Vec<NoteProblem>,
    pub notices: Vec<SyncNotice>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NoteProblem {
    pub file: String,
    #[serde(flatten)]
    pub problem: Problem,
}

/// `check`, of the changes to `files` (as `commit` takes them).
pub fn run_check(target_dir: &Path, files: &[String]) -> Result<CheckResult, Error> {
    let state = read_vault(target_dir)?;
    let paths: Vec<String> = files.iter().map(|f| vault_path(target_dir, f)).collect();
    let LocalChanges {
        changes,
        refused,
        notices,
        ..
    } = local_changes(target_dir)?;
    let asked = |file: &str| paths.is_empty() || paths.iter().any(|p| p.is_empty() || is_in_dir(file, p));
    let refused: Vec<PlanEntry> = refused.into_iter().filter(|e| asked(&e.file)).collect();
    let changes: Vec<LocalChange> = changes
        .into_iter()
        .filter(|c| c.version.text.is_some() && asked(&c.file))
        .collect();
    let checked = refused.len() + changes.len();
    let mut problems: Vec<NoteProblem> = refused
        .into_iter()
        .map(|entry| NoteProblem {
            file: entry.file,
            problem: Problem::of_the_note(entry.reason.unwrap_or_default()),
        })
        .collect();
    for change in changes {
        problems.extend(
            problems_of(target_dir, &state, &change)?
                .into_iter()
                .map(|problem| NoteProblem {
                    file: change.file.clone(),
                    problem,
                }),
        );
    }
    problems.sort_by(|a, b| (&a.file, a.problem.line).cmp(&(&b.file, b.problem.line)));
    Ok(CheckResult {
        checked,
        problems,
        notices,
    })
}

/// What Apple Notes can't hold of the note `change` leaves: nothing when only
/// its name or place changed.
fn problems_of(target_dir: &Path, state: &CloneState, change: &LocalChange) -> Result<Vec<Problem>, Error> {
    let Some(text) = &change.version.text else {
        return Ok(Vec::new());
    };
    if change.kind != PlanEntryKind::Create && read_base_copy(target_dir, &change.key)?.as_ref() == Some(text) {
        return Ok(Vec::new());
    }
    let own = |table: &crate::vault::state::TableAttachmentEntry| table.note_record_name == change.key;
    let tables = state.table_attachments.iter().flatten().filter(|(_, t)| own(t)).count();
    Ok(check::check(text, tables))
}

/// The changes of `changes` a push will refuse for their Markdown, in its
/// words.
pub(super) fn refusals(
    target_dir: &Path,
    state: &CloneState,
    changes: &[LocalChange],
) -> Result<Vec<PlanEntry>, Error> {
    let mut refused = Vec::new();
    for change in changes {
        let problems = problems_of(target_dir, state, change)?;
        if !problems.is_empty() {
            let reason = check::summary(&problems);
            let mut entry = PlanEntry::refused(change.kind, &change.file, Refusal::CreateMarkdown { reason });
            entry.previous_file.clone_from(&change.previous_file);
            refused.push(entry);
        }
    }
    Ok(refused)
}
