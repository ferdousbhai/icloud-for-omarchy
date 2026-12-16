//! The main window: the calendars in a sidebar (each with its colour and a box that shows or hides its events, a
//! search over a year back and a year ahead, and a month to pick a day from), and the events of a day, a week, a month
//! or a two-week agenda beside it. An event opens in a dialog with what iCloud holds of it, where it is changed or
//! deleted; Ctrl+N adds one. Events are read from iCloud as a period is shown, again every [`REFRESH_SECS`] while the
//! window is, and after every change; nothing of them is kept on this computer. Notifications are not the window's
//! job: the package's timer sends them whether it is open or not.
//!
//! Its text is in Omarchy's language and follows a switch at once; the events' titles and the calendars' names are
//! the user's, never translated. What the library says when something fails (a sign-in, an event changed elsewhere)
//! is English, as the command line says it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gio, glib};
use jiff::civil::Date;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use serde::{Deserialize, Serialize};

use icloud_app_ui::{SignInBanner, sign_in_ask};
use icloud_calendar::icloud::ICloud;
use icloud_calendar::{Calendar, Error, Event, EventDetail, Range, soonest_first};
use omui::icons::name;
use omui::{background, i18n, tr};

use crate::editor;
use crate::views::{self, Act, Painter, View};

/// How often the shown events are read again while the window is on screen.
const REFRESH_SECS: u32 = 300;
/// The width of the days below which they are drawn for a narrow window.
const NARROW_PX: i32 = 640;
/// The width of the days below which a month's events show their titles alone: a day under a hundred pixels.
const CHIP_TIMES_PX: i32 = 700;
/// How long typing in the search waits before it looks.
const SEARCH_DELAY_MS: u64 = 350;

/// What the window keeps between runs: the view, and the calendars hidden. In
/// `$XDG_CONFIG_HOME/icloud-calendar/window.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    view: Option<String>,
    #[serde(default)]
    hidden: BTreeSet<String>,
}

fn settings_path() -> PathBuf {
    glib::user_config_dir().join(super::NAME).join("window.json")
}

pub struct Window {
    window: gtk::ApplicationWindow,
    shell: Rc<omui::Shell>,
    banner: SignInBanner,
    split: omui::Split,
    period: gtk::Label,
    /// The bar over the days, the gap that stands in for the period there in a narrow window, and the line under it
    /// that the period moves to then.
    bar: gtk::Box,
    gap: gtk::Box,
    period_line: gtk::Box,
    calendars_list: gtk::ListBox,
    month: gtk::Calendar,
    search: gtk::SearchEntry,
    content: gtk::ScrolledWindow,
    switcher: Vec<(View, gtk::ToggleButton)>,
    /// The calendars' colours, as classes `cal-<n>` of the events' buttons and the sidebar's boxes.
    colours: gtk::CssProvider,
    icloud: Arc<ICloud>,
    view: Cell<View>,
    anchor: Cell<Date>,
    calendars: RefCell<Vec<Calendar>>,
    hidden: RefCell<BTreeSet<String>>,
    /// The events of `loaded`, as last read.
    events: RefCell<Vec<Event>>,
    loaded: Cell<Option<Range>>,
    /// Bumped by every read, so that an answer for a period no longer asked for is dropped.
    generation: Cell<u64>,
    loading: Cell<bool>,
    /// What a search found, while there is one.
    found: RefCell<Option<Vec<Event>>>,
    search_generation: Cell<u64>,
    /// The month in the sidebar is being set from the window: its own signal is not a choice then.
    picking: Cell<bool>,
    /// The days have little room: shorter titles of the period, a month's events without their times.
    narrow: Cell<bool>,
    /// A month's days are too narrow for a timed event's time beside its title.
    no_chip_times: Cell<bool>,
    last_error: RefCell<Option<String>>,
}

