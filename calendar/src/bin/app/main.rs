//! `icloud-calendar-app` opens the Calendar window (GTK 4, with omui's look and widgets and Omarchy's current theme);
//! `icloud calendar open` runs it, as the desktop entry does, and `icloud calendar open ID` runs it with `open` and
//! the ID, which shows that event, in the window that is already open when one is.
//!
//! The window's code lives in this binary, not in the library: the command line links the library, and the
//! notifier's timer runs it every minute, so no GTK code may reach it (not even through generic code a debug build
//! shares between modules of one crate).

mod editor;
mod views;
mod window;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};

/// The app's one name: its package, desktop entry, icon, and the Wayland app id of its windows.
pub const NAME: &str = "icloud-calendar";
/// The GApplication id, which needs a dot and so cannot be [`NAME`]: what makes a second launch show the first
/// window, and what the app is known by on the session bus.
pub const APP_ID: &str = "com.ferdousbhai.IcloudCalendar";

/// The application's action that shows one event, its ID the parameter: what `open ID` activates.
const SHOW_EVENT: &str = "show-event";

/// What the window was started to show, from its arguments: none, or `open`, is the window as it is, and `open ID`
/// is that event, when the ID is written as an event's is. Anything else is not the window's to run.
fn wanted(args: &[std::ffi::OsString]) -> Result<Option<String>, String> {
    match args {
        [] => Ok(None),
        [open] if open == "open" => Ok(None),
        [open, id] if open == "open" => match id.to_str() {
            Some(id) if icloud_calendar::ids::is_event_id(id) => Ok(Some(id.to_string())),
            _ => Err(format!("`open` takes an event's ID, and {id:?} is not one")),
        },
        _ => Err("the window takes `open`, or `open` and an event's ID; the command line is `icloud calendar`".into()),
    }
}

fn main() {
    // `icloud calendar open` runs this binary with no arguments, and `open ID` with `open` and the ID, which it has
    // checked; it is checked again here, where nothing else is taken.
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let event = match wanted(&args) {
        Ok(event) => event,
        Err(problem) => {
            eprintln!("icloud-calendar-app: {problem}");
            std::process::exit(1);
        }
    };
    // The one window, for the action below: the application keeps it, and it is gone once closed.
    let shown: Rc<RefCell<Weak<window::Window>>> = Rc::default();
    let keep = shown.clone();
    let app = icloud_app_ui::application(
        NAME,
        APP_ID,
        "Calendar",
        &[("en", include_str!("../../i18n/en.json"))],
        window::CSS,
        move |app| {
            let window = window::Window::new(app);
            *keep.borrow_mut() = Rc::downgrade(&window);
            window.present();
        },
    );
    // `open ID`: an action of the application's, so that the launch that asks reaches the app already running
    // (GApplication sends an action to the first instance) as it does its own. It makes or presents the window as a
    // launch does, then shows the event. What arrives is checked again: anything on the session bus can send it.
    let show = gio::SimpleAction::new(SHOW_EVENT, Some(glib::VariantTy::STRING));
    let weak = app.downgrade();
    show.connect_activate(move |_, id| {
        let (Some(app), Some(id)) = (weak.upgrade(), id.and_then(|id| id.str())) else {
            return;
        };
        if !icloud_calendar::ids::is_event_id(id) {
            return;
        }
        app.activate();
        if let Some(window) = shown.borrow().upgrade() {
            window.show_event(id);
        }
    });
    app.add_action(&show);
    // Keys with Ctrl, or a function key: they act in the text fields too, so they stay accelerators. Ctrl+W and
    // Ctrl+Q are the window's `omui::quit_keys`, the overlay's `?` and F1 an `omui::ShortcutOverlay`.
    app.set_accels_for_action("win.refresh", &["<Ctrl>r", "F5"]);
    app.set_accels_for_action("win.new", &["<Ctrl>n"]);
    app.set_accels_for_action("win.search", &["<Ctrl>f"]);
    // Registered here, not by `run`, to know which instance this is before the action is sent: this one's own
    // action, or the first instance's. Without a session bus (as in QA) the app is its own first instance.
    if let Some(id) = event
        && app.register(gio::Cancellable::NONE).is_ok()
    {
        app.activate_action(SHOW_EVENT, Some(&id.to_variant()));
    }
    // The program's name alone: `open`, if given, is not for GApplication's own option parsing.
    std::process::exit(app.run_with_args(&[NAME]).get().into());
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_catalogs_match_the_sources() {
        icloud_app_ui::catalog_check(env!("CARGO_MANIFEST_DIR")).assert_ok();
    }

    /// What the window takes on its command line: nothing, `open`, or `open` and one event's ID.
    #[test]
    fn the_window_is_started_with_open_and_one_events_id_or_nothing() {
        let args = |words: &[&str]| words.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert_eq!(super::wanted(&args(&[])), Ok(None));
        assert_eq!(super::wanted(&args(&["open"])), Ok(None));
        for id in ["home/dentist", "work/standup__20261207~20261207T090000Z"] {
            assert_eq!(super::wanted(&args(&["open", id])), Ok(Some(id.to_string())));
        }
        for wrong in [
            &["open", "dentist"][..],
            &["open", "-home/dentist"],
            &["open", "home/den\ntist"],
            &["open", ""],
            &["open", "home/dentist", "home/trip"],
            &["home/dentist"],
            &["list"],
            &["--help"],
        ] {
            assert!(super::wanted(&args(wrong)).is_err(), "{wrong:?}");
        }
    }

    /// Omarchy knows an app by one name: the desktop entry is named after it, starts it with `icloud calendar open`,
    /// and matches its windows by it.
    #[test]
    fn the_desktop_entry_is_the_one_name() {
        let entry = include_str!("../../../data/icloud-calendar.desktop");
        let lines: Vec<&str> = entry.lines().collect();
        for line in [
            "Name=Calendar",
            "Exec=icloud calendar open",
            "Icon=icloud-calendar",
            "StartupWMClass=icloud-calendar",
        ] {
            assert!(lines.contains(&line), "{line} is not in the desktop entry:\n{entry}");
        }
        let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/icloud-calendar.svg");
        assert!(icon.is_file(), "{} is missing", icon.display());
        assert!(gtk::gio::Application::id_is_valid(super::APP_ID));
        assert!(!gtk::gio::Application::id_is_valid(super::NAME));
    }
}
