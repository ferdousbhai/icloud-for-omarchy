//! `icloud-findmy-app` opens the Find My window (GTK 4 with omui's look and
//! widgets and Omarchy's current theme, and libshumate's map); the desktop
//! entry runs it through `icloud findmy open`; `icloud findmy open ID` runs it
//! with `open` and the ID, which selects that device, in the window that is
//! already open when one is. The command line is `icloud findmy`.
//!
//! The window's code lives in this binary, not in the library: the command
//! line links the library, so no GTK code may reach it (not even through
//! generic code a debug build shares between modules of one crate).

mod devices;
mod map;
mod window;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};

/// The app's one name: its command, package, desktop entry, icon and the
/// Wayland app id of its window.
pub const NAME: &str = "icloud-findmy";
/// The GApplication id, which needs a dot and so cannot be [`NAME`]. It is
/// what makes a second launch show the first window, and what the window is
/// known by on the session bus (dev/preview.sh drives its actions there);
/// it stays as it was before the app had one name.
pub const APP_ID: &str = "com.ferdousbhai.IcloudFindMy";

/// The application's action that shows one device, its id the parameter: what `open ID` activates.
const SHOW_DEVICE: &str = "show-device";

fn main() {
    // `icloud findmy open` runs this binary with no arguments; `open` given here too is the window, and so is
    // `open` with one device's id, written as an id is. Anything else is refused: the command line is `icloud`.
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let device = match args.as_slice() {
        [] => None,
        [open] if open == "open" => None,
        [open, id] if open == "open" && id.to_str().is_some_and(icloud_findmy::seen::valid_id) => {
            id.to_str().map(String::from)
        }
        _ => {
            eprintln!(
                "icloud-findmy-app: the window takes `open` and a device's id; the command line is `icloud findmy`"
            );
            std::process::exit(1);
        }
    };
    // The one window, for the action below: the application keeps it, and it is gone once closed.
    let shown: Rc<RefCell<Weak<window::Window>>> = Rc::default();
    let keep = shown.clone();
    // "Find My" is Apple's name for the service: a brand, not translated.
    let app = icloud_app_ui::application(
        NAME,
        APP_ID,
        "Find My",
        &[("en", include_str!("../../i18n/en.json"))],
        window::CSS,
        move |app| {
            let window = window::Window::new(app);
            *keep.borrow_mut() = Rc::downgrade(&window);
            window.present();
        },
    );
    // `open ID`: an action of the application's, so that the launch that asks reaches the app already running
    // (GApplication sends an action to the first instance) as it does its own. It makes or presents the window
    // as a launch does, then shows the device. What arrives is checked again here: anything on the session bus
    // can send it.
    let show = gio::SimpleAction::new(SHOW_DEVICE, Some(glib::VariantTy::STRING));
    let weak = app.downgrade();
    show.connect_activate(move |_, id| {
        let (Some(app), Some(id)) = (weak.upgrade(), id.and_then(|id| id.str())) else {
            return;
        };
        if !icloud_findmy::seen::valid_id(id) {
            return;
        }
        app.activate();
        if let Some(window) = shown.borrow().upgrade() {
            window.show_device(id);
        }
    });
    app.add_action(&show);
    app.set_accels_for_action("win.refresh", &["<Ctrl>r", "F5"]);
    // Registered here, not by `run`, to know which instance this is before the action is sent: this one's own
    // action, or the first instance's. Without a session bus (as in QA) the app is its own first instance.
    if let Some(id) = device
        && app.register(gio::Cancellable::NONE).is_ok()
    {
        app.activate_action(SHOW_DEVICE, Some(&id.to_variant()));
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

    /// Every file that carries the name: the desktop entry is named by it,
    /// opens the window through it, and tells Hyprland the class the window
    /// has; the icon is named by it too.
    #[test]
    fn the_desktop_entry_is_the_one_name() {
        let entry = include_str!("../../../data/icloud-findmy.desktop");
        for line in [
            "Exec=icloud findmy open",
            "Icon=icloud-findmy",
            "StartupWMClass=icloud-findmy",
        ] {
            assert!(entry.lines().any(|l| l == line), "{line} is missing");
        }
        let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        assert!(data.join("icloud-findmy.svg").is_file());
        assert_eq!(super::NAME, "icloud-findmy");
        assert!(gtk::gio::Application::id_is_valid(super::APP_ID));
    }
}