impl Window {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let this = Rc::new_cyclic(|weak: &Weak<Window>| {
            let (w1, w2) = (weak.clone(), weak.clone());
            let banner = SignInBanner::new(
                sign_in_ask("Sign in to iCloud to see your calendars"),
                move || {
                    if let Some(this) = w1.upgrade() {
                        this.icloud.reset();
                        *this.last_error.borrow_mut() = None;
                        this.reload(true);
                    }
                },
                move |msg| {
                    if let Some(this) = w2.upgrade() {
                        this.shell.toast(&msg);
                    }
                },
            );
            build(app, banner)
        });
        let settings: Settings = icloud_app::store::read_json(&settings_path())
            .ok()
            .flatten()
            .unwrap_or_default();
        if let Some(view) = settings.view.as_deref().and_then(View::from_key) {
            this.view.set(view);
        }
        *this.hidden.borrow_mut() = settings.hidden;
        let keep_alive = RefCell::new(Some(this.clone()));
        this.window.connect_close_request(move |_| {
            keep_alive.borrow_mut().take();
            glib::Propagation::Proceed
        });
        this.connect();
        let weak = Rc::downgrade(&this);
        i18n::on_change(&this.window, move || {
            if let Some(this) = weak.upgrade() {
                this.render();
                this.show_calendars();
            }
        });
        this.sync_switcher();
        let weak = Rc::downgrade(&this);
        omui::on_narrow(&this.content, NARROW_PX, move |narrow| {
            if let Some(this) = weak.upgrade()
                && this.narrow.replace(narrow) != narrow
            {
                this.place_period(narrow);
                this.render();
            }
        });
        let weak = Rc::downgrade(&this);
        omui::on_narrow(&this.content, CHIP_TIMES_PX, move |narrow| {
            if let Some(this) = weak.upgrade()
                && this.no_chip_times.replace(narrow) != narrow
            {
                this.render();
            }
        });
        this.reload(false);
        let weak = Rc::downgrade(&this);
        glib::timeout_add_seconds_local(REFRESH_SECS, move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.window.is_visible() && !this.window.is_suspended() && !this.shell.dialog_open() {
                this.reload(true);
            }
            glib::ControlFlow::Continue
        });
        this
    }

    /// The period in the bar beside the buttons, or on a line of its own under them in a narrow window.
    fn place_period(&self, narrow: bool) {
        let from = if narrow { &self.bar } else { &self.period_line };
        from.remove(&self.period);
        if narrow {
            self.period_line.append(&self.period);
        } else {
            self.bar.insert_child_after(&self.period, Some(&self.gap));
        }
        self.gap.set_visible(narrow);
        self.period_line.set_visible(narrow);
    }

    pub fn present(&self) {
        self.window.present();
    }

    fn connect(self: &Rc<Self>) {
        let action = |name: &str, f: fn(&Rc<Window>)| {
            let a = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            });
            self.window.add_action(&a);
        };
        action("refresh", |this| {
            *this.last_error.borrow_mut() = None;
            this.reload(true);
        });
        action("new", |this| this.new_event());
        action("search", |this| {
            this.split.set_show_sidebar(true);
            this.search.grab_focus();
        });
        action("previous", |this| this.shift(-1));
        action("next", |this| this.shift(1));
        action("today", |this| this.go_to(ZonedDateTime::now().date()));

        for (view, button) in &self.switcher {
            let (weak, view) = (Rc::downgrade(self), *view);
            button.connect_toggled(move |b| {
                if let Some(this) = weak.upgrade()
                    && b.is_active()
                    && this.view.get() != view
                {
                    this.set_view(view);
                }
            });
        }

        let weak = Rc::downgrade(self);
        self.month.connect_day_selected(move |month| {
            let Some(this) = weak.upgrade() else { return };
            if this.picking.get() {
                return;
            }
            let picked = month.date();
            let day = || {
                Date::new(
                    i16::try_from(picked.year()).ok()?,
                    i8::try_from(picked.month()).ok()?,
                    i8::try_from(picked.day_of_month()).ok()?,
                )
                .ok()
            };
            if let Some(day) = day() {
                this.go_to(day);
            }
        });

        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.search_later();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_stop_search(move |entry| {
            entry.set_text("");
            if let Some(this) = weak.upgrade() {
                this.content.grab_focus();
            }
        });

        // Single keys, which do nothing while a text field has the keyboard: there they are text.
        let keys = omui::Keys::new(&self.window);
        let on = |key: &str, f: fn(&Rc<Window>)| {
            let weak = Rc::downgrade(self);
            keys.on(key, move || {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            });
        };
        on("h", |this| this.shift(-1));
        on("l", |this| this.shift(1));
        // The arrows point the way the days read, which is to the left right to left.
        on("Left", |this| this.shift(if i18n::is_rtl() { 1 } else { -1 }));
        on("Right", |this| this.shift(if i18n::is_rtl() { -1 } else { 1 }));
        on("t", |this| this.go_to(ZonedDateTime::now().date()));
        on("d", |this| this.set_view(View::Day));
        on("w", |this| this.set_view(View::Week));
        on("m", |this| this.set_view(View::Month));
        on("a", |this| this.set_view(View::Agenda));
        on("n", |this| this.new_event());
        on("r", |this| this.reload(true));
        on("/", |this| {
            this.split.set_show_sidebar(true);
            this.search.grab_focus();
        });
    }

    /// Shows one event, by its ID: what `icloud calendar open ID` asks of the window. The event is read from iCloud,
    /// the window goes to the day it starts on, with nothing searched for, and the event opens as a click on it
    /// does. With a dialog already open, which may hold work, the window only moves behind it. An event that cannot
    /// be read (deleted since) is said, and the window stays where it was.
    pub fn show_event(self: &Rc<Self>, id: &str) {
        let (icloud, id) = (self.icloud.clone(), id.to_owned());
        let weak = Rc::downgrade(self);
        background(
            move || icloud.event(&id),
            move |read| {
                let Some(this) = weak.upgrade() else { return };
                match read {
                    Ok(Ok(detail)) => {
                        this.banner.hide();
                        this.search.set_text("");
                        this.go_to(detail.event.start.local_date());
                        if !this.shell.dialog_open() {
                            this.details(detail.event.clone(), Some(detail));
                        }
                    }
                    Ok(Err(e)) if is_sign_in(&e) => this.banner.show(),
                    Ok(Err(e)) => this.shell.toast(&tr!("Couldn't open that event: {}", e)),
                    Err(e) => this.shell.toast(&e),
                }
            },
        );
    }

    fn set_view(self: &Rc<Self>, view: View) {
        self.view.set(view);
        self.sync_switcher();
        self.save_settings();
        self.reload(false);
    }

    fn sync_switcher(&self) {
        for (view, button) in &self.switcher {
            if button.is_active() != (*view == self.view.get()) {
                button.set_active(*view == self.view.get());
            }
        }
    }

    fn shift(self: &Rc<Self>, by: i32) {
        if let Some(day) =
            views::step(self.view.get(), self.anchor.get(), by).and_then(|d| icloud_calendar::time::bounded(d, "").ok())
        {
            self.go_to(day);
        }
    }

    fn go_to(self: &Rc<Self>, day: Date) {
        self.anchor.set(day);
        self.reload(false);
    }

    /// A new event, on the day shown (today, when today is shown).
    fn new_event(self: &Rc<Self>) {
        if self.shell.dialog_open() {
            return;
        }
        let today = ZonedDateTime::now().date();
        let (first, days) = views::span(self.view.get(), self.anchor.get());
        let day = if today >= first && today < first + i64::from(days).days() {
            today
        } else {
            self.anchor.get()
        };
        let writable: Vec<Calendar> = self.calendars.borrow().iter().filter(|c| c.writable).cloned().collect();
        if writable.is_empty() {
            return self
                .shell
                .toast(&tr("No calendar you can add to has loaded yet; try again in a moment."));
        }
        editor::open(self, editor::Draft::new(day, &writable[0].id), None);
    }

    pub fn writable_calendars(&self) -> Vec<Calendar> {
        self.calendars.borrow().iter().filter(|c| c.writable).cloned().collect()
    }

    pub fn icloud(&self) -> Arc<ICloud> {
        self.icloud.clone()
    }

    pub fn widget(&self) -> &gtk::ApplicationWindow {
        &self.window
    }

    /// After a write: the toast that says it, the window on the event's day, and the period read again.
    pub fn written(self: &Rc<Self>, message: &str, day: Option<Date>) {
        self.shell.toast(message);
        if let Some(day) = day {
            self.anchor.set(day);
        }
        self.reload(true);
        if self.found.borrow().is_some() {
            self.search_now();
        }
    }

    /// Says a failure: the sign-in banner for a sign-in, else a toast, once while it lasts.
    pub fn failed(&self, e: &Error) {
        if is_sign_in(e) {
            return self.banner.show();
        }
        let message = e.to_string();
        if self.last_error.borrow().as_deref() != Some(&message) {
            self.shell.toast(&message);
            *self.last_error.borrow_mut() = Some(message);
        }
    }

    /// The days to read for the view: its own, and the six weeks of its month, so that moving about the month reads
    /// nothing again.
    fn wanted_range(&self) -> Option<Range> {
        let anchor = self.anchor.get();
        let (first, days) = views::span(self.view.get(), anchor);
        let month = views::month_grid_start(anchor);
        let start = first.min(month);
        let end = (first + i64::from(days).days()).max(month + 42.days());
        Range::days(start, u32::try_from((end - start).get_days()).ok()?).ok()
    }

    /// Shows the period at once from what was read, and reads it from iCloud when it was not read yet, or always
    /// with `force`.
    pub fn reload(self: &Rc<Self>, force: bool) {
        self.render();
        let Some(range) = self.wanted_range() else { return };
        let covered = self
            .loaded
            .get()
            .is_some_and(|loaded| loaded.start <= range.start && range.end <= loaded.end);
        if covered && !force {
            return;
        }
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.loading.set(true);
        let icloud = self.icloud.clone();
        let weak = Rc::downgrade(self);
        background(
            move || {
                let calendars = icloud.calendars()?;
                let events = icloud.events_with_calendars(&range, &calendars)?;
                Ok::<_, Error>((calendars, events))
            },
            move |read| {
                let Some(this) = weak.upgrade() else { return };
                if this.generation.get() != generation {
                    return;
                }
                this.loading.set(false);
                let mut need_render = true;
                match read {
                    Ok(Ok((calendars, events))) => {
                        this.banner.hide();
                        *this.last_error.borrow_mut() = None;
                        let was_loaded = this.loaded.get().is_some();
                        let calendars_changed = *this.calendars.borrow() != calendars;
                        if calendars_changed {
                            *this.calendars.borrow_mut() = calendars;
                            this.colour();
                            this.show_calendars();
                        }
                        let events_changed = *this.events.borrow() != events;
                        if events_changed {
                            *this.events.borrow_mut() = events;
                        }
                        this.loaded.set(Some(range));
                        need_render = !was_loaded || calendars_changed || events_changed;
                    }
                    Ok(Err(e)) => this.failed(&e),
                    Err(e) => this.shell.toast(&e),
                }
                if need_render {
                    this.render();
                }
            },
        );
    }

    /// Writes the calendars' colours into the window's stylesheet of them. A colour is iCloud's `#RRGGBB`, read
    /// as nothing else.
    fn colour(&self) {
        let mut css = String::new();
        for (n, c) in self.calendars.borrow().iter().enumerate() {
            let Some(hex) = c.color.as_deref().and_then(colour) else {
                continue;
            };
            css.push_str(&format!(
                "button.event.cal-{n} {{ border-color: {hex}; background-color: alpha({hex}, 0.14); }}\n\
                 button.event.cal-{n}:hover {{ background-color: alpha({hex}, 0.24); }}\n\
                 button.event.all-day.cal-{n} {{ background-color: alpha({hex}, 0.30); }}\n\
                 checkbutton.cal-{n} check:checked {{ background-color: {hex}; border-color: {hex}; }}\n\
                 checkbutton.cal-{n} check {{ border-color: {hex}; }}\n"
            ));
        }
        self.colours.load_from_string(&css);
    }

    /// The sidebar's calendars, each with its box.
    fn show_calendars(self: &Rc<Self>) {
        while let Some(row) = self.calendars_list.row_at_index(0) {
            self.calendars_list.remove(&row);
        }
        let calendars = self.calendars.borrow().clone();
        for (n, c) in calendars.iter().enumerate() {
            let check = gtk::CheckButton::with_label(&c.name);
            check.set_active(!self.hidden.borrow().contains(&c.id));
            check.set_hexpand(true);
            if c.color.as_deref().and_then(colour).is_some() {
                check.add_css_class(&format!("cal-{n}"));
            }
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            line.append(&check);
            if !c.writable {
                let lock = omui::icons::icon(name::LOCK);
                lock.add_css_class("dim-label");
                i18n::bind_tooltip(&lock, "Read-only");
                line.append(&lock);
            }
            let row = gtk::ListBoxRow::builder()
                .child(&line)
                .activatable(false)
                .css_classes(["calendar-row"])
                .build();
            let (weak, id) = (Rc::downgrade(self), c.id.clone());
            check.connect_toggled(move |check| {
                let Some(this) = weak.upgrade() else { return };
                if check.is_active() {
                    this.hidden.borrow_mut().remove(&id);
                } else {
                    this.hidden.borrow_mut().insert(id.clone());
                }
                this.save_settings();
                this.render();
            });
            self.calendars_list.append(&row);
        }
    }

    fn save_settings(&self) {
        let settings = Settings {
            view: Some(self.view.get().key().into()),
            hidden: self.hidden.borrow().clone(),
        };
        if let Err(e) = icloud_app::store::write_json(&settings_path(), &settings) {
            eprintln!("icloud-calendar: cannot keep the window's settings: {e}");
        }
    }

    /// The events shown: those of calendars not hidden.
    fn visible(&self, events: &[Event]) -> Vec<Event> {
        let hidden = self.hidden.borrow();
        events
            .iter()
            .filter(|e| !hidden.contains(&e.calendar_id))
            .cloned()
            .collect()
    }

    /// Builds the content again, in the language of the moment: the period's title, and the view or a search's
    /// results.
    fn render(self: &Rc<Self>) {
        let (view, anchor) = (self.view.get(), self.anchor.get());
        let today = ZonedDateTime::now().date();
        let classes: std::collections::HashMap<String, String> = self
            .calendars
            .borrow()
            .iter()
            .enumerate()
            .filter_map(|(n, c)| {
                c.color
                    .as_deref()
                    .and_then(colour)
                    .map(|_| (c.id.clone(), format!("cal-{n}")))
            })
            .collect();
        let weak = Rc::downgrade(self);
        let painter = Painter {
            class_of: Box::new(move |id| classes.get(id).cloned()),
            chip_times: !self.no_chip_times.get(),
            on_act: Rc::new(move |act| {
                let Some(this) = weak.upgrade() else { return };
                match act {
                    Act::Open(event) => this.details(*event, None),
                    Act::Day(day) => {
                        this.anchor.set(day);
                        this.set_view(View::Day);
                    }
                }
            }),
        };
        self.picking.set(true);
        if let Ok(day) = glib::DateTime::from_local(
            anchor.year().into(),
            anchor.month().into(),
            anchor.day().into(),
            12,
            0,
            0.0,
        ) {
            // `set_date`, its successor, is GTK 4.20's, newer than some Omarchy rings have.
            #[allow(deprecated)]
            self.month.select_day(&day);
        }
        self.picking.set(false);
        if let Some(found) = self.found.borrow().clone() {
            self.period
                .set_text(&tr!("Results for “{}”", self.search.text().trim()));
            self.content.set_child(Some(&painter.found(&self.visible(&found))));
            return;
        }
        self.period.set_text(&views::period(view, anchor, self.narrow.get()));
        let events = self.visible(&self.events.borrow());
        let shown = if self.loaded.get().is_none() && self.loading.get() {
            let line = omui::label(&tr("Loading…"), "status-line");
            line.set_halign(gtk::Align::Center);
            line.upcast()
        } else {
            match view {
                View::Month => painter.month(&events, anchor, today),
                View::Week => painter.week(&events, anchor, today),
                View::Day => painter.day(&events, anchor),
                View::Agenda => painter.agenda(&events, anchor),
            }
        };
        self.content.set_child(Some(&shown));
    }

    /// Looks for what the search holds once typing has paused.
    fn search_later(self: &Rc<Self>) {
        let generation = self.search_generation.get() + 1;
        self.search_generation.set(generation);
        if self.search.text().trim().is_empty() {
            *self.found.borrow_mut() = None;
            return self.render();
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(SEARCH_DELAY_MS), move || {
            if let Some(this) = weak.upgrade()
                && this.search_generation.get() == generation
            {
                this.search_now();
            }
        });
    }

    /// Every event from a year back to a year ahead with each word of the search in its title, its place or its
    /// notes: what is ahead first, the soonest first, then the past, the latest first, as `icloud calendar search`
    /// has them.
    fn search_now(self: &Rc<Self>) {
        let words: Vec<String> = self.search.text().split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return;
        }
        let generation = self.search_generation.get() + 1;
        self.search_generation.set(generation);
        let today = ZonedDateTime::now().date();
        let Some(range) = today
            .checked_sub(12.months())
            .ok()
            .and_then(|from| Range::days(from, 731).ok())
        else {
            return;
        };
        let icloud = self.icloud.clone();
        let weak = Rc::downgrade(self);
        background(
            move || {
                let mut events = icloud.events(&range)?;
                events.retain(|e| e.has_words(&words));
                soonest_first(&mut events, Timestamp::now());
                Ok::<_, Error>(events)
            },
            move |found| {
                let Some(this) = weak.upgrade() else { return };
                if this.search_generation.get() != generation || this.search.text().trim().is_empty() {
                    return;
                }
                match found {
                    Ok(Ok(events)) => {
                        *this.found.borrow_mut() = Some(events);
                        this.render();
                    }
                    Ok(Err(e)) => this.failed(&e),
                    Err(e) => this.shell.toast(&e),
                }
            },
        );
    }

    /// The event in a dialog: when it is, its calendar, place and notes at once, and what only a read of the event
    /// gives (how it repeats, who is invited and their answers, its alerts, its link) as that read comes. Edit and
    /// Delete are there unless the event repeats or its calendar takes no changes.
    pub fn details(self: &Rc<Self>, event: Event, detail: Option<EventDetail>) {
        let dialog = omui::Dialog::new(Some(&event.title), None);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let fields = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let row = |title: &str, value: &str| {
            let row = omui::Row::new(title, value).property();
            row.set_subtitle_selectable(true);
            fields.append(&row.widget);
        };
        let day = views::day_text(event.start.local_date(), "%A %-d %B %Y");
        row(&tr("When"), &format!("{day}\n{}", views::when(&event)));
        row(&tr("Calendar"), &event.calendar);
        if let Some(place) = &event.location {
            row(&tr("Location"), place);
        }
        if let Some(notes) = &event.notes {
            row(&tr("Notes"), notes);
        }
        body.append(&fields);
        // What the read of the event adds, below.
        let more = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_top(12)
            .visible(false)
            .build();
        body.append(&more);
        let writable = self
            .calendars
            .borrow()
            .iter()
            .find(|c| c.id == event.calendar_id)
            .is_none_or(|c| c.writable);
        let why = if event.recurring {
            Some(tr(
                "A repeating event can be changed or deleted on an Apple device or at icloud.com, not here yet.",
            ))
        } else if !writable {
            Some(tr("This calendar is read-only."))
        } else {
            None
        };
        if let Some(why) = &why {
            let note = omui::label(why, "caption");
            note.add_css_class("dim-label");
            note.set_margin_top(10);
            body.append(&note);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .child(&body)
            .propagate_natural_height(true)
            .max_content_height(460)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        dialog.set_extra_child(Some(scroll.upcast_ref()));
        dialog.set_content_size(440, -1);
        dialog.set_close_button(true);
        for id in ["delete", "edit"] {
            dialog.add_response(id, "");
        }
        dialog.set_response_translated("delete", "_Delete");
        dialog.set_response_translated("edit", "_Edit");
        dialog.set_response_appearance("delete", omui::Appearance::Destructive);
        dialog.set_response_appearance("edit", omui::Appearance::Suggested);
        dialog.set_response_enabled("delete", why.is_none());
        dialog.set_response_enabled("edit", why.is_none());
        if why.is_none() {
            dialog.set_default_response("edit");
        }
        let fill = move |detail: &EventDetail| fill_more(&more, detail);
        match detail {
            Some(detail) => fill(&detail),
            None => {
                let (icloud, id) = (self.icloud.clone(), event.id.clone());
                let weak = Rc::downgrade(self);
                background(
                    move || icloud.event(&id),
                    move |read| match read {
                        Ok(Ok(detail)) => fill(&detail),
                        Ok(Err(e)) => {
                            if let Some(this) = weak.upgrade() {
                                this.failed(&e);
                            }
                        }
                        Err(_) => {}
                    },
                );
            }
        }
        let weak = Rc::downgrade(self);
        dialog.connect_response(move |_, response| {
            let Some(this) = weak.upgrade() else { return };
            match response {
                "edit" => editor::open(&this, editor::Draft::of(&event), Some(event.clone())),
                "delete" => this.delete(&event),
                _ => {}
            }
        });
        dialog.present(&self.window);
    }

    /// Asks, and deletes the event from iCloud.
    fn delete(self: &Rc<Self>, event: &Event) {
        let weak = Rc::downgrade(self);
        let event = event.clone();
        let title = event.title.clone();
        omui::confirmf(
            &self.window,
            "Delete “{}”?",
            "It is deleted from iCloud, and from your other devices.",
            "_Delete",
            &[&title],
            omui::Appearance::Destructive,
            move || {
                let Some(this) = weak.upgrade() else { return };
                let icloud = this.icloud.clone();
                let id = event.id.clone();
                let weak = Rc::downgrade(&this);
                background(
                    move || icloud.delete(&id),
                    move |done| {
                        let Some(this) = weak.upgrade() else { return };
                        match done {
                            Ok(Ok(())) => this.written(&tr!("Deleted “{}”", event.title), None),
                            Ok(Err(e)) => {
                                if is_sign_in(&e) {
                                    this.banner.show();
                                } else {
                                    this.shell.toast(&tr!("Couldn't delete “{}”: {}", event.title, e));
                                }
                            }
                            Err(e) => this.shell.toast(&e),
                        }
                    },
                );
            },
        );
    }
}

