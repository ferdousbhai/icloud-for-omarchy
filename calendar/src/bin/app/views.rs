//! What the window shows of the events: a month, a week, a day, a two-week agenda, and the results of a search. Each
//! is built anew from the events of its days, in the language of the moment, and hands what is done with it (an event
//! opened, a day gone to) to the window through [`Act`].
//!
//! An event is a button with its calendar's colour (a class `cal-<n>` the window's stylesheet colours, see
//! `Window::colours`), its title, and its time, unless it is all day.

use std::rc::Rc;

use chrono::{Datelike, Local, NaiveDate};
use gtk::glib;
use gtk::prelude::*;
use icloud_calendar::{Event, Range, Time};
use omui::{i18n, tr};

/// The views, as the switcher and the settings name them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Day,
    Week,
    Month,
    Agenda,
}

impl View {
    pub const ALL: [View; 4] = [View::Day, View::Week, View::Month, View::Agenda];

    /// Its name in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            View::Day => "day",
            View::Week => "week",
            View::Month => "month",
            View::Agenda => "agenda",
        }
    }

    pub fn from_key(key: &str) -> Option<View> {
        View::ALL.into_iter().find(|v| v.key() == key)
    }
}

/// How many days the agenda shows from its first.
pub const AGENDA_DAYS: u32 = 14;
/// The events a day of the month shows before "+N more".
const MONTH_CHIPS: usize = 3;

/// What a view asks of the window.
pub enum Act {
    /// Show the event in full.
    Open(Event),
    /// Show this day alone.
    Day(NaiveDate),
}

/// The window's handler of what a view asks.
pub type OnAct = Rc<dyn Fn(Act)>;

/// The Monday of the week `d` falls in.
pub fn monday(d: NaiveDate) -> NaiveDate {
    d - chrono::Days::new(u64::from(d.weekday().num_days_from_monday()))
}

/// The first day of the six weeks the month of `d` is shown in.
pub fn month_grid_start(d: NaiveDate) -> NaiveDate {
    monday(d.with_day(1).unwrap_or(d))
}

/// The first day and the number of days `view` shows around `anchor`.
pub fn span(view: View, anchor: NaiveDate) -> (NaiveDate, u32) {
    match view {
        View::Day => (anchor, 1),
        View::Week => (monday(anchor), 7),
        View::Month => (month_grid_start(anchor), 42),
        View::Agenda => (anchor, AGENDA_DAYS),
    }
}

/// The days moved by one step back or ahead in `view`.
pub fn step(view: View, anchor: NaiveDate, by: i32) -> Option<NaiveDate> {
    match view {
        View::Day => anchor.checked_add_signed(chrono::Duration::days(i64::from(by))),
        View::Week => anchor.checked_add_signed(chrono::Duration::days(7 * i64::from(by))),
        View::Agenda => anchor.checked_add_signed(chrono::Duration::days(i64::from(AGENDA_DAYS) * i64::from(by))),
        View::Month => {
            let first = anchor.with_day(1)?;
            let months = chrono::Months::new(by.unsigned_abs());
            if by < 0 {
                first.checked_sub_months(months)
            } else {
                first.checked_add_months(months)
            }
        }
    }
}

/// A day as the language writes it, by a `strftime` format: `%A` and `%B` are its names of the day and the month.
pub fn day_text(day: NaiveDate, format: &str) -> String {
    glib::DateTime::from_local(day.year(), day.month() as i32, day.day() as i32, 12, 0, 0.0)
        .map(|when| i18n::format_datetime(&when, format))
        .unwrap_or_else(|_| day.to_string())
}

/// A time of day as the language writes it on a clock; nothing for a date.
pub fn clock(t: &Time) -> String {
    match t {
        Time::At(t) => glib::DateTime::from_unix_local(t.timestamp())
            .map(|when| i18n::format_time_short(&when))
            .unwrap_or_default(),
        Time::Date(_) => String::new(),
    }
}

/// When an event is, as its button and its details say it: "10:00 – 11:00", "All day", "All day, until Wed 9".
pub fn when(e: &Event) -> String {
    if e.all_day {
        let last = e.end.local_date() - chrono::Days::new(1);
        if last > e.start.local_date() {
            tr!("All day, until {}", day_text(last, "%a %-d %b"))
        } else {
            tr("All day")
        }
    } else if e.start.local_date() != e.end.local_date() {
        format!(
            "{} {} – {} {}",
            day_text(e.start.local_date(), "%a %-d"),
            clock(&e.start),
            day_text(e.end.local_date(), "%a %-d"),
            clock(&e.end)
        )
    } else {
        format!("{} – {}", clock(&e.start), clock(&e.end))
    }
}

