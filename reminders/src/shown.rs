//! The reminders as `icloud reminders list` and `show` give them, read from
//! what this computer already holds and nothing else: the cache the timer
//! keeps in step with iCloud, or the folder's files once the reminders left
//! iCloud. Nothing here syncs, and nothing is changed.
//!
//! A reminder's id is what `show` and `open` take. From the cache it is the
//! record's UUID ([`Reminder::uuid`]), which iCloud gives it for good: no
//! edit, of it or of another reminder, changes it. A file's line carries no
//! id, so once the reminders left iCloud it is `List/Title`, which an edit of
//! another line leaves alone and a retitle (or a move to another list) of
//! its own changes; of two lines of one list that read the same, the first
//! is the one shown.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use icloud_app::cli::fold;
use icloud_app::sources;
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use serde::Serialize;

use crate::due;
use crate::files;
use crate::folder;
use crate::model::Reminder;
use crate::store::Cache;

/// A subtask, as its parent names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sub {
    pub id: String,
    pub title: String,
    pub done: bool,
}

/// One reminder as `list` and `show` print it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shown {
    pub id: String,
    pub title: String,
    /// The list's name.
    pub list: String,
    /// A date, or a date and time here (`2026-10-10 09:00`).
    pub due: Option<String>,
    /// The due instant in Unix milliseconds: an all-day one's is its day's start here.
    pub due_at: Option<i64>,
    pub all_day: bool,
    /// `high`, `medium`, `low`, or none.
    pub priority: Option<&'static str>,
    pub flagged: bool,
    pub tags: Vec<String>,
    pub notes: String,
    pub subtasks: Vec<Sub>,
    /// The id of the reminder this is a subtask of.
    pub parent: Option<String>,
    pub done: bool,
}

impl Shown {
    /// The reminder as a line of what a command showed (`icloud_app::sources`).
    pub fn source(&self) -> sources::Item {
        sources::Item {
            id: self.id.clone(),
            title: self.title.clone(),
            from: self.list.clone(),
            at: self.due_at,
            text: self.notes.clone(),
        }
    }

    /// One line for a terminal: the id, the box, the title, the list, then what it has of the rest.
    pub fn line(&self) -> String {
        let mut marks = Vec::new();
        if let Some(due) = &self.due {
            marks.push(format!("due {due}"));
        }
        if let Some(priority) = self.priority {
            marks.push(format!("{priority} priority"));
        }
        if self.flagged {
            marks.push("flagged".to_owned());
        }
        marks.extend(self.tags.iter().map(|tag| format!("#{tag}")));
        let done = if self.done { "[x]" } else { "[ ]" };
        format!(
            "{}\t{done}\t{}\t{}\t{}",
            self.id,
            self.title,
            self.list,
            marks.join(", ")
        )
    }
}

/// A priority by name, on EventKit's scale ([`folder::priority_mark`]).
fn priority_name(priority: i64) -> Option<&'static str> {
    match priority {
        1..=4 => Some("high"),
        5 => Some("medium"),
        6..=9 => Some("low"),
        _ => None,
    }
}

/// An id as the cache's reminders have one: a record's UUID, and so one
/// argument that is no option and nothing a shell or a path reads. What
/// `open` hands the window is held to this, by the command and by the
/// window again.
pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// An id as a file's line has one, once the reminders left iCloud:
/// `List/Title`, whatever the title holds. Every id [`from_files`] gives is
/// one, and it is only ever looked up among those: no window is handed it.
pub fn valid_file_id(id: &str) -> bool {
    id.split_once('/')
        .is_some_and(|(list, title)| !list.is_empty() && !title.is_empty())
}

/// A record's name (`Reminder/<UUID>`) as an id.
fn uuid(record: &str) -> &str {
    record.trim_start_matches("Reminder/")
}

/// Every reminder of the cache: the due ones by due time, then the undated
/// in their list's own order ([`Cache::sorted`]).
pub fn from_cache(cache: &Cache, local: &TimeZone) -> Vec<Shown> {
    let mut subtasks: BTreeMap<&str, Vec<Sub>> = BTreeMap::new();
    let all = cache.sorted(local, |_| true);
    for r in &all {
        if let Some(parent) = &r.parent_id {
            subtasks.entry(uuid(parent)).or_default().push(Sub {
                id: r.uuid().to_owned(),
                title: r.title.clone(),
                done: r.completed,
            });
        }
    }
    let shown = |r: &Reminder| Shown {
        id: r.uuid().to_owned(),
        title: r.title.clone(),
        list: cache.list(&r.list_id).map(|l| l.name.clone()).unwrap_or_default(),
        due: r.due.as_ref().map(|d| d.display(local)),
        due_at: r.due.as_ref().map(|d| d.instant(local).as_millisecond()),
        all_day: r.due.as_ref().is_some_and(|d| d.all_day),
        priority: priority_name(r.priority),
        flagged: r.flagged,
        tags: r.tags.clone(),
        notes: r.notes.clone(),
        subtasks: subtasks.get(r.uuid()).cloned().unwrap_or_default(),
        parent: r.parent_id.as_deref().map(|p| uuid(p).to_owned()),
        done: r.completed,
    };
    all.into_iter().map(shown).collect()
}

