//! The vault's history: a bare git repository in the state directory
//! (`<state dir>/history.git`), one file per note, holding its text without
//! the ID block.
//!
//! It has no working tree on purpose. With one, a `git checkout` or a
//! `git stash` would change the notes themselves, and the next commit would
//! send that to iCloud.
//!
//! Two kinds of commit are made, told apart by their author: what was
//! committed on this computer ([`record`]), and what a sync found different
//! in iCloud ([`follow`]). The second compares the repository with the
//! last-synced copies, so it makes up for a run that was killed before it.
//!
//! Only `git` writes here, through `git fast-import`: no index, no hooks, and
//! none of the user's own git configuration. A vault works without it.

use std::collections::{BTreeMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use indexmap::IndexMap;

use super::base::read_base_copy;
use super::commits::Committed;
use super::history::{VersionSnapshot, history_dir, json_file_names, read_json_file};
use super::rt::now_ms;
use super::state::{BASE_DIR_NAME, CloneState, TitleMode, state_dir, state_subdir};
use crate::cloudkit::{CloudKitRecord, FieldValue};
use crate::cmd::errors::Error;
use crate::cmd::push::LocalChange;
use crate::doc::decode::{ClassifyOptions, NoteDecodeResult, classify_note_record};

const DIR_NAME: &str = "history.git";
const BRANCH: &str = "refs/heads/main";
/// Pack and loose-object thresholds matching git's `gc.auto` defaults (50 packs
/// or ~6700 loose objects, approximated by 27 files in the single `objects/17`
/// fan-out bucket). Checking these in Rust lets commits avoid spawning `git gc`
/// on the synchronous critical path and lets syncs skip `git gc` until needed.
const GC_AUTO_PACKS: usize = 50;
const GC_AUTO_BUCKET_17: usize = 27;

pub fn path(target_dir: &Path) -> PathBuf {
    state_dir(target_dir).join(DIR_NAME)
}

/// Where a change was made: a commit's author.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Author {
    Here,
    ICloud,
    /// A version kept from before this history: where it was made is not known.
    Saved,
}

impl Author {
    fn ident(self) -> &'static str {
        match self {
            Author::Here => "this computer <this-computer@localhost>",
            Author::ICloud => "iCloud <icloud@localhost>",
            Author::Saved => "saved version <saved-version@localhost>",
        }
    }

    fn name_email(self) -> (&'static str, &'static str) {
        match self {
            Author::Here => ("this computer", "this-computer@localhost"),
            Author::ICloud => ("iCloud", "icloud@localhost"),
            Author::Saved => ("saved version", "saved-version@localhost"),
        }
    }
}

/// When `<target_dir>/.git` is a real working-tree Git repository, `paths` are
/// committed there (`--no-verify`) instead of in `.icloud-notes/history.git`.
/// Those it cannot take (gone and never tracked, or ignored) are left out.
fn commit_worktree_git(target_dir: &Path, author: Author, message: &str, paths: &[String]) -> Result<(), Error> {
    if paths.is_empty() {
        return Ok(());
    }
    let make_cmd = || {
        let mut cmd = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(name);
            }
        }
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            // a note's name is a name, whatever is in it
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("LC_ALL", "C.UTF-8")
            .arg("-C")
            .arg(target_dir);
        cmd
    };
    let mut list = make_cmd();
    list.args(["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--"])
        .args(paths);
    let listed = String::from_utf8_lossy(&run(list, b"")?.stdout).into_owned();
    let known: Vec<&str> = listed.split('\0').filter(|p| !p.is_empty()).collect();
    if known.is_empty() {
        return Ok(());
    }
    let mut add = make_cmd();
    add.args(["add", "-A", "--"]).args(known);
    run(add, b"")?;
    let mut diff = make_cmd();
    diff.args(["diff", "--cached", "--name-only"]);
    if run(diff, b"")?.stdout.is_empty() {
        return Ok(());
    }
    let (name, email) = author.name_email();
    let mut commit = make_cmd();
    commit
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .env("ICLOUD_NOTES_FROM_SYNC", "1")
        .args(["commit", "--quiet", "--no-verify", "-m", message]);
    run(commit, b"")?;
    if target_dir.join(".git-bundles").is_dir() {
        let host = Command::new("uname")
            .arg("-n")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "host".into());
        let short_host = host.split('.').next().unwrap_or(&host);
        let tmp = target_dir.join(format!(".git-bundles/.~tmp-{short_host}-{}.bundle", std::process::id()));
        let dst = target_dir.join(format!(".git-bundles/{short_host}.bundle"));
        let mut bundle = make_cmd();
        bundle.args(["bundle", "create"]).arg(&tmp).args(["--all", "--quiet"]);
        let bundled = run(bundle, b"").and_then(|_| Ok(std::fs::rename(&tmp, &dst)?));
        if bundled.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        bundled?;
    }
    Ok(())
}

