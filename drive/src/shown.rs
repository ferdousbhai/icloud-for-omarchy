//! The files of iCloud Drive as `icloud drive list` and `show` give them,
//! read from what this computer holds and nothing else: the folder itself,
//! and the last listing of iCloud Drive the sync kept ([`State`]), which
//! says what is in iCloud and not here yet. Nothing here syncs, asks iCloud
//! anything, or changes a file (unlike [`crate::local::scan`], which tidies
//! a cut-short download away as it goes).
//!
//! An item's id is its path below the folder (`Docs/Plan.pdf`), the one
//! `show` and `open` take. Hidden names are not listed, as they are never
//! synced, and a link is not followed, as the last step of a path or on the
//! way to it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use icloud_app::sources;
use icloud_session::time::rfc3339;
use serde_json::{Value, json};

use crate::remote::{Kind, Node};
use crate::state::State;

/// One file or folder of iCloud Drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// Its path below the folder: its id.
    pub path: String,
    pub is_dir: bool,
    /// Bytes; none for a folder.
    pub size: Option<u64>,
    /// When it was last changed, Unix milliseconds; none where iCloud's listing has none (a folder there).
    pub modified_ms: Option<i64>,
    /// Its content is on this computer. False for what the last listing of
    /// iCloud Drive names and the folder does not hold.
    pub downloaded: bool,
    /// Where it is on this computer, when it is.
    pub local_path: Option<PathBuf>,
    /// Why it is not here, when the sync has set it aside (a package, say).
    pub reason: Option<String>,
}

impl Shown {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// The folder it is in, by its path; empty at the top.
    pub fn folder(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(folder, _)| folder)
    }

    pub fn kind(&self) -> &'static str {
        if self.is_dir { "folder" } else { "file" }
    }

    pub fn json(&self) -> Value {
        let mut out = json!({
            "path": self.path,
            "name": self.name(),
            "kind": self.kind(),
            "size": self.size,
            "modified": self.modified_ms.map(|ms| rfc3339(ms.div_euclid(1000))),
            "downloaded": self.downloaded,
            "local_path": self.local_path,
        });
        if let Some(reason) = &self.reason {
            out["reason"] = json!(reason);
        }
        out
    }

    /// One line for a terminal.
    pub fn line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}",
            self.path,
            self.kind(),
            self.size.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
            self.modified_ms
                .map(|ms| rfc3339(ms.div_euclid(1000)))
                .unwrap_or_else(|| "-".into()),
            if self.downloaded {
                "downloaded"
            } else {
                "in iCloud only"
            }
        )
    }

    /// The item as a line of what a command showed (`icloud_app::sources`):
    /// its name, the folder it is in (the Drive folder's own name at the
    /// top) and when it was last changed.
    pub fn source(&self, root: &Path) -> sources::Item {
        let top = root.file_name().map(|n| n.to_string_lossy().into_owned());
        sources::Item {
            id: self.path.clone(),
            title: self.name().to_owned(),
            from: match self.folder() {
                "" => top.unwrap_or_default(),
                folder => folder.to_owned(),
            },
            at: self.modified_ms,
            text: String::new(),
        }
    }
}