/// What a read of the event adds to its dialog: how it repeats, the alerts, who is invited, the link.
fn fill_more(more: &gtk::ListBox, detail: &EventDetail) {
    let row = |title: &str, value: &str| {
        let row = omui::Row::new(title, value).property();
        row.set_subtitle_selectable(true);
        more.append(&row.widget);
    };
    if let Some(repeat) = &detail.repeat {
        row(&tr("Repeats"), repeat);
    }
    for alarm in &detail.alarms {
        let text = match alarm.minutes_before {
            0 => tr("At the start"),
            m if m > 0 => i18n::trn("{n} minutes before", m),
            m => i18n::trn("{n} minutes after", -m),
        };
        row(&tr("Alert"), &text);
    }
    for person in &detail.attendees {
        let who = person.name.clone().or_else(|| person.email.clone()).unwrap_or_default();
        let answer = match person.answer.as_str() {
            "accepted" => tr("Accepted"),
            "declined" => tr("Declined"),
            "tentative" => tr("Maybe"),
            "pending" => tr("No answer yet"),
            other => other.to_string(),
        };
        let what = if person.organizer {
            tr!("Organizer · {}", answer)
        } else {
            answer
        };
        row(&who, &what);
    }
    if let Some(link) = &detail.link {
        row(&tr("Link"), link);
    }
    more.set_visible(more.first_child().is_some());
}