/// Every reminder of the folder's files, for once the reminders left
/// iCloud: the due ones by due time, then the rest file by file as written.
pub fn from_files(dir: &Path, now: &ZonedDateTime) -> io::Result<Vec<Shown>> {
    let local = now.time_zone();
    let mut out: Vec<Shown> = Vec::new();
    for name in files::list_files(dir)? {
        let Ok(text) = fs::read_to_string(dir.join(&name)) else {
            continue;
        };
        let list = name.strip_suffix(".md").unwrap_or(&name).to_owned();
        // The line at the margin the subtasks that follow are under.
        let mut parent: Option<usize> = None;
        for line in folder::parse_marked(&text, now) {
            if line.cut {
                // A line marked for deletion is none, and what is under it is under no other.
                if !line.sub {
                    parent = None;
                }
                continue;
            }
            let item = line.item;
            let due = item.due.as_deref().and_then(|d| due::parse_when(d, now).ok());
            let id = format!("{list}/{}", item.title);
            let under = parent.filter(|_| line.sub);
            if let Some(at) = under {
                out[at].subtasks.push(Sub {
                    id: id.clone(),
                    title: item.title.clone(),
                    done: item.done,
                });
            } else if !line.sub {
                parent = Some(out.len());
            }
            out.push(Shown {
                id,
                title: item.title,
                list: list.clone(),
                due: due.as_ref().map(|d| d.display(local)),
                due_at: due.as_ref().map(|d| d.instant(local).as_millisecond()),
                all_day: due.as_ref().is_some_and(|d| d.all_day),
                priority: priority_name(item.priority),
                flagged: item.flagged,
                tags: item.tags,
                notes: item.notes,
                subtasks: Vec::new(),
                parent: under.map(|at| out[at].id.clone()),
                done: item.done,
            });
        }
    }
    // Stable: the undated keep the order of their files.
    out.sort_by_key(|r| r.due_at.unwrap_or(i64::MAX));
    Ok(out)
}

/// Which reminders `list` keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Which {
    /// Not completed: what `list` shows unless asked.
    #[default]
    Open,
    Done,
    All,
}

/// What `list` was asked for.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub which: Which,
    /// A list's name, case aside.
    pub list: Option<String>,
    /// Due before this instant (Unix ms); one with no due date is not.
    pub due_before: Option<i64>,
    /// Due at this instant or after it.
    pub due_after: Option<i64>,
    pub flagged: bool,
    /// Words that must each be in the title, the notes or a tag, case aside.
    pub query: Option<String>,
}

