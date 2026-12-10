//! The dialog that adds an event or changes one: its title, its calendar (a new event's only: iCloud's web service
//! moves no event between calendars), all day or from a time to a time, its place and its notes. Save checks what is
//! typed (a title, days and times that read, an end after the start) and says what is wrong in the dialog, which
//! stays open with the work in it; it then writes to iCloud, and closes once iCloud has it. Closing with changes not
//! saved asks first; keeping them shows the same dialog again.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use icloud_calendar::{Event, EventChange, NewEvent, Time, check_span, time};
use jiff::civil::{Date, Time as Clock};
use jiff::tz::TimeZone;
use jiff::{ToSpan, ZonedDateTime};
use omui::{background, i18n, tr};

use crate::window::Window;

/// What the dialog holds, as typed: a start and an end each a day and, unless all day, a time of day. An all-day
/// event's end is its last day, as people say it; iCloud's is the day after.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub title: String,
    pub calendar_id: String,
    pub all_day: bool,
    pub start_day: String,
    pub start_clock: String,
    pub end_day: String,
    pub end_clock: String,
    pub location: String,
    pub notes: String,
}

fn day(d: Date) -> String {
    d.strftime("%Y-%m-%d").to_string()
}

fn clock(t: Clock) -> String {
    t.strftime("%H:%M").to_string()
}

fn read_clock(s: &str) -> Option<Clock> {
    Clock::strptime("%H:%M", s.trim()).ok()
}

impl Draft {
    /// A new event of an hour on `on`: from the next whole hour when `on` is today, else from nine.
    pub fn new(on: Date, calendar_id: &str) -> Draft {
        let now = ZonedDateTime::now();
        let start = if on == now.date() && now.hour() < 23 {
            Clock::new(now.hour() + 1, 0, 0, 0)
        } else {
            Clock::new(9, 0, 0, 0)
        }
        .unwrap_or_default();
        let (end_date, end_time) = if start.hour() == 23 {
            (on.tomorrow().unwrap_or(on), Clock::constant(0, 0, 0, 0))
        } else {
            (on, start.wrapping_add(1.hour()))
        };
        Draft {
            title: String::new(),
            calendar_id: calendar_id.to_owned(),
            all_day: false,
            start_day: day(on),
            start_clock: clock(start),
            end_day: day(end_date),
            end_clock: clock(end_time),
            location: String::new(),
            notes: String::new(),
        }
    }

    /// An event as it is, to change.
    pub fn of(e: &Event) -> Draft {
        let local = |t: &Time| match t {
            Time::At(t) => t.to_zoned_datetime(TimeZone::system()).time(),
            Time::Date(_) => Clock::constant(9, 0, 0, 0),
        };
        let last = if e.all_day {
            e.end
                .local_date()
                .yesterday()
                .unwrap_or(e.end.local_date())
                .max(e.start.local_date())
        } else {
            e.end.local_date()
        };
        Draft {
            title: e.title.clone(),
            calendar_id: e.calendar_id.clone(),
            all_day: e.all_day,
            start_day: day(e.start.local_date()),
            start_clock: clock(local(&e.start)),
            end_day: day(last),
            end_clock: clock(local(&e.end)),
            location: e.location.clone().unwrap_or_default(),
            notes: e.notes.clone().unwrap_or_default(),
        }
    }

    /// The start and the end as iCloud takes them, or what is wrong, to show.
    pub fn span(&self) -> Result<(Time, Time), String> {
        let today = ZonedDateTime::now().date();
        let date = |s: &str| {
            time::parse_date(s, today)
                .map_err(|_| tr!("Cannot read \"{}\" as a day: write one like 2026-12-24", s.trim()))
        };
        let (first, last) = (date(&self.start_day)?, date(&self.end_day)?);
        let (start, end) = if self.all_day {
            let after = last.tomorrow().map_err(|_| {
                tr!(
                    "Cannot read \"{}\" as a day: write one like 2026-12-24",
                    self.end_day.trim()
                )
            })?;
            (Time::Date(first), Time::Date(after))
        } else {
            let at = |d: Date, s: &str| {
                let t =
                    read_clock(s).ok_or_else(|| tr!("Cannot read \"{}\" as a time: write one like 14:30", s.trim()))?;
                time::local_instant(d, t).map(Time::At).map_err(|e| e.to_string())
            };
            (at(first, &self.start_clock)?, at(last, &self.end_clock)?)
        };
        if end <= start {
            return Err(tr("The end must come after the start."));
        }
        check_span(&start, &end).map_err(|e| e.to_string())?;
        Ok((start, end))
    }