/// `#RRGGBB`, and nothing else, from a colour iCloud gave.
fn colour(text: &str) -> Option<String> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{hex}"))
}

fn is_sign_in(e: &Error) -> bool {
    matches!(
        e,
        Error::Session(icloud_session::Error::SignInRequired | icloud_session::Error::Http { status: 401 | 421, .. })
    )
}

/// Every key of the window, for its overlay (`?` and F1). A key's name is not translated.
fn shortcuts() -> omui::ShortcutOverlay {
    omui::ShortcutOverlay::new(|| {
        vec![
            omui::ShortcutSection::new(
                &tr("Calendar"),
                &[
                    ("h / ←", &tr("Back a day, a week, a month or two weeks")),
                    ("l / →", &tr("Ahead the same")),
                    ("t", &tr("Today")),
                    ("d / w / m / a", &tr("Day, Week, Month or Agenda")),
                    ("n / Ctrl+N", &tr("New event")),
                    ("r / Ctrl+R / F5", &tr("Read the events from iCloud again")),
                    ("/ / Ctrl+F", &tr("Search")),
                ],
            ),
            omui::ShortcutSection::new(
                &tr("Event"),
                &[
                    (
                        "Enter",
                        &tr("Open the event, or press the button, that has the keyboard"),
                    ),
                    ("Alt+E", &tr("Edit")),
                    ("Alt+D", &tr("Delete")),
                    ("Alt+S", &tr("Save")),
                    ("Escape", &tr("Close")),
                ],
            ),
            omui::ShortcutSection::new(
                &tr("General"),
                &[
                    ("? / F1", &tr("Show or hide the shortcuts")),
                    ("Ctrl+W", &tr("Close the window")),
                    ("Ctrl+Q", &tr("Quit")),
                ],
            ),
        ]
    })
}