struct Entry {
    author: Author,
    at_ms: i64,
    message: String,
    /// Each file's text, or `None` for one that is gone.
    files: BTreeMap<String, Option<String>>,
}

fn failed(what: &str, why: impl std::fmt::Display) -> Error {
    Error::Internal(format!("the notes' history could not be {what}: {why}"))
}

fn git(dir: &Path) -> Command {
    let mut git = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            git.env_remove(name);
        }
    }
    git.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("LC_ALL", "C.UTF-8")
        .arg("--git-dir")
        .arg(dir)
        .stdin(Stdio::null());
    git
}

/// Runs `git`, with `input` on its stdin.
fn run(mut git: Command, input: &[u8]) -> Result<Output, Error> {
    let mut child = git
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed("written", format_args!("git: {e}")))?;
    let mut stdin = child.stdin.take().expect("piped above");
    // Written beside the read: git answers while it is still being asked.
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            let _ = stdin.write_all(input); // a git that stopped reading says why
        });
        child.wait_with_output()
    })?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(failed("written", String::from_utf8_lossy(&output.stderr).trim()))
    }
}

/// The date `git fast-import` takes: seconds, and the offset here then.
fn date(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let offset =
        jiff::Timestamp::from_second(secs).map_or(0, |at| jiff::tz::TimeZone::system().to_offset(at).seconds());
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.abs() / 60;
    format!("{secs} {sign}{:02}{:02}", minutes / 60, minutes % 60)
}

fn quoted(path: &str) -> String {
    format!(
        "\"{}\"",
        path.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
    )
}

struct Log {
    dir: PathBuf,
    /// It has no commit yet.
    new: bool,
}

impl Log {
    fn open(target_dir: &Path) -> Result<Log, Error> {
        let dir = path(target_dir);
        let mut branch = git(&dir);
        branch.args(["rev-parse", "--verify", "--quiet", BRANCH]);
        let new = !dir.join("HEAD").exists() || run(branch, b"").is_err();
        if new {
            let mut init = git(&dir);
            init.args(["init", "--quiet", "--bare", "--template=", "--initial-branch=main"]);
            run(init, b"")?;
            std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        }
        Ok(Log { dir, new })
    }

    /// Every file of the last commit, with its blob's name.
    fn files(&self) -> Result<BTreeMap<String, String>, Error> {
        let mut list = git(&self.dir);
        list.args(["ls-tree", "-r", "-z", BRANCH]);
        let listed = String::from_utf8_lossy(&run(list, b"")?.stdout).into_owned();
        Ok(listed
            .split('\0')
            .filter_map(|line| {
                let (about, path) = line.split_once('\t')?;
                Some((path.to_owned(), about.rsplit(' ').next()?.to_owned()))
            })
            .collect())
    }

    /// The blob names the files `paths` would have.
    fn blobs(&self, paths: &[PathBuf]) -> Result<Vec<String>, Error> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path.as_os_str().as_encoded_bytes());
            input.push(b'\n');
        }
        let mut hash = git(&self.dir);
        hash.args(["hash-object", "--no-filters", "--stdin-paths"]);
        let names = String::from_utf8_lossy(&run(hash, &input)?.stdout)
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if names.len() == paths.len() {
            Ok(names)
        } else {
            Err(failed("read", "git answered for fewer notes than it was asked about"))
        }
    }

    /// Adds `entries`, all or none.
    fn add(&mut self, entries: &[Entry]) -> Result<(), Error> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut stream: Vec<u8> = Vec::new();
        let data = |stream: &mut Vec<u8>, text: &str| {
            stream.extend_from_slice(format!("data {}\n{text}\n", text.len()).as_bytes());
        };
        let now = date(now_ms());
        for (n, entry) in entries.iter().enumerate() {
            let who = entry.author.ident();
            let header = format!(
                "commit {BRANCH}\nauthor {who} {}\ncommitter {who} {now}\n",
                date(entry.at_ms)
            );
            stream.extend_from_slice(header.as_bytes());
            data(&mut stream, &entry.message);
            if n == 0 && !self.new {
                stream.extend_from_slice(format!("from {BRANCH}^0\n").as_bytes());
            }
            // What is gone first: a note may take a name another one leaves.
            for (path, _) in entry.files.iter().filter(|(_, text)| text.is_none()) {
                stream.extend_from_slice(format!("D {}\n", quoted(path)).as_bytes());
            }
            for (path, text) in &entry.files {
                if let Some(text) = text {
                    stream.extend_from_slice(format!("M 100644 inline {}\n", quoted(path)).as_bytes());
                    data(&mut stream, text);
                }
            }
        }
        let mut import = git(&self.dir);
        import.args(["fast-import", "--quiet", "--date-format=raw"]);
        // Nobody else writes here (`commits::lock`): one found is a killed run's.
        let _ = std::fs::remove_file(self.dir.join(format!("{BRANCH}.lock")));
        run(import, &stream)?;
        self.new = false;
        Ok(())
    }
}