/// The period a view shows, as its title says it: shorter in a narrow window.
pub fn period(view: View, anchor: NaiveDate, compact: bool) -> String {
    match (view, compact) {
        (View::Day, false) => day_text(anchor, "%A %-d %B %Y"),
        (View::Day, true) => day_text(anchor, "%a %-d %b"),
        (View::Month, false) => day_text(anchor, "%B %Y"),
        (View::Month, true) => day_text(anchor, "%b %Y"),
        (View::Week | View::Agenda, _) => {
            let (first, days) = span(view, anchor);
            let last = first + chrono::Days::new(u64::from(days - 1));
            let end = if compact { "%-d %b" } else { "%-d %b %Y" };
            format!("{} – {}", day_text(first, "%-d %b"), day_text(last, end))
        }
    }
}

/// The events that fall on `day`, in their order (all-day first).
fn on_day(events: &[Event], day: NaiveDate) -> Vec<&Event> {
    let range = Range::day(day);
    let mut out: Vec<&Event> = events.iter().filter(|e| range.overlaps(&e.start, &e.end)).collect();
    out.sort_by_key(|e| (!e.all_day, e.start.instant(), e.title.to_lowercase()));
    out
}

/// A label that ends in an ellipsis when it has no room.
fn line(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    if !class.is_empty() {
        label.add_css_class(class);
    }
    label
}

/// The class of a calendar's colour, by its ID.
pub type ClassOf = Box<dyn Fn(&str) -> Option<String>>;

/// What makes the buttons of the events: the calendars' colour classes, and where a click goes.
pub struct Painter {
    /// The class of an event's calendar (`cal-<n>`), when it has a colour.
    pub class_of: ClassOf,
    pub on_act: OnAct,
    /// A narrow window: a month's events show their titles alone.
    pub compact: bool,
}

impl Painter {
    /// An event's button. `size` is what it shows: in a month's day only a line, in a week the time and the place
    /// too, in a day or a list the calendar as well.
    fn event(&self, e: &Event, size: Size) -> gtk::Button {
        let button = gtk::Button::new();
        button.add_css_class("event");
        if e.all_day {
            button.add_css_class("all-day");
        }
        if let Some(class) = (self.class_of)(&e.calendar_id) {
            button.add_css_class(&class);
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let title = if e.recurring {
            format!("{} ↻", e.title)
        } else {
            e.title.clone()
        };
        match size {
            Size::Line => {
                // The title first; the time beside it while the window has room for both.
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                if !e.all_day && !self.compact {
                    row.append(&line(&clock(&e.start), "event-time"));
                }
                row.append(&line(&e.title, "event-title"));
                body.append(&row);
                button.add_css_class("chip");
            }
            Size::Card | Size::Full => {
                body.append(&line(&title, "event-title"));
                let mut meta = when(e);
                if size == Size::Full {
                    meta = format!("{meta} · {}", e.calendar);
                }
                body.append(&line(&meta, "meta"));
                if let Some(place) = &e.location {
                    body.append(&line(place, "meta"));
                }
            }
        }
        button.set_child(Some(&body));
        let about = format!("{} · {}", when(e), e.calendar);
        button.set_tooltip_text(Some(&format!("{} · {about}", e.title)));
        // Named by its title, which is what is looked for; when it is and its calendar are its description.
        button.update_property(&[
            gtk::accessible::Property::Label(&e.title),
            gtk::accessible::Property::Description(&about),
        ]);
        let (event, on_act) = (e.clone(), self.on_act.clone());
        button.connect_clicked(move |_| on_act(Act::Open(event.clone())));
        button
    }

    /// A button that goes to one day: a day's number in the month, a day's head in the week.
    fn day_button(&self, day: NaiveDate, text: &str, class: &str) -> gtk::Button {
        // Its text gives way to an ellipsis, so that a narrow window still has room for a month.
        let button = gtk::Button::builder().child(&line(text, "")).build();
        button.add_css_class("flat");
        button.add_css_class(class);
        button.set_halign(gtk::Align::Start);
        button.set_tooltip_text(Some(&day_text(day, "%A %-d %B")));
        let on_act = self.on_act.clone();
        button.connect_clicked(move |_| on_act(Act::Day(day)));
        button
    }

    /// The month `anchor` is in: six weeks from the Monday on or before its first day, a day's first events in each.
    pub fn month(&self, events: &[Event], anchor: NaiveDate, today: NaiveDate) -> gtk::Widget {
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(false)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["month-grid"])
            .build();
        let start = month_grid_start(anchor);
        for i in 0..7u64 {
            let head = line(&day_text(start + chrono::Days::new(i), "%a"), "weekday-head");
            grid.attach(&head, i as i32, 0, 1, 1);
        }
        for i in 0..42u64 {
            let day = start + chrono::Days::new(i);
            let cell = gtk::Box::new(gtk::Orientation::Vertical, 0);
            cell.add_css_class("month-day");
            cell.set_vexpand(true);
            omui::set_class(&cell, "other-month", day.month() != anchor.month());
            omui::set_class(&cell, "today", day == today);
            let number = if day.day() == 1 {
                day_text(day, "%-d %b")
            } else {
                day.day().to_string()
            };
            cell.append(&self.day_button(day, &number, "day-number"));
            let todays = on_day(events, day);
            for e in todays.iter().take(MONTH_CHIPS) {
                cell.append(&self.event(e, Size::Line));
            }
            if todays.len() > MONTH_CHIPS {
                let more = self.day_button(day, &tr!("{} more", todays.len() - MONTH_CHIPS), "more");
                cell.append(&more);
            }
            grid.attach(&cell, (i % 7) as i32, (i / 7) as i32 + 1, 1, 1);
        }
        grid.upcast()
    }