/// Over omui's stylesheet: the bar over the days, the month's grid, the week's columns, the agenda, and an event's
/// button, in the colour of its calendar (the classes `cal-<n>`, written as the calendars arrive) or else the
/// theme's accent. Corners are omui's variables.
pub const CSS: &str = "\
.period-bar { padding: 8px 14px; border-bottom: 1px solid alpha(@om_text, 0.07); }
.period-bar .period { font-weight: 500; font-size: 1.25em; letter-spacing: -0.01em; padding: 0 8px; }
.period-line { padding: 8px 16px; border-bottom: 1px solid alpha(@om_text, 0.07); }
.period-line .period { font-weight: 500; font-size: 1.25em; letter-spacing: -0.01em; }
.weekday-head { color: @om_dim_text; font-size: 0.74em; font-weight: 600; letter-spacing: 0.08em; padding: 8px 8px 6px; text-transform: uppercase; }
.month-day { border-top: 1px solid alpha(@om_text, 0.06); border-right: 1px solid alpha(@om_text, 0.06); padding: 4px 6px 6px; min-height: 64px; }
.month-day.other-month button.day-number { color: alpha(@om_text, 0.36); }
.month-day.other-month { background: alpha(@om_text, 0.018); }
button.day-number { padding: 1px 7px; min-height: 0; font-weight: 600; border-radius: 999px; }
.month-day.today button.day-number { background: @om_accent; color: @om_accent_fg; }
button.more { padding: 0 4px; min-height: 0; color: @om_dim_text; font-size: 0.82em; }
.week-day { border-right: 1px solid alpha(@om_text, 0.06); padding: 4px; }
.week-day.today { background: alpha(@om_accent, 0.045); }
button.day-head { color: @om_dim_text; font-weight: 600; padding: 2px 4px 8px; }
.week-day.today button.day-head { color: @om_accent; }
.agenda { padding: 6px 18px 18px; }
.notes-field { background: @om_raised; border: 1px solid alpha(@om_text, 0.09); border-radius: var(--om-radius-small); }
.agenda-day { color: @om_dim_text; font-size: 0.78em; font-weight: 600; letter-spacing: 0.08em; padding: 16px 4px 6px; text-transform: uppercase; }
button.event {
  background: alpha(@om_accent, 0.10);
  border: none;
  border-left: 2px solid @om_accent;
  border-radius: var(--om-radius-small);
  margin: 2px 0;
  padding: 6px 8px;
}
button.event:hover { background: alpha(@om_accent, 0.16); }
button.event > box { border-spacing: 0; }
button.event.chip { padding: 2px 5px; margin: 1px 0; min-height: 0; font-size: 0.88em; }
button.event.all-day { background: alpha(@om_accent, 0.20); }
.event-title { font-weight: 600; }
.event-time { color: @om_dim_text; }
.calendar-row { padding: 3px 8px; }
.sidebar-heading { color: @om_dim_text; font-size: 0.76em; font-weight: 600; letter-spacing: 0.08em; padding: 14px 14px 4px; text-transform: uppercase; }
.sidebar calendar { margin: 8px; }
.period-bar .period:dir(rtl) { padding: 0 8px; }
.month-day:dir(rtl), .week-day:dir(rtl) { border-right: none; border-left: 1px solid alpha(@om_text, 0.06); }
button.event:dir(rtl) { border-left: none; border-right: 2px solid @om_accent; }
";