fn needs_gc(dir: &Path) -> bool {
    if let Ok(entries) = std::fs::read_dir(dir.join("objects/pack")) {
        let packs = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".pack"))
            .take(GC_AUTO_PACKS)
            .count();
        if packs >= GC_AUTO_PACKS {
            return true;
        }
    }
    if let Ok(entries) = std::fs::read_dir(dir.join("objects/17"))
        && entries.take(GC_AUTO_BUCKET_17).count() >= GC_AUTO_BUCKET_17
    {
        return true;
    }
    false
}

/// Packs loose objects / coalesces packs once the bare history repo reaches
/// git's auto-gc threshold; runs only off the synchronous commit critical path.
fn gc_if_needed(dir: &Path) {
    if !needs_gc(dir) {
        return;
    }
    let mut gc = git(dir);
    gc.args(["-c", "gc.autoDetach=false", "gc", "--auto", "--quiet"]);
    let _ = run(gc, b"");
}

/// What a change did, in a word and a path: a commit's message when nobody
/// gave one.
pub fn describe(changes: &[LocalChange]) -> String {
    use crate::cmd::plan::PlanEntryKind as Kind;
    match changes {
        [change] => {
            let file = &change.file;
            match (change.kind, &change.previous_file) {
                (Kind::Create, _) => format!("Add {file}"),
                (Kind::CreateFolder, _) => format!("Add folder {file}"),
                (Kind::Delete, _) => format!("Delete {file}"),
                (Kind::DeleteFolder, _) => format!("Delete folder {file}"),
                (Kind::RenameFolder, Some(from)) => format!("Rename folder {from} to {file}"),
                (_, Some(from)) => format!("Move {from} to {file}"),
                _ => format!("Edit {file}"),
            }
        }
        // A folder's own change says it all: its notes went with it.
        _ => match changes
            .iter()
            .find(|c| matches!(c.kind, Kind::DeleteFolder | Kind::RenameFolder))
        {
            Some(folder)
                if changes
                    .iter()
                    .all(|c| c.touches(folder.previous_file.as_ref().unwrap_or(&folder.file))) =>
            {
                describe(std::slice::from_ref(folder))
            }
            _ => format!("Change {} notes", changes.len()),
        },
    }
}

/// One commit of `changes`, made on this computer at `at_ms`. `gone` are
/// files of earlier commits that iCloud never got, and that are not where
/// they were.
pub fn record(
    target_dir: &Path,
    state: &CloneState,
    changes: &[LocalChange],
    gone: &[String],
    message: &str,
    at_ms: i64,
) -> Result<(), Error> {
    if target_dir.join(".git").is_dir() {
        let mut paths: Vec<String> = gone.to_vec();
        for c in changes.iter().filter(|c| !c.is_folder()) {
            if let Some(from) = &c.previous_file {
                paths.push(from.clone());
            }
            paths.push(c.file.clone());
        }
        paths.sort();
        paths.dedup();
        return commit_worktree_git(target_dir, Author::Here, message, &paths);
    }
    let mut log = Log::open(target_dir)?;
    if log.new {
        start(&mut log, target_dir, state)?;
    }
    let mut files: BTreeMap<String, Option<String>> = gone.iter().map(|file| (file.clone(), None)).collect();
    // A folder is no file here: what was in it is named itself.
    for change in changes.iter().filter(|c| !c.is_folder()) {
        if let Some(from) = &change.previous_file {
            files.entry(from.clone()).or_insert(None);
        }
        files.insert(change.file.clone(), change.version.text.clone());
    }
    log.add(&[Entry {
        author: Author::Here,
        at_ms,
        message: message.to_owned(),
        files,
    }])
}