    /// A new event of what is typed.
    pub fn new_event(&self) -> Result<NewEvent, String> {
        let title = self.title.trim();
        if title.is_empty() {
            return Err(tr("An event needs a title."));
        }
        let (start, end) = self.span()?;
        let text = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
        Ok(NewEvent {
            calendar_id: self.calendar_id.clone(),
            title: title.to_owned(),
            start,
            end,
            location: text(&self.location),
            notes: text(&self.notes),
        })
    }

    /// What changed from `was`, the event's own draft: only that is sent. An emptied place or notes clear it.
    pub fn change(&self, was: &Draft) -> Result<EventChange, String> {
        let title = self.title.trim();
        if title.is_empty() {
            return Err(tr("An event needs a title."));
        }
        let mut change = EventChange::default();
        if title != was.title.trim() {
            change.title = Some(title.to_owned());
        }
        let span = self.span()?;
        let moved = self.all_day != was.all_day
            || self.start_day.trim() != was.start_day
            || self.end_day.trim() != was.end_day
            || (!self.all_day
                && (self.start_clock.trim() != was.start_clock || self.end_clock.trim() != was.end_clock));
        if moved {
            change.start = Some(span.0);
            change.end = Some(span.1);
        }
        if self.location.trim() != was.location.trim() {
            change.location = Some(self.location.trim().to_owned());
        }
        if self.notes.trim() != was.notes.trim() {
            change.notes = Some(self.notes.trim().to_owned());
        }
        Ok(change)
    }
}

/// A day's field, with a button that opens a month to pick it from.
fn day_field(text: &str) -> (gtk::Box, gtk::Entry) {
    let entry = gtk::Entry::builder()
        .text(text)
        .width_chars(11)
        .max_width_chars(11)
        .build();
    entry.set_placeholder_text(Some("YYYY-MM-DD"));
    let month = gtk::Calendar::new();
    let popover = gtk::Popover::builder().child(&month).build();
    let pick = gtk::MenuButton::builder()
        .icon_name(omui::icons::name::CALENDAR)
        .popover(&popover)
        .css_classes(["flat"])
        .build();
    i18n::bind_tooltip(&pick, "Pick a day");
    let (e, p) = (entry.downgrade(), popover.downgrade());
    popover.connect_show({
        let (e, m) = (entry.downgrade(), month.downgrade());
        move |_| {
            let (Some(e), Some(m)) = (e.upgrade(), m.upgrade()) else {
                return;
            };
            if let Ok(d) = Date::strptime("%Y-%m-%d", e.text().trim())
                && let Ok(when) =
                    gtk::glib::DateTime::from_local(d.year().into(), d.month().into(), d.day().into(), 12, 0, 0.0)
            {
                #[allow(deprecated)] // `set_date` is GTK 4.20's, newer than some Omarchy rings have.
                m.select_day(&when);
            }
        }
    });
    month.connect_day_selected(move |m| {
        let picked = m.date();
        if let (Some(e), Some(p)) = (e.upgrade(), p.upgrade())
            && p.is_visible()
        {
            e.set_text(&format!(
                "{:04}-{:02}-{:02}",
                picked.year(),
                picked.month(),
                picked.day_of_month()
            ));
            p.popdown();
        }
    });
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    line.append(&entry);
    line.append(&pick);
    (line, entry)
}

fn clock_field(text: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder()
        .text(text)
        .width_chars(6)
        .max_width_chars(6)
        .build();
    entry.set_placeholder_text(Some("HH:MM"));
    entry
}

/// The dialog's fields, read back into a draft.
struct Fields {
    title: gtk::Entry,
    calendar: Option<(gtk::DropDown, Vec<String>)>,
    all_day: gtk::Switch,
    start_day: gtk::Entry,
    start_clock: gtk::Entry,
    end_day: gtk::Entry,
    end_clock: gtk::Entry,
    location: gtk::Entry,
    notes: gtk::TextView,
}