fn build(app: &gtk::Application, banner: SignInBanner) -> Window {
    let title = omui::Title::new(&tr("Calendar"), "");
    let header = omui::header(Some(title.widget.upcast_ref()));

    let sidebar_toggle = gtk::ToggleButton::builder()
        .icon_name(name::SIDEBAR)
        .css_classes(["header-action"])
        .build();
    i18n::bind_tooltip(&sidebar_toggle, "Calendars");
    header.pack_start(&sidebar_toggle);
    let refresh = omui::icon_button(name::REFRESH, "");
    i18n::bind_tooltip(&refresh, "Refresh (Ctrl+R)");
    refresh.set_action_name(Some("win.refresh"));
    header.pack_start(&refresh);
    let add = omui::icon_button(name::ADD, "");
    i18n::bind_tooltip(&add, "New Event (Ctrl+N)");
    add.set_action_name(Some("win.new"));
    header.pack_end(&icloud_app_ui::main_menu_button());
    header.pack_end(&add);

    // The sidebar: the search, the calendars, and a month to pick a day from.
    let search = gtk::SearchEntry::builder()
        .margin_start(12)
        .margin_end(12)
        .margin_top(10)
        .build();
    i18n::bind(&search, |s| s.set_placeholder_text(Some(&tr("Search events"))));
    let heading = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["sidebar-heading"])
        .build();
    i18n::bind_label(&heading, "Calendars");
    let calendars_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
    let month = gtk::Calendar::new();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&search);
    column.append(&heading);
    column.append(&calendars_list);
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar.add_css_class("sidebar");
    sidebar.append(
        &gtk::ScrolledWindow::builder()
            .child(&column)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build(),
    );
    sidebar.append(&month);

    // The content: the bar to move about in, and the days.
    let previous = omui::icon_button(name::BACK, "");
    let next = omui::icon_button(name::FORWARD, "");
    i18n::bind_tooltip(&previous, "Back (h)");
    i18n::bind_tooltip(&next, "Ahead (l)");
    // Right to left, the days read from the right.
    i18n::bind(&previous, |b| {
        b.set_icon_name(if i18n::is_rtl() { name::FORWARD } else { name::BACK })
    });
    i18n::bind(&next, |b| {
        b.set_icon_name(if i18n::is_rtl() { name::BACK } else { name::FORWARD })
    });
    previous.set_action_name(Some("win.previous"));
    next.set_action_name(Some("win.next"));
    let today = gtk::Button::new();
    i18n::bind_label(&today, "Today");
    i18n::bind(&today, |b| b.set_tooltip_text(Some(&tr("Today (t)"))));
    today.set_action_name(Some("win.today"));
    let period = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["period"])
        .build();
    let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tabs.add_css_class("tabs");
    let mut switcher: Vec<(View, gtk::ToggleButton)> = Vec::new();
    for view in View::ALL {
        let button = gtk::ToggleButton::new();
        button.add_css_class("tab");
        if let Some((_, first)) = switcher.first() {
            button.set_group(Some(first));
        }
        match view {
            View::Day => {
                i18n::bind_label(&button, "Day");
                i18n::bind(&button, |b| b.set_tooltip_text(Some(&tr("Day (d)"))));
            }
            View::Week => {
                i18n::bind_label(&button, "Week");
                i18n::bind(&button, |b| b.set_tooltip_text(Some(&tr("Week (w)"))));
            }
            View::Month => {
                i18n::bind_label(&button, "Month");
                i18n::bind(&button, |b| b.set_tooltip_text(Some(&tr("Month (m)"))));
            }
            View::Agenda => {
                i18n::bind_label(&button, "Agenda");
                i18n::bind(&button, |b| b.set_tooltip_text(Some(&tr("Agenda (a)"))));
            }
        }
        tabs.append(&button);
        switcher.push((view, button));
    }
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bar.add_css_class("period-bar");
    // What keeps the views at the end while the period is on a line of its own, in a narrow window.
    let gap = gtk::Box::builder().hexpand(true).visible(false).build();
    for w in [
        previous.upcast_ref::<gtk::Widget>(),
        today.upcast_ref(),
        next.upcast_ref(),
        gap.upcast_ref(),
        period.upcast_ref(),
        tabs.upcast_ref(),
    ] {
        bar.append(w);
    }
    let period_line = gtk::Box::builder().css_classes(["period-line"]).visible(false).build();
    let content = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
    main.append(&bar);
    main.append(&period_line);
    main.append(&content);

    let split = omui::Split::new(&sidebar, &main, (240, 300), Some(720));
    // As Find My's: the sidebar goes away as the window narrows, so it opens on the days, and comes back as it
    // widens; its button follows.
    let collapsed = Cell::new(false);
    split.connect_changed({
        let toggle = sidebar_toggle.downgrade();
        move |split| {
            if collapsed.replace(split.is_collapsed()) != split.is_collapsed() {
                split.set_show_sidebar(!split.is_collapsed());
            }
            if let Some(toggle) = toggle.upgrade() {
                toggle.set_active(split.shows_sidebar());
            }
        }
    });
    sidebar_toggle.set_active(split.shows_sidebar());
    sidebar_toggle.connect_toggled({
        let split = split.downgrade();
        move |toggle| {
            if let Some(split) = split.upgrade() {
                split.set_show_sidebar(toggle.is_active());
            }
        }
    });

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&header);
    body.append(&banner.widget);
    split.widget.set_vexpand(true);
    body.append(&split.widget);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .icon_name(super::NAME)
        .default_width(1100)
        .default_height(740)
        .width_request(360)
        .height_request(320)
        .build();
    i18n::bind(&window, |window| window.set_title(Some(&tr("Calendar"))));
    omui::claim_titlebar(&window);
    let shell = omui::Shell::new(&window, &body);
    omui::quit_keys(&window);
    shortcuts().install(&window, false);

    let colours = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &gtk::prelude::WidgetExt::display(&window),
        &colours,
        omui::APP_PRIORITY + 1,
    );

    Window {
        window,
        shell,
        banner,
        split,
        period,
        bar,
        gap,
        period_line,
        calendars_list,
        month,
        search,
        content,
        switcher,
        colours,
        icloud: Arc::default(),
        view: Cell::new(View::Month),
        anchor: Cell::new(ZonedDateTime::now().date()),
        calendars: RefCell::default(),
        hidden: RefCell::default(),
        events: RefCell::default(),
        loaded: Cell::new(None),
        generation: Cell::new(0),
        loading: Cell::new(true),
        found: RefCell::default(),
        search_generation: Cell::new(0),
        picking: Cell::new(false),
        narrow: Cell::new(false),
        no_chip_times: Cell::new(false),
        last_error: RefCell::default(),
    }
}