impl Filter {
    pub fn keeps(&self, r: &Shown) -> bool {
        let which = match self.which {
            Which::Open => !r.done,
            Which::Done => r.done,
            Which::All => true,
        };
        let text = || fold(&format!("{}\n{}\n{}", r.title, r.notes, r.tags.join("\n")));
        which
            && self.list.as_deref().is_none_or(|list| fold(list) == fold(&r.list))
            && self.due_before.is_none_or(|t| r.due_at.is_some_and(|at| at < t))
            && self.due_after.is_none_or(|t| r.due_at.is_some_and(|at| at >= t))
            && (!self.flagged || r.flagged)
            && self.query.as_deref().is_none_or(|q| {
                let text = text();
                fold(q).split_whitespace().all(|word| text.contains(word))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> ZonedDateTime {
        "2026-11-18T10:00:00[UTC]".parse().unwrap()
    }

    /// What `open` hands the window is a record's UUID and nothing a command line reads another way.
    #[test]
    fn an_id_is_a_record_s_uuid_and_never_an_option() {
        for id in ["1F2E3D4C-0000-4000-8000-000000000000", "milk", "a_b-1"] {
            assert!(valid_id(id), "{id}");
        }
        let long = "A".repeat(65);
        for id in [
            "",
            "-1F2E3D4C",
            "--json",
            "Reminder/1F2E3D4C-0000-4000-8000-000000000000",
            "two words",
            "a\nb",
            "../x",
            "é",
            long.as_str(),
        ] {
            assert!(!valid_id(id), "{id:?}");
        }
    }

    #[test]
    fn a_file_s_id_is_its_list_and_title() {
        for id in ["Work/Send the quote", "Work/a/b", "Büro/Tee"] {
            assert!(valid_file_id(id), "{id}");
        }
        for id in ["", "Work", "/Milk", "Work/"] {
            assert!(!valid_file_id(id), "{id:?}");
        }
    }

    /// Whatever a list's file is named and a line's title holds, the id `list` gives is one `show` takes.
    #[test]
    fn every_id_of_the_files_is_written_as_one() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let long = "L".repeat(1100);
        fs::write(dir.path().join("T.md"), format!("- [ ] Tab\there\n- [ ] {long}\n")).unwrap();
        fs::write(dir.path().join("-Dash.md"), "- [ ] In dash list\n").unwrap();
        let all = from_files(dir.path(), &now()).unwrap();
        assert_eq!(all.len(), 3);
        for r in &all {
            assert!(valid_file_id(&r.id), "{:?}", r.id);
        }
    }

    /// What is under a line marked for deletion is not under the line before that one.
    #[test]
    fn a_subtask_of_a_cut_line_has_no_other_parent() {
        let dir = icloud_session::temp::tempdir().unwrap();
        fs::write(
            dir.path().join("Work.md"),
            "- [ ] Keep\n- [-] Cut parent\n    - [ ] Child of cut\n    - [ ] Its sibling\n- [ ] Next\n    - [-] Cut child\n    - [ ] Kept child\n",
        )
        .unwrap();
        let all = from_files(dir.path(), &now()).unwrap();
        let of = |title: &str| all.iter().find(|r| r.title == title).unwrap();
        assert_eq!(all.len(), 5);
        assert!(of("Keep").subtasks.is_empty());
        assert_eq!(
            (
                of("Child of cut").parent.as_deref(),
                of("Its sibling").parent.as_deref()
            ),
            (None, None)
        );
        assert!(of("Child of cut").subtasks.is_empty());
        assert_eq!(of("Kept child").parent.as_deref(), Some("Work/Next"));
        assert_eq!(of("Next").subtasks.len(), 1);
    }

    #[test]
    fn the_files_reminders_carry_their_marks_notes_and_subtasks() {
        let dir = icloud_session::temp::tempdir().unwrap();
        fs::write(
            dir.path().join("Work.md"),
            "# Work\n\n- [ ] Send the quote #client 🚩 ⏫ 📅 2026-11-18 09:00\n    Ask for the PO.\n    - [x] Find the PO\n- [-] Cut\n- [x] Submit the sitemap\n",
        )
        .unwrap();
        fs::write(dir.path().join("Home.md"), "- [ ] Milk 📅 2026-11-17\n").unwrap();
        let all = from_files(dir.path(), &now()).unwrap();
        let ids: Vec<&str> = all.iter().map(|r| r.id.as_str()).collect();
        // The due ones first, soonest first; a line marked for deletion is none.
        assert_eq!(
            ids,
            [
                "Home/Milk",
                "Work/Send the quote",
                "Work/Find the PO",
                "Work/Submit the sitemap"
            ]
        );
        let quote = &all[1];
        assert_eq!(quote.due.as_deref(), Some("2026-11-18 09:00"));
        assert_eq!(quote.due_at, Some(1_794_992_400_000));
        assert_eq!((quote.priority, quote.flagged, quote.done), (Some("high"), true, false));
        assert_eq!(quote.tags, ["client"]);
        assert_eq!(quote.notes, "Ask for the PO.");
        assert_eq!(
            quote.subtasks,
            [Sub {
                id: "Work/Find the PO".into(),
                title: "Find the PO".into(),
                done: true
            }]
        );
        assert_eq!(all[2].parent.as_deref(), Some("Work/Send the quote"));
        assert!(all[0].all_day && all[3].done);
    }

    #[test]
    fn a_filter_keeps_what_was_asked_for() {
        let dir = icloud_session::temp::tempdir().unwrap();
        fs::write(
            dir.path().join("Work.md"),
            "- [ ] Send the quote #client 🚩 📅 2026-11-18 09:00\n    Ask for the PO.\n- [x] Submit the sitemap\n- [ ] Redo pricing\n",
        )
        .unwrap();
        fs::write(dir.path().join("Home.md"), "- [ ] Milk 📅 2026-11-20\n").unwrap();
        let all = from_files(dir.path(), &now()).unwrap();
        let titles =
            |f: Filter| -> Vec<String> { all.iter().filter(|r| f.keeps(r)).map(|r| r.title.clone()).collect() };
        assert_eq!(titles(Filter::default()), ["Send the quote", "Milk", "Redo pricing"]);
        let which = |which| Filter {
            which,
            ..Filter::default()
        };
        assert_eq!(titles(which(Which::Done)), ["Submit the sitemap"]);
        assert_eq!(titles(which(Which::All)).len(), 4);
        let day = |date: &str| {
            due::parse_when(date, &now())
                .unwrap()
                .instant(&TimeZone::UTC)
                .as_millisecond()
        };
        assert_eq!(
            titles(Filter {
                due_before: Some(day("2026-11-19")),
                ..Filter::default()
            }),
            ["Send the quote"]
        );
        // At or after: the day named is in, and what has no due date is not.
        assert_eq!(
            titles(Filter {
                due_after: Some(day("2026-11-20")),
                ..Filter::default()
            }),
            ["Milk"]
        );
        assert_eq!(
            titles(Filter {
                list: Some("home".into()),
                ..Filter::default()
            }),
            ["Milk"]
        );
        assert_eq!(
            titles(Filter {
                flagged: true,
                ..Filter::default()
            }),
            ["Send the quote"]
        );
        // Each word, in the title, the notes or a tag.
        for query in ["QUOTE po", "client send"] {
            assert_eq!(
                titles(Filter {
                    query: Some(query.into()),
                    ..Filter::default()
                }),
                ["Send the quote"],
                "{query}"
            );
        }
        assert!(
            titles(Filter {
                query: Some("quote milk".into()),
                ..Filter::default()
            })
            .is_empty()
        );
    }
}