/// Where a change that [`follow`] finds was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Pushed from here without a commit (the engine run by itself).
    Here,
    ICloud,
}

/// Brings the history up to the last-synced copies: a commit for each note
/// they differ in, dated when it was changed. What is committed here and not
/// sent yet is ahead of them, and is left alone.
pub fn follow(target_dir: &Path, state: &CloneState, source: Source) -> Result<(), Error> {
    if target_dir.join(".git").is_dir() {
        let author = match source {
            Source::Here => Author::Here,
            Source::ICloud => Author::ICloud,
        };
        let unsent = Committed::read(target_dir)?;
        let mut paths: Vec<String> = state
            .notes
            .iter()
            .filter(|(rn, _)| !unsent.changes.contains_key(*rn))
            .map(|(_, e)| e.file.clone())
            .collect();
        paths.sort();
        paths.dedup();
        let msg = match source {
            Source::ICloud => "Sync notes from iCloud",
            Source::Here => "Sync local notes",
        };
        return commit_worktree_git(target_dir, author, msg, &paths);
    }
    let mut log = Log::open(target_dir)?;
    if log.new {
        return start(&mut log, target_dir, state);
    }
    let unsent = Committed::read(target_dir)?;
    let mut recorded = log.files()?;
    let mut notes = Vec::new();
    for (record_name, entry) in &state.notes {
        if let Some(version) = unsent.changes.get(record_name) {
            recorded.remove(&version.file);
            recorded.remove(&entry.file);
        } else {
            notes.push((record_name, entry));
        }
    }
    for version in unsent.changes.values() {
        recorded.remove(&version.file);
    }
    let base = state_subdir(target_dir, BASE_DIR_NAME);
    notes.retain(|(record_name, _)| base.join(format!("{record_name}.md")).is_file());
    let paths: Vec<PathBuf> = notes.iter().map(|(rn, _)| base.join(format!("{rn}.md"))).collect();
    let blobs = log.blobs(&paths)?;

    let mut changed = Vec::new();
    for ((record_name, entry), blob) in notes.into_iter().zip(blobs) {
        match recorded.remove(&entry.file) {
            Some(known) if known == blob => {}
            known => changed.push((record_name, entry, blob, known.is_some())),
        }
    }
    // Left over: files no tracked note is at any more. One whose text a note
    // now has elsewhere moved there.
    let author = match source {
        Source::Here => Author::Here,
        Source::ICloud => Author::ICloud,
    };
    let mut entries = Vec::new();
    for (record_name, entry, blob, known) in changed {
        let Some(text) = read_base_copy(target_dir, record_name)? else {
            continue;
        };
        let mut files = BTreeMap::from([(entry.file.clone(), Some(text))]);
        let from = (!known)
            .then(|| {
                recorded
                    .iter()
                    .find(|(_, old)| **old == blob)
                    .map(|(path, _)| path.clone())
            })
            .flatten();
        let message = match &from {
            Some(from) => {
                recorded.remove(from);
                files.insert(from.clone(), None);
                format!("Move {from} to {}", entry.file)
            }
            None if known => format!("Edit {}", entry.file),
            None => format!("Add {}", entry.file),
        };
        entries.push(Entry {
            author,
            at_ms: if from.is_some() {
                now_ms()
            } else {
                entry.modification_date
            },
            message,
            files,
        });
    }
    entries.extend(recorded.into_keys().map(|path| Entry {
        author,
        at_ms: now_ms(),
        message: format!("Delete {path}"),
        files: BTreeMap::from([(path, None)]),
    }));
    entries.sort_by_key(|e| e.at_ms);
    log.add(&entries)?;
    gc_if_needed(&log.dir);
    Ok(())
}