/// `path` as an id is written, or `None` when it cannot be one: below the
/// folder (not absolute, no `.` or `..` step), no hidden name, one line.
/// A folder may be named with a `/` after it.
pub fn clean(path: &str) -> Option<String> {
    let path = path.strip_suffix('/').unwrap_or(path);
    let steps_ok = path
        .split('/')
        .all(|step| !step.is_empty() && !step.starts_with('.') && step.len() <= 255);
    (steps_ok && path.len() <= 4096 && !path.chars().any(char::is_control)).then(|| path.to_owned())
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// A name a listing shows: not hidden, and one line.
fn listed(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains('/') && !name.chars().any(char::is_control)
}

fn of_meta(root: &Path, path: String, meta: &fs::Metadata) -> Shown {
    Shown {
        local_path: Some(root.join(&path)),
        path,
        is_dir: meta.is_dir(),
        size: (!meta.is_dir()).then_some(meta.len()),
        modified_ms: Some(
            meta.mtime()
                .saturating_mul(1000)
                .saturating_add(meta.mtime_nsec() / 1_000_000),
        ),
        downloaded: true,
        reason: None,
    }
}

/// What is at `path` on this computer, when a file or a folder is (a link
/// or a device is neither), and each step on the way to it is a folder of
/// its own: nothing is reached through a link, which may lead outside.
fn local_one(root: &Path, path: &str) -> Option<Shown> {
    let mut at = root.to_path_buf();
    let mut meta = None;
    for step in path.split('/') {
        if meta.as_ref().is_some_and(|m: &fs::Metadata| !m.is_dir()) {
            return None;
        }
        at.push(step);
        meta = Some(fs::symlink_metadata(&at).ok()?);
    }
    let meta = meta?;
    (meta.is_dir() || meta.is_file()).then(|| of_meta(root, path.to_owned(), &meta))
}

/// How many entries `list` and `search` look at in all, in the folder and in
/// the last listing of iCloud Drive together: past it they stop and say so
/// ([`Error::TooMany`]) instead of walking on.
pub const LOOK_MAX: usize = 1_000_000;

/// What a listing keeps as it goes: the first [`Kept::keep`] items by path
/// that `wanted` takes, and how many it took in all. Nothing past those is
/// held, however large the tree.
struct Kept<'w> {
    items: BTreeMap<String, Shown>,
    keep: usize,
    total: usize,
    looked: usize,
    look_max: usize,
    wanted: &'w dyn Fn(&Shown) -> bool,
}

impl Kept<'_> {
    /// One more entry looked at, if the budget has it.
    fn look(&mut self) -> Result<(), Error> {
        self.looked += 1;
        if self.looked > self.look_max {
            return Err(Error::TooMany(self.look_max));
        }
        Ok(())
    }

    fn add(&mut self, item: Shown) {
        if !(self.wanted)(&item) {
            return;
        }
        self.total += 1;
        let past =
            self.items.len() >= self.keep && self.items.last_key_value().is_some_and(|(last, _)| *last < item.path);
        if !past {
            self.items.insert(item.path.clone(), item);
            if self.items.len() > self.keep {
                self.items.pop_last();
            }
        }
    }
}

/// The files and folders in `folder` of `root` on this computer, and below
/// them when `recursive`.
fn local(root: &Path, folder: &str, recursive: bool, out: &mut Kept) -> Result<(), Error> {
    let dir = if folder.is_empty() {
        root.to_path_buf()
    } else {
        root.join(folder)
    };
    for entry in fs::read_dir(dir)? {
        out.look()?;
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().filter(|n| listed(n)).map(str::to_owned) else {
            continue;
        };
        // Removed since the folder was read: not there.
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !meta.is_dir() && !meta.is_file() {
            continue;
        }
        let path = join(folder, &name);
        if meta.is_dir() && recursive {
            match local(root, &path, true, out) {
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {}
                done => done?,
            }
        }
        out.add(of_meta(root, path, &meta));
    }
    Ok(())
}

/// Each item of the last listing of iCloud Drive with its path below `top`
/// (the id of the folder of iCloud Drive that `root` is), as iCloud has it
/// (not here until [`list`] finds it in the folder), handed to `each` until
/// it says to stop. A path two items have is handed once.
fn in_icloud(state: &State, top: &str, mut each: impl FnMut(Shown) -> Result<bool, Error>) -> Result<(), Error> {
    let nodes = state.cached_remote()?;
    // Why the sync leaves an item in iCloud: what it set aside by id (a
    // package), and what the last sync left out by path (an app's own
    // folder, a name that cannot be a file here), with all below it.
    let ignored: HashMap<String, String> = state.ignored()?.into_iter().map(|i| (i.id, i.reason)).collect();
    let left_out = state.not_synced()?;
    let reason_of = |node: &Node, path: &str| {
        ignored.get(&node.id).cloned().or_else(|| {
            left_out
                .iter()
                .find(|(skipped, _)| crate::state::is_under(path, skipped))
                .map(|(_, reason)| reason.clone())
        })
    };
    let by_id: HashMap<&str, &Node> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let path_of = |node: &Node| -> Option<String> {
        let mut steps = vec![node.name.as_str()];
        let mut at = node;
        while at.parent != top {
            at = by_id.get(at.parent.as_str())?;
            steps.push(at.name.as_str());
            if steps.len() > 128 {
                return None;
            }
        }
        steps.iter().all(|s| listed(s)).then(|| {
            steps.reverse();
            steps.join("/")
        })
    };
    // The paths handed so far, by a hash: a few bytes each, not the paths.
    let hasher = RandomState::new();
    let mut handed: HashSet<u64> = HashSet::new();
    // The last of two items of one path was the one listed.
    for node in nodes.iter().rev() {
        let Some(path) = path_of(node) else { continue };
        if !handed.insert(hasher.hash_one(&path)) {
            continue;
        }
        let is_dir = node.kind != Kind::File;
        let reason = reason_of(node, &path);
        let item = Shown {
            path,
            is_dir,
            size: (!is_dir).then_some(node.size),
            modified_ms: (!is_dir && node.mtime_ms > 0).then_some(node.mtime_ms),
            downloaded: false,
            local_path: None,
            reason,
        };
        if !each(item)? {
            break;
        }
    }
    Ok(())
}