impl Fields {
    fn draft(&self, base: &Draft) -> Draft {
        let buffer = self.notes.buffer();
        Draft {
            title: self.title.text().to_string(),
            calendar_id: self
                .calendar
                .as_ref()
                .and_then(|(d, ids)| ids.get(d.selected() as usize).cloned())
                .unwrap_or_else(|| base.calendar_id.clone()),
            all_day: self.all_day.is_active(),
            start_day: self.start_day.text().to_string(),
            start_clock: self.start_clock.text().to_string(),
            end_day: self.end_day.text().to_string(),
            end_clock: self.end_clock.text().to_string(),
            location: self.location.text().to_string(),
            notes: buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string(),
        }
    }
}

/// Opens the dialog over the window: a new event when `event` is none, else a change to it.
pub fn open(window: &Rc<Window>, draft: Draft, event: Option<Event>) {
    let dialog = omui::Dialog::new(Some(""), None);
    if event.is_some() {
        dialog.set_heading_translated("Edit Event");
    } else {
        dialog.set_heading_translated("New Event");
    }
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();

    let (title_row, title) = omui::entry_row("", &draft.title);
    title_row.set_title_translated("Title");
    list.append(&title_row.widget);

    let calendar = if event.is_none() {
        let calendars = window.writable_calendars();
        let names = gtk::StringList::new(&calendars.iter().map(|c| c.name.as_str()).collect::<Vec<_>>());
        let at = calendars.iter().position(|c| c.id == draft.calendar_id).unwrap_or(0) as u32;
        let (row, dropdown) = omui::combo_row("", "", &names, at);
        row.set_title_translated("Calendar");
        list.append(&row.widget);
        Some((dropdown, calendars.into_iter().map(|c| c.id).collect()))
    } else {
        let row = omui::Row::new("", &event.as_ref().map(|e| e.calendar.clone()).unwrap_or_default()).property();
        row.set_title_translated("Calendar");
        list.append(&row.widget);
        None
    };

    let (all_day_row, all_day) = omui::switch_row("", "", draft.all_day);
    all_day_row.set_title_translated("All day");
    list.append(&all_day_row.widget);

    let (start_line, start_day) = day_field(&draft.start_day);
    let start_clock = clock_field(&draft.start_clock);
    start_line.append(&start_clock);
    let start_row = omui::Row::new("", "");
    start_row.set_title_translated("Starts");
    start_row.add_suffix(&start_line);
    list.append(&start_row.widget);

    let (end_line, end_day) = day_field(&draft.end_day);
    let end_clock = clock_field(&draft.end_clock);
    end_line.append(&end_clock);
    let end_row = omui::Row::new("", "");
    end_row.set_title_translated("Ends");
    end_row.add_suffix(&end_line);
    list.append(&end_row.widget);

    let clocks = [start_clock.clone(), end_clock.clone()];
    let sync = move |on: bool| {
        for c in &clocks {
            c.set_visible(!on);
        }
    };
    sync(draft.all_day);
    all_day.connect_active_notify(move |s| sync(s.is_active()));

    // A start moved moves the end with it, the event's length kept, while both read.
    let length = Rc::new(RefCell::new(draft.span().ok()));
    for entry in [&start_day, &start_clock] {
        let (sd, sc, ed, ec, ad) = (
            start_day.downgrade(),
            start_clock.downgrade(),
            end_day.downgrade(),
            end_clock.downgrade(),
            all_day.downgrade(),
        );
        let length = length.clone();
        entry.connect_changed(move |_| {
            let (Some(sd), Some(sc), Some(ed), Some(ec), Some(ad)) =
                (sd.upgrade(), sc.upgrade(), ed.upgrade(), ec.upgrade(), ad.upgrade())
            else {
                return;
            };
            let Some((was_start, was_end)) = *length.borrow() else {
                return;
            };
            let probe = Draft {
                all_day: ad.is_active(),
                start_day: sd.text().into(),
                start_clock: sc.text().into(),
                end_day: sd.text().into(),
                end_clock: sc.text().into(),
                ..Draft::new(ZonedDateTime::now().date(), "")
            };
            let today = ZonedDateTime::now().date();
            let Ok(start) = time::parse_date(&probe.start_day, today).and_then(|d| {
                if probe.all_day {
                    Ok(Time::Date(d))
                } else {
                    read_clock(&probe.start_clock)
                        .ok_or_else(|| icloud_calendar::Error::usage("time"))
                        .and_then(|t| time::local_instant(d, t).map(Time::At))
                }
            }) else {
                return;
            };
            let (_, end) = icloud_calendar::types::moved_span((was_start, was_end), start);
            if end.is_date() != start.is_date() {
                return;
            }
            match end {
                Time::At(t) => {
                    let local = t.to_zoned_datetime(TimeZone::system());
                    ed.set_text(&day(local.date()));
                    ec.set_text(&clock(local.time()));
                }
                Time::Date(d) => ed.set_text(&day(d.yesterday().unwrap_or(d).max(start.local_date()))),
            }
            *length.borrow_mut() = Some((start, end));
        });
    }

    let (location_row, location) = omui::entry_row("", &draft.location);
    location_row.set_title_translated("Location");
    list.append(&location_row.widget);

    let notes = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    notes.buffer().set_text(&draft.notes);
    notes.update_property(&[gtk::accessible::Property::Label(&tr("Notes"))]);
    let notes_frame = gtk::ScrolledWindow::builder()
        .child(&notes)
        .min_content_height(90)
        .max_content_height(200)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .css_classes(["card", "notes-field"])
        .margin_top(12)
        .build();
    let notes_label = omui::label(&tr("Notes"), "caption");
    notes_label.add_css_class("dim-label");
    notes_label.set_margin_top(12);

    let problem = omui::label("", "error");
    problem.set_wrap(true);
    problem.set_visible(false);
    problem.set_margin_top(10);
    // What was wrong goes once the title is typed in again.
    let hide = problem.downgrade();
    title.connect_changed(move |_| {
        if let Some(problem) = hide.upgrade() {
            problem.set_visible(false);
        }
    });

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&list);
    body.append(&notes_label);
    body.append(&notes_frame);
    body.append(&problem);
    dialog.set_extra_child(Some(body.upcast_ref()));
    dialog.set_content_size(460, -1);
    dialog.add_response("cancel", "");
    dialog.add_response("save", "");
    dialog.set_response_translated("cancel", "_Cancel");
    dialog.set_response_translated("save", "_Save");
    dialog.set_response_appearance("save", omui::Appearance::Suggested);
    dialog.set_default_response("save");
    dialog.set_response_closes("save", false);

    let fields = Rc::new(Fields {
        title,
        calendar,
        all_day,
        start_day,
        start_clock,
        end_day,
        end_clock,
        location,
        notes,
    });
    let weak = Rc::downgrade(window);
    let base = draft.clone();
    let title = fields.title.clone();
    dialog.connect_response(move |dialog, response| {
        let Some(window) = weak.upgrade() else { return };
        let now = fields.draft(&base);
        match response {
            "save" => save(&window, dialog, &problem, &base, &now, event.as_ref()),
            _ if now != base => discard(&window, dialog),
            _ => {}
        }
    });
    dialog.present(window.widget());
    title.grab_focus();
}

