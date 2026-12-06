//! What the window shows of the events: a month, a week, a day, a two-week agenda, and the results of a search. Each
//! is built anew from the events of its days, in the language of the moment, and hands what is done with it (an event
//! opened, a day gone to) to the window through [`Act`].
//!
//! An event is a button with its calendar's colour (a class `cal-<n>` the window's stylesheet colours, see
//! `Window::colours`), its title, and its time, unless it is all day.

use std::rc::Rc;

use chrono::{Datelike, Local, NaiveDate, Weekday};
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

/// The day weeks start on: the locale's, as glibc says it (`first_weekday` from `week-1stday`), which is what
/// `GtkCalendar` goes by, so that the month in the sidebar and the views start their weeks on one day. Elsewhere,
/// Monday.
pub fn week_start() -> Weekday {
    static START: std::sync::OnceLock<Weekday> = std::sync::OnceLock::new();
    *START.get_or_init(locale_week_start)
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn locale_week_start() -> Weekday {
    // glibc's `_NL_TIME_WEEK_1STDAY` and `_NL_TIME_FIRST_WEEKDAY`, which the libc crate does not name.
    const WEEK_1STDAY: libc::nl_item = 0x20066;
    const FIRST_WEEKDAY: libc::nl_item = 0x20068;
    // SAFETY: nl_langinfo returns a pointer into the locale's data (for `week-1stday` the number itself, as a
    // pointer-sized word), valid until the locale changes; it is read here and not kept.
    let (origin, first) = unsafe {
        let origin = libc::nl_langinfo(WEEK_1STDAY) as usize as u32;
        let first = libc::nl_langinfo(FIRST_WEEKDAY);
        (origin, if first.is_null() { 1 } else { *first as u8 })
    };
    // `week-1stday` is a Sunday (19971130) or a Monday (19971201); `first_weekday` counts from it, 1 being it.
    let origin = if origin == 19971201 { 1 } else { 0 };
    let sunday_based = (origin + u32::from(first.clamp(1, 7)) - 1) % 7;
    (0..sunday_based).fold(Weekday::Sun, |day, _| day.succ())
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn locale_week_start() -> Weekday {
    Weekday::Mon
}

/// The first day of the week `d` falls in, weeks starting on `start`.
pub fn first_of_week(d: NaiveDate, start: Weekday) -> NaiveDate {
    let back = (d.weekday().num_days_from_sunday() + 7 - start.num_days_from_sunday()) % 7;
    d - chrono::Days::new(u64::from(back))
}

/// The first day of the week `d` falls in, as weeks start here.
pub fn week_first(d: NaiveDate) -> NaiveDate {
    first_of_week(d, week_start())
}

/// The first day of the six weeks the month of `d` is shown in.
pub fn month_grid_start(d: NaiveDate) -> NaiveDate {
    week_first(d.with_day(1).unwrap_or(d))
}

/// The first day and the number of days `view` shows around `anchor`.
pub fn span(view: View, anchor: NaiveDate) -> (NaiveDate, u32) {
    match view {
        View::Day => (anchor, 1),
        View::Week => (week_first(anchor), 7),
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

/// A time of day in a month's day, short: "9a", "9:30p" where the language's clock runs to 12 hours, "9:00" where
/// it runs to 24.
pub fn short_clock(t: &Time) -> String {
    let Time::At(t) = t else { return String::new() };
    let Ok(when) = glib::DateTime::from_unix_local(t.timestamp()) else {
        return String::new();
    };
    let (hour, minute) = (when.hour(), when.minute());
    if twelve_hours() {
        let mark = i18n::format_datetime(&when, "%p").to_lowercase().chars().next();
        let h = if hour % 12 == 0 { 12 } else { hour % 12 };
        let m = if minute > 0 {
            format!(":{minute:02}")
        } else {
            String::new()
        };
        format!("{h}{m}{}", mark.map(String::from).unwrap_or_default())
    } else {
        format!("{hour}:{minute:02}")
    }
}

/// Whether the language's clock runs to 12 hours: what it writes for three in the afternoon has no 15 in it.
fn twelve_hours() -> bool {
    glib::DateTime::from_local(2001, 1, 1, 15, 0, 0.0)
        .map(|when| !i18n::format_time_short(&when).contains("15"))
        .unwrap_or(false)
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
    /// A month's days are wide enough for a timed event's time beside its title.
    pub chip_times: bool,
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
            Size::Line(day) => {
                // The title first, with the room; the time after it, short, on the day a timed event starts, while
                // the days are wide enough for both.
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                let name = line(&e.title, "event-title");
                name.set_hexpand(true);
                row.append(&name);
                if !e.all_day && self.chip_times && e.start.local_date() == day {
                    // Ellipsized too, so that it asks no width of a window being made narrower: the title gives up
                    // its room first, and below the width the times need they are left out.
                    row.append(&line(&short_clock(&e.start), "event-time"));
                }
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

    /// The month `anchor` is in: six weeks from the start of the week of its first day, a day's first events in each,
    /// and "+N more" for the rest, which goes to that day.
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
                cell.append(&self.event(e, Size::Line(day)));
            }
            if todays.len() > MONTH_CHIPS {
                let text = tr!("+{} more", todays.len() - MONTH_CHIPS);
                let more = self.day_button(day, &text, "more");
                more.update_property(&[
                    gtk::accessible::Property::Label(&text),
                    gtk::accessible::Property::Description(&day_text(day, "%A %-d %B")),
                ]);
                cell.append(&more);
            }
            grid.attach(&cell, (i % 7) as i32, (i / 7) as i32 + 1, 1, 1);
        }
        grid.upcast()
    }

    /// The week `anchor` is in, from the day weeks start on: a column a day, its all-day events first.
    pub fn week(&self, events: &[Event], anchor: NaiveDate, today: NaiveDate) -> gtk::Widget {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.set_homogeneous(true);
        row.add_css_class("week");
        let start = week_first(anchor);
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
    /// In a month's day.
    Line(NaiveDate),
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
        assert_eq!(span(View::Week, sunday), (week_first(sunday), 7));
        assert_eq!(span(View::Month, sunday), (week_first(d(2026, 12, 1)), 42));
        assert_eq!(span(View::Agenda, sunday), (sunday, 14));
        assert_eq!(step(View::Month, d(2026, 1, 31), 1), Some(d(2026, 2, 1)));
        assert_eq!(step(View::Month, d(2026, 1, 31), -1), Some(d(2025, 12, 1)));
        assert_eq!(step(View::Week, sunday, -1), Some(d(2026, 11, 29)));
        assert_eq!(step(View::Agenda, sunday, 1), Some(d(2026, 12, 20)));
        for v in View::ALL {
            assert_eq!(View::from_key(v.key()), Some(v));
        }
    }

    #[test]
    fn a_week_starts_on_the_day_the_locale_says() {
        let (sunday, wednesday) = (d(2026, 12, 6), d(2026, 12, 9));
        assert_eq!(first_of_week(wednesday, Weekday::Mon), d(2026, 12, 7));
        assert_eq!(first_of_week(wednesday, Weekday::Sun), sunday);
        assert_eq!(first_of_week(wednesday, Weekday::Sat), d(2026, 12, 5));
        assert_eq!(first_of_week(sunday, Weekday::Mon), d(2026, 11, 30));
        assert_eq!(first_of_week(sunday, Weekday::Sun), sunday);
        // The C locale, which a test runs in (nothing set the locale): weeks start on Sunday, as GtkCalendar's do.
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        assert_eq!(week_start(), Weekday::Sun);
    }
}