/// A new history: the versions kept so far of every note, under the name the
/// note has now (none was kept of its older ones), then the notes as they are.
fn start(log: &mut Log, target_dir: &Path, state: &CloneState) -> Result<(), Error> {
    let live: HashSet<&str> = state.notes.values().map(|n| n.file.as_str()).collect();
    let gone = state.trashed.iter().flatten();
    let gone = gone.filter(|(_, t)| !live.contains(t.file.as_str()));
    let mut entries = Vec::new();
    for (record_name, file) in state
        .notes
        .iter()
        .map(|(rn, n)| (rn, &n.file))
        .chain(gone.clone().map(|(rn, t)| (rn, &t.file)))
    {
        entries.extend(saved_versions(target_dir, record_name, file, state.mode()));
    }
    let kept: HashSet<String> = entries.iter().flat_map(|e| e.files.keys().cloned()).collect();
    entries.extend(gone.filter(|(_, t)| kept.contains(&t.file)).map(|(_, t)| Entry {
        author: Author::Saved,
        at_ms: t.trashed_at,
        message: format!("Delete {}", t.file),
        files: BTreeMap::from([(t.file.clone(), None)]),
    }));
    entries.sort_by_key(|e| e.at_ms);
    let mut files = BTreeMap::new();
    for (record_name, entry) in &state.notes {
        if let Some(text) = read_base_copy(target_dir, record_name)? {
            files.insert(entry.file.clone(), Some(text));
        }
    }
    entries.push(Entry {
        author: Author::ICloud,
        at_ms: now_ms(),
        message: "The notes when this history began".into(),
        files,
    });
    log.add(&entries)
}

/// The versions `vault::history` kept of a note's text, oldest first. One
/// that cannot be read is left out.
fn saved_versions(target_dir: &Path, record_name: &str, file: &str, title_mode: TitleMode) -> Vec<Entry> {
    let dir = history_dir(target_dir).join(record_name);
    let mut entries = Vec::new();
    let mut last = None;
    for name in json_file_names(&dir).unwrap_or_default() {
        let Ok(snapshot) = read_json_file::<VersionSnapshot>(&dir.join(name)) else {
            continue;
        };
        let Ok(at) = snapshot.timestamp.parse::<jiff::Timestamp>() else {
            continue;
        };
        let Some(text) = snapshot_markdown(snapshot, title_mode) else {
            continue;
        };
        if last.as_ref() != Some(&text) {
            entries.push(Entry {
                author: Author::Saved,
                at_ms: at.as_millisecond(),
                message: format!("Saved version of {file}"),
                files: BTreeMap::from([(file.to_owned(), Some(text.clone()))]),
            });
            last = Some(text);
        }
    }
    entries
}

/// A kept version as the note's file had it, without what its attachments
/// and tables showed: those are records of their own.
fn snapshot_markdown(snapshot: VersionSnapshot, title_mode: TitleMode) -> Option<String> {
    let field = FieldValue {
        value: snapshot.value_base64.into(),
        type_: "ENCRYPTED_BYTES".into(),
    };
    let record = CloudKitRecord {
        record_name: snapshot.record_name,
        record_type: "Note".into(),
        fields: IndexMap::from([("TextDataEncrypted".to_owned(), field)]),
        ..Default::default()
    };
    match classify_note_record(&record, &ClassifyOptions { title_mode }) {
        NoteDecodeResult::Ok(note) => Some(note.markdown_text.replace('\u{fffc}', "")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_gc_only_triggers_at_git_auto_thresholds() {
        let tmp = icloud_session::temp::tempdir().unwrap();
        let dir = tmp.path();
        assert!(!needs_gc(dir));

        let pack_dir = dir.join("objects/pack");
        std::fs::create_dir_all(&pack_dir).unwrap();
        for i in 0..(GC_AUTO_PACKS - 1) {
            std::fs::write(pack_dir.join(format!("pack-{i}.pack")), b"").unwrap();
        }
        assert!(!needs_gc(dir));
        std::fs::write(pack_dir.join("pack-last.pack"), b"").unwrap();
        assert!(needs_gc(dir));

        // Reset packs and verify the loose-object bucket threshold.
        std::fs::remove_dir_all(&pack_dir).unwrap();
        assert!(!needs_gc(dir));
        let bucket = dir.join("objects/17");
        std::fs::create_dir_all(&bucket).unwrap();
        for i in 0..(GC_AUTO_BUCKET_17 - 1) {
            std::fs::write(bucket.join(format!("{i:038x}")), b"").unwrap();
        }
        assert!(!needs_gc(dir));
        std::fs::write(bucket.join(format!("{:038x}", GC_AUTO_BUCKET_17)), b"").unwrap();
        assert!(needs_gc(dir));
    }
}