    /// The week `anchor` is in, Monday to Sunday: a column a day, its all-day events first.
    pub fn week(&self, events: &[Event], anchor: NaiveDate, today: NaiveDate) -> gtk::Widget {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.set_homogeneous(true);
        row.add_css_class("week");
        let start = monday(anchor);
        for i in 0..7u64 {
            let day = start + chrono::Days::new(i);
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            column.add_css_class("week-day");
            omui::set_class(&column, "today", day == today);
            column.append(&self.day_button(day, &day_text(day, "%a %-d"), "day-head"));
            for e in on_day(events, day) {
                column.append(&self.event(e, Size::Card));
            }
            row.append(&column);
        }
        row.upcast()
    }

    /// One day: its events in full, or that it has none.
    pub fn day(&self, events: &[Event], day: NaiveDate) -> gtk::Widget {
        let todays = on_day(events, day);
        if todays.is_empty() {
            let empty = omui::EmptyState::new(Some(omui::icons::name::CALENDAR), &tr("No Events"), None).compact();
            return empty.widget.clone().upcast();
        }
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("agenda");
        for e in todays {
            list.append(&self.event(e, Size::Full));
        }
        omui::clamp(&list, 760)
    }

    /// The agenda: the days from `anchor` on that have events, each under its name.
    pub fn agenda(&self, events: &[Event], anchor: NaiveDate) -> gtk::Widget {
        let days = (0..u64::from(AGENDA_DAYS)).filter_map(|i| anchor.checked_add_days(chrono::Days::new(i)));
        self.listed(
            days.map(|d| (d, on_day(events, d))).collect(),
            &tr("No events in these two weeks."),
        )
    }

    /// What a search found, under the days they start on, in the order given.
    pub fn found(&self, events: &[Event]) -> gtk::Widget {
        let mut days: Vec<(NaiveDate, Vec<&Event>)> = Vec::new();
        for e in events {
            let day = e.start.local_date();
            match days.last_mut() {
                Some((d, list)) if *d == day => list.push(e),
                _ => days.push((day, vec![e])),
            }
        }
        self.listed(days, &tr("Nothing found."))
    }

    fn listed(&self, days: Vec<(NaiveDate, Vec<&Event>)>, none: &str) -> gtk::Widget {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("agenda");
        let this_year = Local::now().year();
        let mut any = false;
        for (day, todays) in days {
            if todays.is_empty() {
                continue;
            }
            any = true;
            let format = if day.year() == this_year {
                "%A %-d %B"
            } else {
                "%A %-d %B %Y"
            };
            list.append(&line(&day_text(day, format), "agenda-day"));
            for e in todays {
                list.append(&self.event(e, Size::Full));
            }
        }
        if !any {
            list.append(&line(none, "status-line"));
        }
        omui::clamp(&list, 760)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Size {
    Line,
    Card,
    Full,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn each_view_shows_its_days_and_steps_by_them() {
        // Sunday 6 December 2026.
        let sunday = d(2026, 12, 6);
        assert_eq!(span(View::Day, sunday), (sunday, 1));
        assert_eq!(span(View::Week, sunday), (d(2026, 11, 30), 7));
        assert_eq!(span(View::Month, sunday), (d(2026, 11, 30), 42));
        assert_eq!(span(View::Agenda, sunday), (sunday, 14));
        assert_eq!(step(View::Month, d(2026, 1, 31), 1), Some(d(2026, 2, 1)));
        assert_eq!(step(View::Month, d(2026, 1, 31), -1), Some(d(2025, 12, 1)));
        assert_eq!(step(View::Week, sunday, -1), Some(d(2026, 11, 29)));
        assert_eq!(step(View::Agenda, sunday, 1), Some(d(2026, 12, 20)));
        for v in View::ALL {
            assert_eq!(View::from_key(v.key()), Some(v));
        }
    }
}