/// What can go wrong reading the folder and the sync's state.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Db(#[from] rusqlite::Error),
    /// More entries than [`LOOK_MAX`] to look at.
    #[error("more than {0} items to look at")]
    TooMany(usize),
}

/// What [`list`] found: the first items by path, as many as were to be
/// kept, and how many there are in all.
#[derive(Debug)]
pub struct Listing {
    pub items: Vec<Shown>,
    pub total: usize,
}

/// The items in `folder` (a path below `root`, empty for the top), and
/// below them when `recursive`, by path: what is on this computer, then
/// what the last listing of iCloud Drive names besides; of those, the ones
/// `wanted` takes. Only the first `keep` by path are kept, and the rest
/// counted, after at most [`LOOK_MAX`] entries looked at. `None` when
/// `folder` is no folder, here or in iCloud.
pub fn list(
    root: &Path,
    state: Option<&State>,
    top: &str,
    folder: &str,
    recursive: bool,
    wanted: &dyn Fn(&Shown) -> bool,
    keep: usize,
) -> Result<Option<Listing>, Error> {
    list_within(root, state, top, (folder, recursive), wanted, keep, LOOK_MAX)
}

/// [`list`], looking at no more than `look_max` entries.
fn list_within(
    root: &Path,
    state: Option<&State>,
    top: &str,
    (folder, recursive): (&str, bool),
    wanted: &dyn Fn(&Shown) -> bool,
    keep: usize,
    look_max: usize,
) -> Result<Option<Listing>, Error> {
    let mut kept = Kept {
        items: BTreeMap::new(),
        keep,
        total: 0,
        looked: 0,
        look_max,
        wanted,
    };
    let here = folder.is_empty() || local_one(root, folder).is_some_and(|f| f.is_dir);
    if here {
        match local(root, folder, recursive, &mut kept) {
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound && !folder.is_empty() => {}
            done => done?,
        }
    }
    let mut there = false;
    if let Some(state) = state {
        in_icloud(state, top, |item| {
            kept.look()?;
            if item.path == folder {
                there = item.is_dir;
            }
            let inside = match item.path.rsplit_once('/') {
                _ if folder.is_empty() && recursive => true,
                None => folder.is_empty(),
                Some((parent, _)) if recursive => crate::state::is_under(parent, folder),
                Some((parent, _)) => parent == folder,
            };
            // What the folder holds was listed from the folder. Check the
            // filter first so search skips `lstat` on non-matching remote paths.
            if inside && (kept.wanted)(&item) && local_one(root, &item.path).is_none() {
                kept.add(item);
            }
            Ok(true)
        })?;
    }
    Ok((here || there).then(|| Listing {
        items: kept.items.into_values().collect(),
        total: kept.total,
    }))
}

/// The item at `path`: the one on this computer, else the one the last
/// listing of iCloud Drive names.
pub fn one(root: &Path, state: Option<&State>, top: &str, path: &str) -> Result<Option<Shown>, Error> {
    if let Some(item) = local_one(root, path) {
        return Ok(Some(item));
    }
    let mut found = None;
    if let Some(state) = state {
        in_icloud(state, top, |item| {
            let it = item.path == path;
            if it {
                found = Some(item);
            }
            Ok(!it)
        })?;
    }
    Ok(found)
}

