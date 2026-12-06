//! `icloud-mail-app` opens the Mail window (GTK 4, with omui's look and widgets and Omarchy's current theme);
//! `icloud mail open` runs it, as the desktop entry does; `icloud mail open ID` runs it with `open` and the ID of a
//! conversation or a draft, which it shows, in the window that is already open when one is.
//!
//! The window's code lives in this binary, not in the library: the command line (`icloud`) links the library, and no
//! GTK or web engine may reach it. The window calls the library in this process for everything it asks of iCloud.

mod compose;
mod page;
mod window;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};

/// The app's one name: its package, desktop entry, icon, and the Wayland app id of its windows.
pub const NAME: &str = "icloud-mail";
/// The GApplication id, which needs a dot and so cannot be [`NAME`]: what makes a second launch reach the first.
pub const APP_ID: &str = "com.ferdousbhai.IcloudMail";

/// The application's action that shows one conversation or draft, its ID the parameter: what `open ID` activates.
const SHOW: &str = "show-mail";

fn main() {
    // `icloud mail open` runs this binary with no arguments; `open` given here too is the window, and so is `open`
    // with an ID written as a conversation's or a draft's is. Anything else is refused: the command line is `icloud`.
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let wanted = match args.as_slice() {
        [] => None,
        [open] if open == "open" => None,
        [open, id] if open == "open" && id.to_str().and_then(icloud_mail::open::Target::parse).is_some() => {
            id.to_str().map(String::from)
        }
        _ => {
            eprintln!(
                "icloud-mail-app: the window takes `open` and a conversation's or a draft's ID; the command line is `icloud mail`"
            );
            std::process::exit(1);
        }
    };
    // The one window, for the action below: the application keeps it, and it is gone once closed.
    let shown: Rc<RefCell<Weak<window::Window>>> = Rc::default();
    let keep = shown.clone();
    let app = icloud_app_ui::application(
        NAME,
        APP_ID,
        "Mail",
        &[("en", include_str!("../../i18n/en.json"))],
        window::CSS,
        move |app| {
            let existing = keep.borrow().upgrade();
            match existing {
                Some(window) => window.present(),
                None => {
                    let window = window::Window::new(app);
                    *keep.borrow_mut() = Rc::downgrade(&window);
                    window.present();
                }
            }
        },
    );
    // `open ID`: an action of the application's, so that the launch that asks reaches the app already running as it
    // does its own. What arrives is checked again here: anything on the session bus can send it.
    let show = gio::SimpleAction::new(SHOW, Some(glib::VariantTy::STRING));
    let weak = app.downgrade();
    show.connect_activate(move |_, id| {
        let (Some(app), Some(id)) = (weak.upgrade(), id.and_then(|id| id.str())) else {
            return;
        };
        if icloud_mail::open::Target::parse(id).is_none() {
            return;
        }
        app.activate();
        if let Some(window) = shown.borrow().upgrade() {
            window.show(id);
        }
    });
    app.add_action(&show);
    // Keys with Ctrl, or a function key: they act in the text fields too, so they stay accelerators.
    app.set_accels_for_action("win.refresh", &["<Ctrl>r", "F5"]);
    app.set_accels_for_action("win.compose", &["<Ctrl>n"]);
    app.set_accels_for_action("win.search", &["<Ctrl>f"]);
    if let Some(id) = wanted
        && app.register(gio::Cancellable::NONE).is_ok()
    {
        app.activate_action(SHOW, Some(&id.to_variant()));
    }
    // The program's name alone: `open`, if given, is not for GApplication's own option parsing.
    std::process::exit(app.run_with_args(&[NAME]).get().into());
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_catalogs_match_the_sources() {
        // The window's buttons are given their tooltips in English, translated as they are bound.
        icloud_app_ui::catalog_check(env!("CARGO_MANIFEST_DIR"))
            .function("tip_button", 1, false)
            .function("glyph_button", 1, false)
            .assert_ok();
    }

    /// Omarchy knows an app by one name: the desktop entry is named after it, starts it with `icloud mail open`, and
    /// matches its windows by it.
    #[test]
    fn the_desktop_entry_is_the_one_name() {
        let entry = include_str!("../../../data/icloud-mail.desktop");
        let lines: Vec<&str> = entry.lines().collect();
        for line in [
            "Name=Mail",
            "Exec=icloud mail open",
            "Icon=icloud-mail",
            "StartupWMClass=icloud-mail",
        ] {
            assert!(lines.contains(&line), "{line} is not in the desktop entry:\n{entry}");
        }
        let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/icloud-mail.svg");
        assert!(icon.is_file(), "{} is missing", icon.display());
        assert_eq!(super::NAME, env!("CARGO_PKG_NAME"));
    }

    #[test]
    fn the_application_id_is_a_valid_gapplication_id() {
        assert!(gtk::gio::Application::id_is_valid(super::APP_ID));
        assert!(!gtk::gio::Application::id_is_valid(super::NAME));
    }
}