/// Writes what the dialog holds to iCloud, the dialog held open and still until iCloud answers.
fn save(
    window: &Rc<Window>,
    dialog: &omui::Dialog,
    problem: &gtk::Label,
    base: &Draft,
    now: &Draft,
    event: Option<&Event>,
) {
    let say = {
        let problem = problem.clone();
        move |text: &str| {
            problem.set_text(text);
            problem.set_visible(true);
        }
    };
    let write: Box<dyn FnOnce() -> icloud_calendar::Result<()> + Send> = match event {
        None => match now.new_event() {
            Ok(new) => {
                let icloud = window.icloud();
                Box::new(move || icloud.create(&new).map(drop))
            }
            Err(e) => return say(&e),
        },
        Some(e) => match now.change(base) {
            Ok(change) if change.is_empty() => {
                dialog.force_close();
                return;
            }
            Ok(change) => {
                let (icloud, id) = (window.icloud(), e.id.clone());
                Box::new(move || icloud.update(&id, &change).map(drop))
            }
            Err(e) => return say(&e),
        },
    };
    problem.set_visible(false);
    dialog.set_can_close(false);
    dialog.set_response_enabled("save", false);
    dialog.set_response_enabled("cancel", false);
    let day = time::parse_date(&now.start_day, ZonedDateTime::now().date()).ok();
    let (title, added) = (now.title.trim().to_owned(), event.is_none());
    let (weak, dialog) = (Rc::downgrade(window), dialog.clone());
    background(write, move |done| {
        let Some(window) = weak.upgrade() else { return };
        dialog.set_can_close(true);
        dialog.set_response_enabled("save", true);
        dialog.set_response_enabled("cancel", true);
        match done {
            Ok(Ok(())) => {
                dialog.force_close();
                let message = if added {
                    tr!("Added “{}”", title)
                } else {
                    tr!("Saved “{}”", title)
                };
                window.written(&message, day);
            }
            Ok(Err(e)) => {
                if matches!(
                    e,
                    icloud_calendar::Error::Session(
                        icloud_session::Error::SignInRequired | icloud_session::Error::Http { status: 401 | 421, .. }
                    )
                ) {
                    window.failed(&e);
                }
                say(&tr!("Couldn't save: {}", e));
            }
            Err(e) => say(&e),
        }
    });
}