/// Whether each of `words` is in `name`, case aside.
pub fn named(name: &str, words: &str) -> bool {
    let name = icloud_app::cli::fold(name);
    icloud_app::cli::fold(words)
        .split_whitespace()
        .all(|word| name.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::ROOT_ID;

    fn node(id: &str, parent: &str, name: &str, kind: Kind) -> Node {
        Node {
            id: id.into(),
            docwsid: id.into(),
            zone: "com.apple.CloudDocs".into(),
            parent: parent.into(),
            name: name.into(),
            kind,
            etag: "e".into(),
            size: if kind == Kind::File { 1234 } else { 0 },
            mtime_ms: if kind == Kind::File { 1_760_000_000_000 } else { 0 },
        }
    }

    /// A folder with files, a hidden one and a link, and a state whose last
    /// listing of iCloud names two things that are not here.
    fn drive() -> (icloud_session::temp::TempDir, PathBuf, State) {
        let dir = icloud_session::temp::tempdir().unwrap();
        let root = dir.path().join("iCloud Drive");
        fs::create_dir_all(root.join("Docs/Old")).unwrap();
        fs::write(root.join("Docs/Plan.pdf"), "plan").unwrap();
        fs::write(root.join("Docs/Old/Notes 2019.txt"), "n").unwrap();
        fs::write(root.join("Budget.numbers"), "12345").unwrap();
        fs::write(root.join(".nosync"), "").unwrap();
        fs::write(dir.path().join("outside.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.join("link.txt")).unwrap();
        let mut state = State::open(&dir.path().join("state")).unwrap();
        let nodes = [
            node("d", ROOT_ID, "Docs", Kind::Folder),
            node("p", "d", "Plan.pdf", Kind::File),
            node("t", "d", "Taxes.pdf", Kind::File),
            node("k", ROOT_ID, "Deck.key", Kind::File),
            node("pages", ROOT_ID, "Pages", Kind::AppLibrary),
            node("orphan", "gone", "Lost.txt", Kind::File),
        ];
        state.store_remote(&nodes).unwrap();
        state.ignore(&nodes[3], "Deck.key", "it is a package").unwrap();
        state
            .set_not_synced(&[
                ("Deck.key".into(), "it is a package".into()),
                ("Pages".into(), "an app's own folder".into()),
            ])
            .unwrap();
        (dir, root, state)
    }

    /// Everything [`super::list`] finds, kept whole.
    fn list(
        root: &Path,
        state: Option<&State>,
        top: &str,
        folder: &str,
        recursive: bool,
    ) -> Result<Option<Vec<Shown>>, Error> {
        Ok(super::list(root, state, top, folder, recursive, &|_| true, usize::MAX)?.map(|l| l.items))
    }

    #[test]
    fn a_listing_keeps_the_first_items_it_is_asked_for_and_counts_the_rest() {
        let (_dir, root, state) = drive();
        let whole = list(&root, Some(&state), ROOT_ID, "", true).unwrap().unwrap();
        assert_eq!(whole.len(), 8);
        for keep in [1, 3, 8, 20] {
            let cut = super::list(&root, Some(&state), ROOT_ID, "", true, &|_| true, keep)
                .unwrap()
                .unwrap();
            assert_eq!(cut.total, 8, "{keep}");
            assert_eq!(cut.items, whole[..keep.min(8)], "{keep}");
        }
        // A search's words are applied as it goes, before anything is kept.
        let pdfs = super::list(&root, Some(&state), ROOT_ID, "", true, &|i| named(i.name(), "pdf"), 1)
            .unwrap()
            .unwrap();
        assert_eq!((paths(&pdfs.items), pdfs.total), (vec!["Docs/Plan.pdf"], 2));
    }

    #[test]
    fn a_listing_stops_at_its_budget_of_entries() {
        let (_dir, root, state) = drive();
        let everything = |_: &Shown| true;
        // The folder and the last listing of iCloud hold some twenty entries between them.
        let at = |look_max| list_within(&root, Some(&state), ROOT_ID, ("", true), &everything, 1, look_max);
        assert!(at(100).unwrap().is_some());
        assert!(matches!(at(5), Err(Error::TooMany(5))));
        // Here alone counts too.
        let here = list_within(&root, None, ROOT_ID, ("", true), &everything, 1, 2);
        assert!(matches!(here, Err(Error::TooMany(2))));
    }

    fn paths(items: &[Shown]) -> Vec<&str> {
        items.iter().map(|i| i.path.as_str()).collect()
    }

    #[test]
    fn an_id_is_a_path_below_the_folder() {
        for (path, id) in [
            ("Docs/Plan.pdf", "Docs/Plan.pdf"),
            ("Docs/", "Docs"),
            ("-dash.txt", "-dash.txt"),
            ("Büro/Tee 2.txt", "Büro/Tee 2.txt"),
        ] {
            assert_eq!(clean(path).as_deref(), Some(id), "{path}");
        }
        for path in [
            "",
            "/",
            "/etc/passwd",
            "..",
            "Docs/../../etc/passwd",
            "./Docs",
            "Docs//Plan.pdf",
            ".nosync",
            "Docs/.hidden",
            "Docs/Pl\nan.pdf",
        ] {
            assert_eq!(clean(path), None, "{path:?}");
        }
    }

    #[test]
    fn a_folder_lists_what_is_here_and_what_is_only_in_icloud() {
        let (_dir, root, state) = drive();
        let top = list(&root, Some(&state), ROOT_ID, "", false).unwrap().unwrap();
        // No hidden name and no link; the app's folder and the package are in iCloud only.
        assert_eq!(paths(&top), ["Budget.numbers", "Deck.key", "Docs", "Pages"]);
        let budget = &top[0];
        assert_eq!((budget.kind(), budget.size, budget.downloaded), ("file", Some(5), true));
        assert_eq!(
            budget.local_path.as_deref(),
            Some(root.join("Budget.numbers").as_path())
        );
        assert!(budget.modified_ms.is_some_and(|ms| ms > 1_700_000_000_000));
        let deck = &top[1];
        assert_eq!(
            (deck.downloaded, deck.local_path.clone(), deck.size, deck.modified_ms),
            (false, None, Some(1234), Some(1_760_000_000_000))
        );
        assert_eq!(deck.reason.as_deref(), Some("it is a package"));
        assert_eq!(deck.json()["reason"], "it is a package");
        assert_eq!((top[2].kind(), top[2].size, top[2].downloaded), ("folder", None, true));
        assert_eq!((top[3].kind(), top[3].downloaded), ("folder", false));

        let docs = list(&root, Some(&state), ROOT_ID, "Docs", false).unwrap().unwrap();
        assert_eq!(paths(&docs), ["Docs/Old", "Docs/Plan.pdf", "Docs/Taxes.pdf"]);
        assert!(docs[1].downloaded && !docs[2].downloaded);
        let all = list(&root, Some(&state), ROOT_ID, "", true).unwrap().unwrap();
        assert_eq!(
            paths(&all),
            [
                "Budget.numbers",
                "Deck.key",
                "Docs",
                "Docs/Old",
                "Docs/Old/Notes 2019.txt",
                "Docs/Plan.pdf",
                "Docs/Taxes.pdf",
                "Pages"
            ]
        );
        let below = list(&root, Some(&state), ROOT_ID, "Docs", true).unwrap().unwrap();
        assert_eq!(
            paths(&below),
            ["Docs/Old", "Docs/Old/Notes 2019.txt", "Docs/Plan.pdf", "Docs/Taxes.pdf"]
        );
        // With no state the folder alone is read; a file, and nothing, is no folder.
        let alone = list(&root, None, ROOT_ID, "Docs", false).unwrap().unwrap();
        assert_eq!(paths(&alone), ["Docs/Old", "Docs/Plan.pdf"]);
        assert!(
            list(&root, Some(&state), ROOT_ID, "Budget.numbers", false)
                .unwrap()
                .is_none()
        );
        assert!(list(&root, Some(&state), ROOT_ID, "Nowhere", false).unwrap().is_none());
        // A folder that is in iCloud only lists as one, empty of what was never listed.
        assert_eq!(
            list(&root, Some(&state), ROOT_ID, "Pages", false).unwrap(),
            Some(Vec::new())
        );
    }

    #[test]
    fn one_item_is_the_one_here_else_the_one_in_icloud() {
        let (_dir, root, state) = drive();
        let plan = one(&root, Some(&state), ROOT_ID, "Docs/Plan.pdf").unwrap().unwrap();
        assert_eq!(
            (plan.name(), plan.folder(), plan.downloaded),
            ("Plan.pdf", "Docs", true)
        );
        let taxes = one(&root, Some(&state), ROOT_ID, "Docs/Taxes.pdf").unwrap().unwrap();
        assert!(!taxes.downloaded && taxes.reason.is_none());
        assert_eq!(taxes.json()["local_path"], Value::Null);
        assert_eq!(taxes.json()["modified"], "2025-10-09T08:53:20Z");
        // A link is no item, nor what no listing names.
        assert!(one(&root, Some(&state), ROOT_ID, "link.txt").unwrap().is_none());
        assert!(one(&root, Some(&state), ROOT_ID, "Lost.txt").unwrap().is_none());
        assert!(one(&root, None, ROOT_ID, "Docs/Taxes.pdf").unwrap().is_none());
        // What a card says: the folder it is in, the Drive folder's name at the top.
        assert_eq!(plan.source(&root).from, "Docs");
        let budget = one(&root, None, ROOT_ID, "Budget.numbers").unwrap().unwrap();
        let said = budget.source(&root);
        assert_eq!(
            (said.id.as_str(), said.title.as_str(), said.from.as_str()),
            ("Budget.numbers", "Budget.numbers", "iCloud Drive")
        );
        assert_eq!(said.at, budget.modified_ms);
    }

    /// A folder that is a link leads outside iCloud Drive's folder: nothing
    /// is listed or shown through one, in the last step or on the way.
    #[test]
    fn nothing_is_reached_through_a_linked_folder() {
        let (dir, root, state) = drive();
        fs::create_dir_all(dir.path().join("out/secret dir")).unwrap();
        fs::write(dir.path().join("out/secret dir/private.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(dir.path().join("out"), root.join("Up")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("out"), root.join("Docs/In")).unwrap();
        for folder in ["Up", "Up/secret dir", "Docs/In", "Docs/In/secret dir"] {
            assert_eq!(
                list(&root, Some(&state), ROOT_ID, folder, true).unwrap(),
                None,
                "{folder}"
            );
        }
        for path in [
            "Up",
            "Up/secret dir",
            "Up/secret dir/private.txt",
            "Docs/In/secret dir/private.txt",
            // Nor below what is a file.
            "Budget.numbers/x",
        ] {
            assert_eq!(one(&root, Some(&state), ROOT_ID, path).unwrap(), None, "{path}");
        }
        let all = list(&root, Some(&state), ROOT_ID, "", true).unwrap().unwrap();
        assert!(
            !all.iter().any(|i| i.path.contains("Up") || i.path.contains("In")),
            "{:?}",
            paths(&all)
        );
    }

    /// What the last sync left out says why, as `status` does, and so does all below it.
    #[test]
    fn what_the_sync_leaves_out_says_why() {
        let (_dir, root, mut state) = drive();
        let pages = one(&root, Some(&state), ROOT_ID, "Pages").unwrap().unwrap();
        assert_eq!(
            (pages.downloaded, pages.reason.as_deref()),
            (false, Some("an app's own folder"))
        );
        let top = list(&root, Some(&state), ROOT_ID, "", false).unwrap().unwrap();
        assert_eq!(top[3].json()["reason"], "an app's own folder");
        // Not yet downloaded is no reason.
        assert_eq!(top[2].reason, None);
        let mut nodes = state.cached_remote().unwrap();
        nodes.push(node("doc", "pages", "Letter.pages", Kind::File));
        state.store_remote(&nodes).unwrap();
        let letter = one(&root, Some(&state), ROOT_ID, "Pages/Letter.pages")
            .unwrap()
            .unwrap();
        assert_eq!(letter.reason.as_deref(), Some("an app's own folder"));
        let taxes = one(&root, Some(&state), ROOT_ID, "Docs/Taxes.pdf").unwrap().unwrap();
        assert_eq!(taxes.reason, None);
    }

    #[test]
    fn a_query_is_words_of_the_name() {
        assert!(named("Plan 2026 final.PDF", "plan pdf"));
        assert!(named("Plan.pdf", ""));
        assert!(!named("Plan.pdf", "plan taxes"));
    }
}
