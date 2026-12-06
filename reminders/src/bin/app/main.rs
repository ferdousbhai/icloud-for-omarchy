//! `icloud-reminders-app` opens the Reminders window (GTK 4, with omui's
//! look and widgets and Omarchy's current theme); `icloud reminders open`
//! runs it, as the desktop entry does, and so does `icloud-reminders` with
//! no command; `icloud reminders open ID` runs it with `open` and the ID,
//! which shows that reminder, in the window that is already open when one
//! is. Given a command it runs the command line, like `icloud-reminders`.
//!
//! The window's code lives in this binary, not in the library: the command
//! line links the library, and the background timer runs it every minute,
//! so no GTK code may reach it (not even through generic code a debug
//! build shares between modules of one crate).

mod window;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};

/// The app's one name: its command, package, desktop entry, icon, and the
/// Wayland app id of its windows.
pub const NAME: &str = "icloud-reminders";
/// The GApplication id, which needs a dot and so cannot be [`NAME`]. It is
/// what makes a second launch show the first window and what the app is
/// known by on the session bus; it stays as it was before the one name.
pub const APP_ID: &str = "com.ferdousbhai.IcloudReminders";

/// The application's action that shows one reminder, its id the parameter: what `open ID` activates.
const SHOW_REMINDER: &str = "show-reminder";

fn main() {
    // `icloud reminders open` runs this binary with no arguments; `open` given here too is the window, and so is
    // `open` with one reminder's id, written as an id is. Anything else is refused: the command line is `icloud`.
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let reminder = match args.as_slice() {
        [] => None,
        [open] if open == "open" => None,
        [open, id] if open == "open" && id.to_str().is_some_and(icloud_reminders::shown::valid_id) => {
            id.to_str().map(String::from)
        }
        _ => {
            eprintln!(
                "icloud-reminders-app: the window takes `open` and a reminder's id; the command line is `icloud reminders`"
            );
            std::process::exit(1);
        }
    };
    let local = icloud_reminders::due::local_zone().unwrap_or_else(|e| {
        eprintln!("icloud-reminders: {e}");
        std::process::exit(1);
    });
    // The one window, for the action below: the application keeps it, and it is gone once closed.
    let shown: Rc<RefCell<Weak<window::Window>>> = Rc::default();
    let keep = shown.clone();
    let app = icloud_app_ui::application(
        NAME,
        APP_ID,
        "Reminders",
        &[("en", include_str!("../../i18n/en.json"))],
        window::CSS,
        move |app| {
            // Left iCloud: the files are the reminders, and the window
            // would only sync with iCloud.
            match icloud_app::leave::left("icloud-reminders").ok().flatten() {
                Some(left) => window::left(app, &left).present(),
                None => {
                    let window = window::Window::new(app, local.clone());
                    *keep.borrow_mut() = Rc::downgrade(&window);
                    window.present();
                }
            }
        },
    );
    // `open ID`: an action of the application's, so that the launch that asks reaches the app already running
    // (GApplication sends an action to the first instance) as it does its own. It makes or presents the window
    // as a launch does, then shows the reminder. What arrives is checked again here: anything on the session bus
    // can send it.
    let show = gio::SimpleAction::new(SHOW_REMINDER, Some(glib::VariantTy::STRING));
    let weak = app.downgrade();
    show.connect_activate(move |_, id| {
        let (Some(app), Some(id)) = (weak.upgrade(), id.and_then(|id| id.str())) else {
            return;
        };
        if !icloud_reminders::shown::valid_id(id) {
            return;
        }
        app.activate();
        if let Some(window) = shown.borrow().upgrade() {
            window.show_reminder(id);
        }
    });
    app.add_action(&show);
    // Keys with Ctrl, or a function key: they act in the text fields
    // too, so they stay accelerators. Ctrl+W and Ctrl+Q are each
    // window's `omui::quit_keys`, the overlay's `?` an `omui::Keys`.
    app.set_accels_for_action("win.refresh", &["<Ctrl>r", "F5"]);
    app.set_accels_for_action("win.new", &["<Ctrl>n"]);
    // Registered here, not by `run`, to know which instance this is before the action is sent: this one's own
    // action, or the first instance's. Without a session bus (as in QA) the app is its own first instance.
    if let Some(id) = reminder
        && app.register(gio::Cancellable::NONE).is_ok()
    {
        app.activate_action(SHOW_REMINDER, Some(&id.to_variant()));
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

    /// Omarchy knows an app by one name: the desktop entry is named after
    /// it, starts it with `<name> open`, and matches its windows by it.
    #[test]
    fn the_desktop_entry_is_the_one_name() {
        let entry = include_str!("../../../data/icloud-reminders.desktop");
        let lines: Vec<&str> = entry.lines().collect();
        for line in [
            "Exec=icloud reminders open",
            "Icon=icloud-reminders",
            "StartupWMClass=icloud-reminders",
        ] {
            assert!(lines.contains(&line), "{line} is not in the desktop entry:\n{entry}");
        }
        let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/icloud-reminders.svg");
        assert!(icon.is_file(), "{} is missing", icon.display());
        assert_eq!(super::NAME, env!("CARGO_PKG_NAME"));
    }

    #[test]
    fn the_application_id_is_a_valid_gapplication_id() {
        assert!(gtk::gio::Application::id_is_valid(super::APP_ID));
        // The short name is not one, which is why the two differ.
        assert!(!gtk::gio::Application::id_is_valid(super::NAME));
    }
}