/// Asks before changes are lost: discarding loses them, keeping shows the dialog again as it was.
fn discard(window: &Rc<Window>, editor: &omui::Dialog) {
    let ask = omui::Dialog::new(Some(""), Some(""));
    ask.set_heading_translated("Discard changes?");
    ask.set_body_translated("What you typed in this event is not saved.");
    ask.add_response("keep", "");
    ask.add_response("discard", "");
    ask.set_response_translated("keep", "_Keep Editing");
    ask.set_response_translated("discard", "_Discard");
    ask.set_response_appearance("discard", omui::Appearance::Destructive);
    ask.set_close_response("keep");
    ask.set_default_response("keep");
    let (weak, editor) = (Rc::downgrade(window), editor.clone());
    ask.connect_response(move |_, response| {
        if response != "discard"
            && let Some(window) = weak.upgrade()
        {
            editor.present(window.widget());
        }
    });
    ask.present(window.widget());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        Draft {
            title: "Dentist".into(),
            calendar_id: "home".into(),
            all_day: false,
            start_day: "2026-12-07".into(),
            start_clock: "10:00".into(),
            end_day: "2026-12-07".into(),
            end_clock: "11:00".into(),
            location: String::new(),
            notes: String::new(),
        }
    }

    #[test]
    fn a_draft_reads_as_an_event_or_says_what_is_wrong() {
        let new = draft().new_event().unwrap();
        assert!(matches!(new.start, Time::At(_)));
        assert_eq!(new.location, None);
        let all_day = Draft {
            all_day: true,
            end_day: "2026-12-09".into(),
            ..draft()
        };
        let (s, e) = all_day.span().unwrap();
        assert_eq!(
            (s, e),
            (
                Time::Date(jiff::civil::date(2026, 12, 7)),
                Time::Date(jiff::civil::date(2026, 12, 10))
            )
        );
        assert!(
            Draft {
                title: " ".into(),
                ..draft()
            }
            .new_event()
            .is_err()
        );
        assert!(
            Draft {
                end_clock: "09:00".into(),
                ..draft()
            }
            .span()
            .is_err()
        );
        assert!(
            Draft {
                start_clock: "9am".into(),
                ..draft()
            }
            .span()
            .is_err()
        );
        assert!(
            Draft {
                start_day: "someday".into(),
                ..draft()
            }
            .span()
            .is_err()
        );
    }

    #[test]
    fn a_change_sends_only_what_changed() {
        let was = draft();
        assert!(was.change(&was).unwrap().is_empty());
        let moved = Draft {
            start_clock: "12:00".into(),
            end_clock: "13:00".into(),
            ..draft()
        }
        .change(&was)
        .unwrap();
        assert!(moved.moves() && moved.title.is_none() && moved.location.is_none());
        let placed = Draft {
            location: "Harbour St".into(),
            ..draft()
        }
        .change(&was)
        .unwrap();
        assert_eq!(placed.location.as_deref(), Some("Harbour St"));
        assert!(!placed.moves());
    }
}
