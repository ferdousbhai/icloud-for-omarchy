//! What the windows of the iCloud GTK apps share (Photos, Notes, Find My,
//! Reminders, Contacts, Calendar and Mail): the application each window runs
//! in, under the app's one short name ([`application`]),
//! the strings of this crate in every language ([`register_catalogs`],
//! [`catalog_check`]), the version their menus tell ([`append_version`]),
//! and the sign-in banner ([`SignInBanner`]), drawn by
//! [omui](https://github.com/ferdousbhai/omui), whose `application` and
//! `background` the apps' windows use. Internal: it builds no binary and
//! ships in no package of its own.
//!
//! This is the GTK half of `icloud-app` (`app/`), and a crate of its own
//! rather than a feature of that one for a reason: the apps' command lines
//! link `icloud-app` and must not load GTK (`cli/tests/links.rs` and each
//! app's `cli/tests/<app>.rs` check). A debug build shares generic code between the modules of one
//! crate, so GTK code anywhere in a crate a command line links ends up in
//! that command line. Only the `*-app` binaries may use this crate; nothing
//! an app's library uses belongs here.

mod banner;
mod channel;

use std::path::Path;

pub use banner::{SignInBanner, sign_in_ask};
pub use channel::{UiSender, ui_channel};
use gtk::gio;
use omui::{i18n, icons::name};

/// The version installed: the package's own, which names the build too
/// (packaging/PKGBUILD), or the workspace's in a plain cargo build.
pub const VERSION: &str = match option_env!("ICLOUD_PKGVER") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Adds the version to a window's menu, in the language of the moment. It
/// is only told, so it has no action.
pub fn append_version(menu: &gio::Menu) {
    menu.append(Some(&omui::tr!("Version {}", VERSION)), None);
}

/// The main menu of a window that has no other: it tells the version.
pub fn main_menu_button() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    let button = omui::icon_menu_button(name::MENU, "", &menu);
    i18n::bind_tooltip(&button, "Main Menu");
    i18n::bind(&button, move |_| {
        menu.remove_all();
        append_version(&menu);
    });
    button
}

/// This crate's own strings (the banner's), in every language it has a
/// catalog for. [`application`] registers them; an app that builds its
/// application another way calls this before it does.
pub fn register_catalogs() {
    omui::i18n::register_all(&[("en", ENGLISH)]);
}

/// This crate's `en.json`.
const ENGLISH: &str = include_str!("i18n/en.json");

/// The application of the app whose one name is `name` (`icloud-photos`:
/// its command, package, desktop entry, icon, and the Wayland app id of each
/// of its windows), with the GApplication id `id`, which needs a dot and so
/// cannot be the name (`com.ferdousbhai.IcloudPhotos`: what makes a second
/// launch show the first window, and what the window is known by on the
/// session bus). `catalogs` are the app's own, registered with this crate's
/// before omui's application starts; the rest is `omui::application`'s.
pub fn application(
    name: &'static str,
    id: &str,
    title: &str,
    catalogs: &[(&str, &str)],
    app_css: &'static str,
    open: impl Fn(&gtk::Application) + 'static,
) -> gtk::Application {
    register_catalogs();
    omui::i18n::register_all(catalogs);
    // omui gives every window added to the application `name` as its
    // Wayland app id, on every map, and makes it the program's name.
    omui::application(id, name, title, app_css, open)
}

/// The catalog test of an app whose crate is at `manifest_dir` (its
/// `src/` and `src/i18n/`), knowing this crate's functions that take an
/// app's text ([`sign_in_ask`]):
///
/// ```ignore
/// icloud_app_ui::catalog_check(env!("CARGO_MANIFEST_DIR")).assert_ok();
/// ```
pub fn catalog_check(manifest_dir: impl AsRef<Path>) -> omui::i18n::CatalogCheck {
    let root = manifest_dir.as_ref();
    omui::i18n::CatalogCheck::new(root.join("src"), root.join("src/i18n")).function("sign_in_ask", 0, false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_catalogs_match_the_sources() {
        super::catalog_check(env!("CARGO_MANIFEST_DIR")).assert_ok();
    }

    /// An app's own text handed to `sign_in_ask` is the app's to list.
    #[test]
    fn an_app_lists_the_ask_it_hands_the_banner() {
        let app = icloud_session::temp::tempdir().unwrap();
        std::fs::create_dir_all(app.path().join("src/i18n")).unwrap();
        std::fs::write(
            app.path().join("src/main.rs"),
            "fn main() { let _ = icloud_app_ui::sign_in_ask(\"Sign in to see your things\"); }",
        )
        .unwrap();
        std::fs::write(app.path().join("src/i18n/en.json"), "{}").unwrap();
        let problems = super::catalog_check(app.path()).problems();
        assert_eq!(problems, ["missing from en.json: \"Sign in to see your things\""]);
        std::fs::write(
            app.path().join("src/i18n/en.json"),
            r#"{"Sign in to see your things": "Sign in to see your things"}"#,
        )
        .unwrap();
        assert!(super::catalog_check(app.path()).problems().is_empty());
    }
}
