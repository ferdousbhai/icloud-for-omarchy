//! The window: the toolbar, the banners, the panes in their three layouts,
//! and the status line, and what choosing, opening and saving a note does.
//!
//! A wide window shows the folder list and the note list as two panes beside
//! the editor; a narrower one (a half-screen split) shows one sidebar
//! instead, the folders and their notes as a tree. The two panes give way to
//! the tree before the editor would get less than a comfortable width beside
//! them: about 60 characters of a note plus its margins (1062 px in all, so
//! half of a 1920 px screen has the tree). Narrower than the tree's and the
//! editor's least together, the window shows one of them at a time, and the
//! toolbar's sidebar button switches between them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::{gio, glib, prelude::*};
use icloud_notes::backend::{Backend, Event, Role};
use icloud_notes::lock::Taken;
use icloud_notes::sync::NotSent;
use icloud_notes::syncmodel;
use icloud_notes::vault::Vault;
use omui::i18n::{bind, bind_label, bind_tooltip};
use omui::icons::name;
use omui::{tr, trn};

use crate::actions;
use crate::attach::Strip;
use crate::banners::Banners;
use crate::conflicts::Conflicts;
use crate::editor::Editor;
use crate::lists::{self, Handlers, Item, Lists};
use crate::settings::Settings;

/// The folder list's and the note list's widths beside the editor at
/// first, and the least each is dragged to: the split's divider sets the two
/// together, the handle between them the folder list's.
pub const FOLDER_PANE: i32 = 210;
const FOLDER_LEAST: i32 = 150;
pub const NOTE_PANE: i32 = 290;
const NOTE_LEAST: i32 = 200;
/// The tree's width at first, and the least and the most the divider drags it to.
pub const TREE_PANE: i32 = 260;
const TREE_LEAST: i32 = 200;
const TREE_MOST: i32 = 500;
/// The least the editor is given, and the width it is comfortable at.
const EDITOR_LEAST: i32 = 320;
const EDITOR_COMFORT: i32 = 560;
/// From this width the window has the two lists beside the editor.
const WIDE_FROM: i32 = FOLDER_PANE + NOTE_PANE + EDITOR_COMFORT + 2;
/// The most the two lists are dragged to together: the editor keeps its
/// least beside them at the narrowest wide window.
const LISTS_MOST: i32 = WIDE_FROM - EDITOR_LEAST - 2;
/// Below this width it shows the tree or the editor, one at a time.
const ONE_PANE_BELOW: i32 = TREE_LEAST + EDITOR_LEAST + 1;
/// Between the toolbar's buttons, as GTK's header bar spaces what is packed into it.
const TOOLBAR_SPACING: i32 = 6;
/// Edits are written once typing has paused this long.
const AUTOSAVE: Duration = Duration::from_millis(1500);

/// Over omui's stylesheet: the panes, the note rows and badges, the editor,
/// the status line.
pub const CSS: &str = "
.note-pane { background: @om_panel; border-right: 1px solid alpha(@om_text, 0.07); }
.note-pane:dir(rtl) { border-right: none; border-left: 1px solid alpha(@om_text, 0.07); }
.pane-title { font-size: 1.25em; font-weight: 500; letter-spacing: -0.01em; margin: 14px 20px 2px 20px; }
.pane-caption { color: @om_dim_text; margin: 14px 18px 6px 18px; font-size: 0.76em; font-weight: 600; letter-spacing: 0.08em; text-transform: uppercase; }
.list-summary { margin: 0 20px 6px 20px; }
.folder-list, .note-tree { background: none; }
.note-list { background: none; padding: 0 8px; }
.note-list > row { border: none; border-radius: var(--om-radius-small); margin: 1px 0; padding: 10px 12px; }
.note-list > row:selected, .note-list > row:selected:hover {
  background-color: alpha(@om_text, 0.08);
  background-image: linear-gradient(@om_accent, @om_accent);
  background-position: 0 50%;
  background-repeat: no-repeat;
  background-size: 2px 16px;
}
.note-list > row:selected:dir(rtl), .note-list > row:selected:hover:dir(rtl) { background-position: 100% 50%; }
.tree-row { border-spacing: 6px; }
.note-tree > row.current { background: alpha(@om_text, 0.08); }
button.chevron { min-width: 12px; min-height: 12px; padding: 0; }
button.chevron image { -gtk-icon-size: 12px; color: @om_dim_text; }
.badges { margin-top: 2px; }
.badge.muted { background: alpha(@om_text, 0.07); color: @om_dim_text; }
.drag-note { background: @om_elevated; border: 1px solid alpha(@om_accent, 0.7); border-radius: var(--om-radius-small); padding: 4px 10px; box-shadow: 0 8px 24px alpha(@om_shadow, 0.7); }
entry.note-title { font-size: 1.55em; font-weight: 600; letter-spacing: -0.015em; background: none; border-color: transparent; box-shadow: none; }
entry.note-title:focus-within { background: transparent; border-color: alpha(@om_text, 0.14); box-shadow: none; }
.conflict-card { padding: 14px; border-radius: var(--om-radius); }
.warning-card { background: alpha(@om_warning, 0.10); }
.warning-card image.warning { color: @om_warning; -gtk-icon-size: 18px; }
button.version-card { padding: 14px; border-radius: var(--om-radius); background: @om_raised; border: 1px solid alpha(@om_text, 0.08); }
button.version-card:hover { background: mix(@om_raised, @om_text, 0.03); }
button.version-card.picked { border: 2px solid @om_accent; background: alpha(@om_accent, 0.07); }
image.unpicked { opacity: 0.3; }
.conflict-line { padding: 2px 6px; border-radius: var(--om-radius-tiny); }
.changed-line { background: alpha(@om_accent, 0.12); box-shadow: inset 2px 0 @om_accent; }
.changed-line:dir(rtl) { box-shadow: inset -2px 0 @om_accent; }
.status-bar { background: @om_panel; border-top: 1px solid alpha(@om_text, 0.07); padding: 4px 16px; border-spacing: 8px; }
.status-bar label { font-size: 0.82em; }
.notice { color: @om_accent; }
.pane-grip { min-width: 5px; }
.unsaved { color: @om_warning; }
button.header-action.sync-error { color: @om_danger; }
button.header-action.sync-warning { color: @om_warning; }
";

/// The window's parts that change after it is built, and its state.
pub struct Ui {
    me: Weak<Ui>,
    pub backend: RefCell<Backend>,
    pub window: gtk::ApplicationWindow,
    pub shell: Rc<omui::Shell>,
    pub split: omui::Split,
    /// The sidebar: the two lists ("panes"), or the tree ("tree").
    pub sidebar: gtk::Stack,
    pub sidebar_button: gtk::Button,
    pub sync_status_button: gtk::Button,
    /// The folder list, whose width the handle on its end edge drags.
    folder_pane: gtk::Box,
    /// The sidebar's width with the two lists and with the tree (the
    /// divider's), kept for the layout not on screen and the next start.
    sidebar_widths: Cell<[i32; 2]>,
    pub narrow: Cell<bool>,
    /// The window has had its first layout.
    laid_out: Cell<bool>,
    pub lists: Lists,
    pub handlers: Rc<Handlers>,
    pub folder_title: gtk::Label,
    pub list_summary: gtk::Label,
    tree_summary: gtk::Label,
    /// The tree's open folders ("" is All Notes).
    pub expanded: RefCell<Vec<String>>,
    /// Set from an arrow key in the tree until the window is next idle and
    /// opens the note the arrows reached: that note, once the list has moved
    /// the keyboard to it (none for a folder).
    reached: RefCell<Option<Option<Item>>>,
    pub editor: Editor,
    pub conflicts: Conflicts,
    pub strip: Strip,
    /// Where Attach asks for files: the desktop's portal.
    pub picker: Rc<dyn omui::FilePicker>,
    /// The question a close asks about edits that cannot be saved is on screen.
    close_asked: Cell<bool>,
    /// That question was answered with Discard: the close it then asks for goes through.
    close_discards: Cell<bool>,
    /// What the search boxes hold (both layouts' share it), and what it found.
    pub query: RefCell<String>,
    pub hits: RefCell<Option<Vec<lists::Hit>>>,
    /// The search read only the first notes of a larger vault.
    pub search_truncated: Cell<bool>,
    /// Recall's ranking by meaning: which search it is for, and its delay.
    pub meaning: crate::search::Meaning,
    /// In-memory, stat-cached search index shared with background search threads.
    pub search_index: Arc<icloud_notes::index::SearchIndex>,
    search_boxes: [gtk::SearchEntry; 2],
    autosave: RefCell<Option<glib::SourceId>>,
    /// The editor's font zoom (Ctrl++, Ctrl+-, Ctrl+0), and the style that sets it.
    pub zoom: Cell<f64>,
    zoom_style: gtk::CssProvider,
    pub status: gtk::Label,
    /// What the status line and the notice say, built again in the
    /// language of the moment after a switch.
    status_text: RefCell<Text>,
    /// The status line tells of a run under way ("Pull…"), which says
    /// "Ready." once a run that changed nothing ends.
    status_busy: Cell<bool>,
    pub notice: gtk::Label,
    notice_text: RefCell<Text>,
    pub unsaved: gtk::Label,
    pub spinner: gtk::Spinner,
    pub banners: Banners,
    // ---- syncing (syncing.rs)
    /// The first sync has been started (or decided against).
    pub started: Cell<bool>,
    /// icloud-session's sign-in window is open, or was asked for.
    pub signing_in: Cell<bool>,
    /// A clone waits for the sign-in it asked for.
    pub clone_wanted: Cell<bool>,
    /// Failed pulls in a row (at most 4), which slow the step down.
    pub poll_failures: Cell<u32>,
    /// When the window last synced or asked the engine to.
    pub last_sync: Cell<Option<Instant>>,
    /// The editor waits, read-only, for a pull to bring the latest copy.
    pub freshening: Cell<bool>,
    pub soon: RefCell<Option<glib::SourceId>>,
    /// What stops the engine's run under way, for a close that writes the
    /// save waiting for it.
    pub run_stopper: RefCell<Option<icloud_notes::engine::Stopper>>,
    /// The window looks again for the vault's lock another process holds,
    /// for the run that waits for it (if any).
    pub lock_retry: Cell<bool>,
    pub waiting_run: Cell<Option<icloud_notes::sync::Kind>>,
    /// The engine's message when it refused a push that would delete most of
    /// the vault; empty once a push goes through.
    pub deletions_refused: RefCell<String>,
    /// The last sync failure `(code, message)` to surface on the banner and
    /// toolbar button; `None` once a sync succeeds.
    pub sync_problem: RefCell<Option<(String, String)>>,
    /// A push preview (`Sync status`) read is already in flight.
    pub status_loading: Cell<bool>,
    /// The notes the last push, or Sync status, would not simply push, by
    /// vault-relative file.
    pub statuses: RefCell<HashMap<String, NotSent>>,
    /// What the vault is watched by, and for which folders and note.
    watching: RefCell<(String, Vec<gio::FileMonitor>)>,
    reread: RefCell<Option<glib::SourceId>>,
}

/// A line the window shows, made again after each switch of language: the
/// English is translated as it is called. Text from the library or the
/// engine (a refusal, an error) is English, and is shown as it is
/// ([`as_is`]).
pub type Text = Rc<dyn Fn() -> String>;

/// Text that is the same in every language: the library's, the engine's.
pub fn as_is(text: impl Into<String>) -> impl Fn() -> String + 'static {
    let text = text.into();
    move || text.clone()
}

pub struct Window;

impl Window {
    /// The window, built: its state, which holds the window itself (`Ui::window`).
    #[allow(clippy::new_ret_no_self)]
    pub fn new(app: &gtk::Application) -> Rc<Ui> {
        let saved = Settings::load();
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Notes")
            .icon_name(crate::NAME)
            .default_width(saved.width)
            .default_height(saved.height)
            .width_request(440)
            .build();

        // ---- the toolbar
        let header = omui::header(None);
        // The sidebar button's tooltip says what it does now (sync_sidebar_button).
        let sidebar_button = omui::icon_button(name::SIDEBAR, "");
        let new_folder = omui::icon_button(name::NEW_FOLDER, "");
        bind_tooltip(&new_folder, "New folder");
        new_folder.set_action_name(Some("win.new-folder"));
        let new_note = omui::icon_button(name::COMPOSE, "");
        bind_tooltip(&new_note, "New note (Ctrl+N)");
        new_note.set_action_name(Some("win.new-note"));
        let delete = omui::icon_button(name::DELETE, "");
        bind_tooltip(&delete, "Delete note");
        delete.set_action_name(Some("win.delete-note"));
        let rename = omui::icon_button(name::EDIT, "");
        bind_tooltip(&rename, "Rename note");
        rename.set_action_name(Some("win.rename-note"));
        let separator = || gtk::Separator::new(gtk::Orientation::Vertical);
        let sidebar_separator = separator();
        for widget in [
            sidebar_button.upcast_ref::<gtk::Widget>(),
            sidebar_separator.upcast_ref(),
            new_folder.upcast_ref(),
            new_note.upcast_ref(),
            separator().upcast_ref(),
            delete.upcast_ref(),
            rename.upcast_ref(),
        ] {
            header.pack_start(widget);
        }
        let checklist = omui::icon_button(name::CHECKED, "");
        bind_tooltip(&checklist, "Checklist (Ctrl+Enter)");
        checklist.set_action_name(Some("win.checklist"));
        let bold = omui::icon_button(name::BOLD, "");
        bind_tooltip(&bold, "Bold (Ctrl+B)");
        bold.set_action_name(Some("win.bold"));
        let italic = omui::icon_button(name::ITALIC, "");
        bind_tooltip(&italic, "Italic (Ctrl+I)");
        italic.set_action_name(Some("win.italic"));
        let link = omui::icon_button(name::LINK, "");
        bind_tooltip(&link, "Link (Ctrl+K)");
        link.set_action_name(Some("win.link"));
        let attach = omui::icon_button(name::ATTACH, "");
        bind_tooltip(&attach, "Attach a file (or drop or paste one)");
        attach.set_action_name(Some("win.attach"));
        let sync_status = omui::icon_button(name::REFRESH, "");
        sync_status.set_action_name(Some("win.sync-status"));
        let (menu, styles_menu, relabel_menu) = more_menu();
        let more = omui::icon_menu_button(name::MORE, "", &menu);
        bind_tooltip(&more, "More");
        relabel_menu();
        omui::i18n::on_change(&more, relabel_menu);
        let styles = gtk::Box::new(gtk::Orientation::Horizontal, TOOLBAR_SPACING);
        for button in [&bold, &italic, &link] {
            styles.append(button);
        }
        // pack_end goes from the right edge inwards.
        for widget in [
            more.upcast_ref::<gtk::Widget>(),
            sync_status.upcast_ref(),
            separator().upcast_ref(),
            attach.upcast_ref(),
            gives_way(&styles, styles_menu).upcast_ref(),
            checklist.upcast_ref(),
        ] {
            header.pack_end(widget);
        }
        window.set_titlebar(Some(&header));

        let ui = Rc::new_cyclic(|weak: &Weak<Ui>| {
            let handlers = Rc::new(handlers(weak));
            let lists = Lists::new(handlers.clone());
            let search_box = || {
                let entry = gtk::SearchEntry::builder()
                    .margin_start(12)
                    .margin_end(12)
                    .margin_top(8)
                    .margin_bottom(6)
                    .build();
                bind(&entry, |entry| entry.set_placeholder_text(Some(&tr("Search notes"))));
                entry
            };
            let search_boxes = [search_box(), search_box()];
            // Bound, not copied on search-changed: GTK sends that late, and the copy would undo what was typed since.
            search_boxes[0]
                .bind_property("text", &search_boxes[1], "text")
                .bidirectional()
                .build();

            // ---- the panes
            let lists_width = saved.folder_pane + saved.note_pane;
            // window.json may hold lists narrower than both panes' least; the least folder pane then wins.
            let folder_most = (lists_width.min(LISTS_MOST) - NOTE_LEAST).max(FOLDER_LEAST);
            let folder_pane = pane("sidebar", saved.folder_pane.clamp(FOLDER_LEAST, folder_most));
            // The brand, which no language translates.
            let caption = omui::label("ICLOUD", "dim-label");
            caption.add_css_class("pane-caption");
            folder_pane.append(&caption);
            folder_pane.append(&lists.folder_pane);
            let note_pane = pane("note-pane", NOTE_LEAST);
            note_pane.set_hexpand(true);
            let folder_title = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["pane-title"])
                .build();
            let list_summary = gtk::Label::builder()
                .xalign(0.0)
                .css_classes(["caption", "dim-label", "list-summary"])
                .build();
            note_pane.append(&folder_title);
            note_pane.append(&search_boxes[0]);
            note_pane.append(&list_summary);
            note_pane.append(&lists.note_pane);
            let panes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            // The note list keeps its least beside it.
            let w = weak.clone();
            panes.append(&resizable(&folder_pane, FOLDER_LEAST, move || {
                w.upgrade().map_or(FOLDER_LEAST, |ui| ui.sidebar.width() - NOTE_LEAST)
            }));
            panes.append(&note_pane);
            let tree_pane = pane("sidebar", TREE_LEAST);
            tree_pane.append(&search_boxes[1]);
            let tree_summary = gtk::Label::builder()
                .xalign(0.0)
                .css_classes(["caption", "dim-label", "list-summary"])
                .visible(false)
                .build();
            tree_pane.append(&tree_summary);
            tree_pane.append(&lists.tree_pane);
            let sidebar = gtk::Stack::builder().hhomogeneous(false).build();
            sidebar.add_named(&panes, Some("panes"));
            sidebar.add_named(&tree_pane, Some("tree"));

            let editor = Editor::new();
            editor.widget.set_width_request(EDITOR_LEAST);
            let conflicts = Conflicts::new();
            let strip = Strip::new();
            editor.page.insert_child_after(&strip.widget, Some(&editor.not_sent));
            editor
                .page
                .insert_child_after(&conflicts.unreadable, Some(&strip.widget));
            editor.page.append(&conflicts.picker);

            // The divider drags the sidebar within each layout's limits
            // (set_narrow), and no wider than leaves the editor its least.
            let split = omui::Split::new(&sidebar, &editor.widget, (TREE_LEAST, TREE_MOST), Some(ONE_PANE_BELOW));
            split.set_resizable(true);
            split.widget.set_vexpand(true);

            // ---- the status line
            let spinner = omui::spinner();
            spinner.set_visible(false);
            let status = gtk::Label::builder()
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label"])
                .build();
            let notice = gtk::Label::builder()
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(60)
                .css_classes(["notice"])
                .visible(false)
                .build();
            let unsaved = gtk::Label::builder().css_classes(["unsaved"]).visible(false).build();
            bind_label(&unsaved, "● unsaved");
            let status_bar = gtk::Box::builder().css_classes(["status-bar"]).build();
            status_bar.append(&spinner);
            status_bar.append(&status);
            status_bar.append(&notice);
            status_bar.append(&unsaved);

            let banners = Banners::new();
            let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
            content.append(&banners.widget);
            content.append(&split.widget);
            content.append(&status_bar);
            let shell = omui::Shell::new(&window, &content);

            Ui {
                me: weak.clone(),
                backend: RefCell::new(Backend::new(Vault::locate(None), Role::App)),
                window: window.clone(),
                shell,
                split,
                sidebar,
                sidebar_button: sidebar_button.clone(),
                sync_status_button: sync_status.clone(),
                folder_pane,
                sidebar_widths: Cell::new([lists_width, saved.tree_pane]),
                narrow: Cell::new(false),
                laid_out: Cell::new(false),
                lists,
                handlers,
                folder_title,
                list_summary,
                expanded: RefCell::new(saved.expanded),
                reached: RefCell::default(),
                editor,
                conflicts,
                strip,
                picker: Rc::new(omui::PortalFilePicker::new()),
                close_asked: Cell::new(false),
                close_discards: Cell::new(false),
                query: RefCell::default(),
                hits: RefCell::default(),
                search_truncated: Cell::new(false),
                meaning: Default::default(),
                search_index: Arc::new(icloud_notes::index::SearchIndex::new()),
                search_boxes,
                tree_summary,
                autosave: RefCell::default(),
                zoom: Cell::new(saved.zoom),
                zoom_style: gtk::CssProvider::new(),
                status,
                status_text: RefCell::new(Rc::new(String::new)),
                status_busy: Cell::new(false),
                notice,
                notice_text: RefCell::new(Rc::new(String::new)),
                unsaved,
                spinner,
                banners,
                started: Cell::new(false),
                signing_in: Cell::new(false),
                clone_wanted: Cell::new(false),
                poll_failures: Cell::new(0),
                last_sync: Cell::new(None),
                freshening: Cell::new(false),
                soon: RefCell::default(),
                run_stopper: RefCell::default(),
                lock_retry: Cell::new(false),
                waiting_run: Cell::new(None),
                deletions_refused: RefCell::default(),
                sync_problem: RefCell::default(),
                status_loading: Cell::new(false),
                statuses: RefCell::default(),
                watching: RefCell::default(),
                reread: RefCell::default(),
            }
        });
        ui.banners.connect(&ui);

        // ---- the layouts
        let weak = Rc::downgrade(&ui);
        sidebar_button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.toggle_sidebar();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.split.connect_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.sync_sidebar_button();
            }
        });
        let weak = Rc::downgrade(&ui);
        omui::on_narrow(&ui.split.widget, WIDE_FROM, move |narrow| {
            if let Some(ui) = weak.upgrade() {
                ui.set_narrow(narrow);
            }
        });
        sidebar_button
            .bind_property("visible", &sidebar_separator, "visible")
            .sync_create()
            .build();

        // ---- the editor
        let weak = Rc::downgrade(&ui);
        ui.editor.buffer.connect_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.text_changed();
            }
        });

        gtk::style_context_add_provider_for_display(
            &gtk::prelude::WidgetExt::display(&window),
            &ui.zoom_style,
            omui::APP_PRIORITY,
        );
        ui.zoom(saved.zoom);
        actions::add(&ui);
        crate::attach::connect(&ui);
        ui.pane_keys();
        crate::keys::install(&ui);
        // What is not a fixed label follows the language as the window
        // builds it: the lists, the note's header, the banners, the lines.
        let weak = Rc::downgrade(&ui);
        omui::i18n::on_change(&window, move || {
            if let Some(ui) = weak.upgrade() {
                ui.relabel();
            }
        });
        let weak = Rc::downgrade(&ui);
        window.connect_close_request(move |_| match weak.upgrade() {
            Some(ui) if !ui.may_close() => glib::Propagation::Stop,
            Some(ui) => {
                ui.settings().save();
                glib::Propagation::Proceed
            }
            None => glib::Propagation::Proceed,
        });
        // Editing the latest copy: focusing the editor, or the first key typed
        // into an untouched note, pulls first when the last pull is a minute
        // old; that key is dropped rather than typed into a copy about to change.
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(&ui);
        focus.connect_enter(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.pull_if_stale();
            }
        });
        ui.editor.view.add_controller(focus);
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&ui);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(ui) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let types = key.to_unicode().is_some_and(|c| !c.is_control())
                && !modifiers.intersects(gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK);
            let edits = types || matches!(key, gtk::gdk::Key::BackSpace | gtk::gdk::Key::Delete);
            if edits && !ui.editor.dirty() && ui.pull_if_stale() {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        ui.editor.view.add_controller(keys);
        for entry in &ui.search_boxes {
            let weak = Rc::downgrade(&ui);
            entry.connect_search_changed(move |entry| {
                if let Some(ui) = weak.upgrade() {
                    ui.search(&entry.text());
                }
            });
            // Escape clears the search and goes back to the note.
            let weak = Rc::downgrade(&ui);
            entry.connect_stop_search(move |entry| {
                if let Some(ui) = weak.upgrade() {
                    entry.set_text("");
                    ui.editor.view.grab_focus();
                }
            });
            // Down goes on to the results.
            let keys = gtk::EventControllerKey::new();
            let weak = Rc::downgrade(&ui);
            keys.connect_key_pressed(move |_, key, _, _| {
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if key != gtk::gdk::Key::Down {
                    return glib::Propagation::Proceed;
                }
                let list = if ui.narrow.get() {
                    &ui.lists.tree
                } else {
                    &ui.lists.notes
                };
                list.child_focus(gtk::DirectionType::TabForward);
                glib::Propagation::Stop
            });
            entry.add_controller(keys);
        }
        ui.start();
        ui.show_banners();
        ui.start_syncing();
        // Everything else holds the state weakly: the window keeps it for as
        // long as it is open.
        let keep = ui.clone();
        window.connect_destroy(move |_| {
            let _ = &keep;
        });
        ui
    }
}

/// What the lists' rows do, for a window that may be gone.
fn handlers(weak: &Weak<Ui>) -> Handlers {
    let w = weak.clone();
    let chosen = move |item: &Item| {
        if let Some(ui) = w.upgrade() {
            ui.choose(item);
        }
    };
    let w = weak.clone();
    let activated = move |item: &Item| {
        if let Some(ui) = w.upgrade() {
            ui.activate(item);
        }
    };
    let w = weak.clone();
    let menu = move |item: &Item, list: &gtk::Widget, x: f64, y: f64| {
        if let Some(ui) = w.upgrade() {
            actions::row_menu(&ui, item, list, x, y);
        }
    };
    let w = weak.clone();
    let dropped = move |note: &Item, folder: &str| {
        if let Some(ui) = w.upgrade() {
            actions::drop_note(&ui, note, folder);
        }
    };
    Handlers {
        chosen: Box::new(chosen),
        menu: Box::new(menu),
        activated: Box::new(activated),
        dropped: Box::new(dropped),
    }
}

/// `pane` with a handle on its end edge (the right, left to right) that drags its width, from
/// `least` to what `most` says then.
fn resizable(pane: &gtk::Box, least: i32, most: impl Fn() -> i32 + 'static) -> gtk::Overlay {
    let overlay = gtk::Overlay::builder().child(pane).build();
    let grip = gtk::Box::builder()
        .halign(gtk::Align::End)
        .css_classes(["pane-grip"])
        .build();
    grip.set_cursor_from_name(Some("col-resize"));
    let drag = gtk::GestureDrag::new();
    let from = Rc::new(Cell::new(0));
    let (pane_at, from_at) = (pane.downgrade(), from.clone());
    drag.connect_drag_begin(move |_, _, _| {
        if let Some(pane) = pane_at.upgrade() {
            from_at.set(pane.width_request());
        }
    });
    let pane_at = pane.downgrade();
    drag.connect_drag_update(move |_, dx, _| {
        if let Some(pane) = pane_at.upgrade() {
            // The handle is on the pane's end edge: right to left, the pane grows to the left.
            let dx = if pane.direction() == gtk::TextDirection::Rtl {
                -dx
            } else {
                dx
            };
            pane.set_width_request((from.get() + dx as i32).clamp(least, most().max(least)));
        }
    });
    grip.add_controller(drag);
    overlay.add_overlay(&grip);
    overlay
}

/// A pane of the sidebar: a column `width` wide at the least, with `class`.
fn pane(class: &str, width: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .width_request(width)
        .css_classes([class])
        .build()
}

/// `buttons` at their own width while the toolbar has room for them, and off screen when it has not: they ask the
/// toolbar for no width at all, so they never keep the window wider than its one pane. Hidden by the window's width
/// instead, they would hold the window at the width that shows them. Their shortcuts stay, and while they are off
/// screen `menu`, a section of More, has them.
fn gives_way(buttons: &gtk::Box, menu: gio::Menu) -> gtk::ScrolledWindow {
    // A scrolled window that scrolls with no bar asks for no width of its own, and offers what it holds as the
    // width it would like.
    let holder = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(true)
        .child(buttons)
        .build();
    // Its adjustment changes with the width it is given: all of the buttons, or none.
    let buttons = buttons.downgrade();
    let section = menu.clone();
    holder.hadjustment().connect_changed(move |room| {
        if let Some(buttons) = buttons.upgrade() {
            let fits = room.upper() <= room.page_size();
            buttons.set_child_visible(fits);
            if fits != (section.n_items() == 0) {
                section.remove_all();
                if !fits {
                    styles_section(&section);
                }
            }
        }
    });
    // A menu item's label is set as it is added.
    omui::i18n::on_change(&holder, move || {
        if menu.n_items() > 0 {
            menu.remove_all();
            styles_section(&menu);
        }
    });
    holder
}

/// Bold, Italic and Link, as More's menu has them while the toolbar has no room.
fn styles_section(menu: &gio::Menu) {
    menu.append(Some(&tr("Bold")), Some("win.bold"));
    menu.append(Some(&tr("Italic")), Some("win.italic"));
    menu.append(Some(&tr("Link")), Some("win.link"));
}

/// More's menu, its first section, and what labels the rest in the language of the moment (a menu item's label is
/// set as it is added). The first section is empty until the toolbar has no room for Bold, Italic and Link
/// (`gives_way`).
fn more_menu() -> (gio::Menu, gio::Menu, impl Fn() + 'static) {
    let menu = gio::Menu::new();
    let styles = gio::Menu::new();
    menu.append_section(None, &styles);
    let note = gio::Menu::new();
    menu.append_section(None, &note);
    let app = gio::Menu::new();
    menu.append_section(None, &app);
    let relabel = move || {
        note.remove_all();
        note.append(Some(&tr("Note history")), Some("win.history"));
        note.append(Some(&tr("Export PDF")), Some("win.export-pdf"));
        note.append(Some(&tr("Keyboard shortcuts")), Some("win.shortcuts"));
        app.remove_all();
        app.append(Some(&tr("Refresh")), Some("win.refresh"));
        app.append(Some(&tr("Sync log")), Some("win.sync-log"));
        // Only told, so it has no action; the package's version names the build too (packaging/PKGBUILD).
        let version = option_env!("ICLOUD_PKGVER").unwrap_or(env!("CARGO_PKG_VERSION"));
        app.append(Some(&tr!("Version {}", version)), None);
    };
    (menu, styles, relabel)
}

impl Ui {
    /// The vault's lock, held for as long as the window is open so no
    /// background sync runs the engine beside it, and the first status.
    fn start(self: &Rc<Self>) {
        let taken = self.backend.borrow_mut().lock_vault();
        // The sync log is the engine's, in English like it.
        let line = match taken {
            Taken::Locked => None,
            Taken::Busy => Some(format!(
                "{} has the notes; syncing here waits for it.",
                self.backend.borrow().lock_holder()
            )),
            Taken::Failed => Some(format!(
                "Could not open the sync lock {}; nothing syncs until it opens.",
                self.backend.borrow().vault().lock_path().display()
            )),
        };
        if let Some(line) = line {
            self.backend.borrow_mut().log(&line);
        }
        if taken == Taken::Busy {
            self.wait_for_lock();
        }
        {
            let mut b = self.backend.borrow_mut();
            if !b.vault().left_icloud()
                && b.vault().cloned()
                && let Some(problem) = b.last_sync().and_then(|s| s.problem())
            {
                match problem.code.as_str() {
                    "sign_in_required" | "session_rejected" | "session_service" => {}
                    "too_many_deletions" => {
                        self.deletions_refused.replace(problem.message);
                    }
                    _ => {
                        self.sync_problem.replace(Some((problem.code, problem.message)));
                    }
                }
            }
            let vault = b.vault();
            if vault.left_icloud() {
                self.set_status(|| tr("Omacloud syncs this folder; iCloud is no longer used here."));
            } else if b.engine().is_none() {
                self.set_status(as_is(icloud_notes::sync::NOT_INSTALLED));
            } else if vault.cloned() {
                self.set_status(|| tr("Ready."));
            } else {
                self.set_status(|| tr("Not linked to iCloud yet. Press Clone."));
            }
        }
        self.sync_status_button();
        self.show_vault();
        self.warm_search_index();
    }

    // ---- the layouts ---------------------------------------------------------------

    /// Wide: the two lists. Narrow: the tree, and the button that puts the
    /// sidebar away. Either way the sidebar comes back.
    fn set_narrow(&self, narrow: bool) {
        let first = !self.laid_out.replace(true);
        let mut widths = self.sidebar_widths.get();
        if !first {
            widths[usize::from(self.narrow.get())] = self.split.sidebar_width();
            self.sidebar_widths.set(widths);
        }
        self.narrow.set(narrow);
        self.sidebar
            .set_visible_child_name(if narrow { "tree" } else { "panes" });
        self.split.set_sidebar_limits(if narrow {
            (TREE_LEAST, TREE_MOST)
        } else {
            (FOLDER_LEAST + NOTE_LEAST, LISTS_MOST)
        });
        self.split.set_sidebar_width(widths[usize::from(narrow)]);
        self.sidebar_button.set_visible(narrow);
        self.split.set_show_sidebar(true);
        self.split.set_show_content(false);
        if narrow {
            self.reveal_current();
        }
        self.show_lists();
        self.sync_sidebar_button();
        // At the start the arrows work the list (the folders, or the tree)
        // before anything is clicked.
        if first {
            focus_list(if narrow { &self.lists.tree } else { &self.lists.folders });
        }
    }

    /// Whether the sidebar is on screen.
    fn sidebar_shown(&self) -> bool {
        self.split.shows_sidebar() && !(self.split.is_collapsed() && self.split.shows_content())
    }

    /// The toolbar's sidebar button: one pane at a time, the tree or the
    /// editor; else the tree beside the editor, or not.
    fn toggle_sidebar(&self) {
        if !self.sidebar_shown() {
            self.split.set_show_sidebar(true);
            self.split.set_show_content(false);
        } else if self.split.is_collapsed() {
            self.split.set_show_content(true);
        } else {
            self.split.set_show_sidebar(false);
        }
    }

    fn sync_sidebar_button(&self) {
        let shown = self.sidebar_shown();
        let tip = if shown {
            tr("Hide the sidebar")
        } else {
            tr("Show the sidebar")
        };
        self.sidebar_button.set_tooltip_text(Some(&tip));
        self.sidebar_button
            .update_property(&[gtk::accessible::Property::Label(&tip)]);
        omui::set_class(&self.sidebar_button, "active", shown);
    }

    /// Whether the last sync problem is a transient network/offline failure.
    pub fn is_offline(&self) -> bool {
        self.sync_problem
            .borrow()
            .as_ref()
            .is_some_and(|(code, _)| code == "offline" || code == "network")
    }

    /// The non-offline sync failure message to show on the banner and Sync
    /// status dialog, if any.
    pub fn sync_error_message(&self) -> Option<String> {
        let problem = self.sync_problem.borrow();
        let (code, message) = problem.as_ref()?;
        (code != "offline" && code != "network").then(|| message.clone())
    }

    /// The Sync status toolbar button's icon, colour and tooltip for the
    /// current sync health (broken, offline, syncing, or healthy).
    pub fn sync_status_button(&self) {
        let (cloned, syncing, expired) = {
            let b = self.backend.borrow();
            (
                b.vault().cloned() && !b.vault().left_icloud(),
                b.sync_running(),
                b.auth_expired(),
            )
        };
        let offline = self.is_offline();
        let broken =
            cloned && !expired && (!self.deletions_refused.borrow().is_empty() || self.sync_error_message().is_some());
        let (icon, tip, error, warning) = if !cloned {
            (name::REFRESH, tr("Sync status"), false, false)
        } else if syncing {
            (name::REFRESH, tr("Syncing…"), false, false)
        } else if broken {
            (name::WARNING, tr("Sync failed"), true, false)
        } else if offline {
            (name::OFFLINE, tr("Offline"), false, true)
        } else {
            (name::REFRESH, tr("Sync status"), false, false)
        };
        self.sync_status_button.set_icon_name(icon);
        self.sync_status_button.set_tooltip_text(Some(&tip));
        let label = tr("Sync status");
        self.sync_status_button
            .update_property(&[gtk::accessible::Property::Label(&label)]);
        omui::set_class(&self.sync_status_button, "sync-error", error);
        omui::set_class(&self.sync_status_button, "sync-warning", warning);
    }

    /// Unfolds what it takes for the open note (or, with none, the selected
    /// folder) to show in the tree.
    fn reveal_current(&self) {
        let b = self.backend.borrow();
        let mut expanded = self.expanded.borrow_mut();
        let mut add = |folder: &str| {
            if !expanded.iter().any(|f| f == folder) {
                expanded.push(folder.to_string());
            }
        };
        let folder = b.current_folder();
        if b.current_note().is_empty() {
            let mut parent = icloud_notes::notetree::parent_of(folder);
            while !parent.is_empty() {
                add(parent);
                parent = icloud_notes::notetree::parent_of(parent);
            }
        } else if folder.is_empty() {
            add(""); // a note at the top of the vault is only under All Notes
        } else {
            let mut at = folder;
            while !at.is_empty() {
                add(at);
                at = icloud_notes::notetree::parent_of(at);
            }
        }
    }

    // ---- what is on screen ---------------------------------------------------------

    /// Everything the vault shows: the lists, the open note, the title.
    pub fn show_vault(&self) {
        self.show_lists();
        self.show_note_header();
        let b = self.backend.borrow();
        let title = match b.current_note() {
            "" => tr("Notes"),
            file => tr!("{} - Notes", lists::note_label(file)),
        };
        self.window.set_title(Some(&title));
        drop(b);
        actions::update(self);
        self.watch_vault();
    }

    /// The open note's title, as its list row shows it.
    pub fn note_title(&self) -> String {
        let b = self.backend.borrow();
        let file = b.current_note();
        let details = b.note_details(file);
        if details.title.is_empty() {
            lists::note_label(file).to_string()
        } else {
            details.title
        }
    }

    /// The editor's text at `zoom` times its size, within limits.
    pub fn zoom(&self, zoom: f64) {
        let zoom = zoom.clamp(0.5, 4.0);
        self.zoom.set(zoom);
        self.zoom_style
            .load_from_string(&format!("textview.note-text {{ font-size: {zoom:.3}em; }}"));
    }

    /// The lists of the layout on screen.
    pub(crate) fn show_lists(&self) {
        if self.narrow.get() {
            let expanded = self.expanded.borrow().clone();
            let weak = self.weak();
            let toggle: Rc<dyn Fn(&str)> = Rc::new(move |folder: &str| {
                if let Some(ui) = weak.upgrade() {
                    ui.toggle_folder(folder);
                }
            });
            let hits = self.hits.borrow();
            let mut b = self.backend.borrow_mut();
            lists::fill_tree(
                &self.lists.tree,
                &mut b,
                &expanded,
                hits.as_deref(),
                toggle,
                &self.handlers,
            );
            self.tree_summary.set_visible(hits.is_some());
            self.tree_summary.set_label(&match hits.as_deref() {
                Some([]) => tr("No matching notes"),
                Some(found) => summary(found, self.search_truncated.get()),
                None => String::new(),
            });
        } else {
            let b = self.backend.borrow();
            lists::fill_folders(&self.lists.folders, &b, &self.handlers);
            let statuses = self.statuses.borrow();
            let folder = b.current_folder().to_string();
            let pushed = |file: &str| match statuses
                .get(&icloud_notes_path(&folder, file))
                .map(|not_sent| not_sent.resolution.as_str())
            {
                Some("refused") => vec![(tr("push refused"), "error")],
                Some("conflict") => vec![(tr("remote changed"), "warning")],
                _ => Vec::new(),
            };
            let hits = self.hits.borrow();
            lists::fill_notes(&self.lists.notes, &b, hits.as_deref(), &pushed);
            self.folder_title.set_label(&lists::folder_label(b.current_folder()));
            let n = b.notes().len();
            self.list_summary.set_label(&match hits.as_deref() {
                Some(found) => summary(found, self.search_truncated.get()),
                None => trn!("{n} notes", n),
            });
        }
    }

    /// The editor's header: the date, the title of a file-titled note, and
    /// why it cannot be edited.
    pub fn show_note_header(&self) {
        let mut b = self.backend.borrow_mut();
        let file = b.current_note().to_string();
        if file.is_empty() {
            self.editor.close();
            return;
        }
        self.editor.widget.set_visible_child_name("note");
        let details = b.note_details(&file);
        self.editor.date.set_label(&if self.freshening.get() {
            tr("Getting the latest from iCloud…")
        } else {
            long_date(details.modified_ms)
        });
        let by_file_name = b.vault_title_mode() == "filename";
        self.editor.title.set_visible(by_file_name);
        if by_file_name {
            let title = if details.title.is_empty() {
                lists::note_label(&file)
            } else {
                &details.title
            };
            self.editor.title.set_text(title);
        }
        let reason = b.read_only_reason().to_string();
        self.editor.read_only.set_visible(!reason.is_empty());
        // The reason is the engine's, in English ("has tables").
        self.editor.read_only.set_label(&tr!(
            "Read-only here: this note {}. Edit it in Apple Notes, and the changes still sync here.",
            reason
        ));
        let statuses = self.statuses.borrow();
        let refused = statuses
            .get(&b.current_path())
            .filter(|not_sent| not_sent.resolution == "refused");
        self.editor.not_sent.set_visible(refused.is_some());
        // The engine's reason too: the lines, and what to write there.
        self.editor
            .not_sent
            .set_label(&refused.map_or_else(String::new, |not_sent| {
                tr!(
                    "Your changes to this note cannot go to iCloud as they are: {}",
                    not_sent.reason
                )
            }));
        drop(statuses);
        self.editor.title.set_editable(reason.is_empty());
        self.editor
            .view
            .set_editable(reason.is_empty() && !self.freshening.get());
        self.editor
            .conflict_copy
            .set_visible(b.note_flags(&file).contains(&"conflict-copy"));
        drop(b);
        if let Some(ui) = self.me.upgrade() {
            let resolving = ui.show_conflicts();
            self.editor.scroller.set_visible(!resolving);
            if self.conflicts.unreadable.is_visible() {
                self.editor.view.set_editable(false);
            }
        }
        self.show_attachments();
    }

    /// Loads the open note into the editor.
    pub fn load_editor(&self) {
        let body = syncmodel::editor_form(self.backend.borrow().note_body());
        self.editor.load(&body);
        self.unsaved.set_visible(false);
    }

    /// The status line's message, which follows the language.
    pub fn set_status(&self, text: impl Fn() -> String + 'static) {
        self.status_busy.set(false);
        self.status_text.replace(Rc::new(text));
        self.show_status();
    }

    /// The status line's message about a run under way.
    pub fn set_busy_status(&self, text: impl Fn() -> String + 'static) {
        self.set_status(text);
        self.status_busy.set(true);
    }

    /// The status line tells of a run under way.
    pub fn status_busy(&self) -> bool {
        self.status_busy.get()
    }

    fn show_status(&self) {
        let text = (self.status_text.borrow())();
        self.status.set_label(&text);
    }

    /// The window's own message beside it, which follows the language.
    pub fn set_notice(&self, text: impl Fn() -> String + 'static) {
        self.notice_text.replace(Rc::new(text));
        self.show_notice();
    }

    /// No message beside the status line.
    pub fn clear_notice(&self) {
        self.set_notice(String::new);
    }

    fn show_notice(&self) {
        let text = (self.notice_text.borrow())();
        self.notice.set_label(&text);
        self.notice
            .set_tooltip_text(Some(text.as_str()).filter(|t| !t.is_empty()));
        self.notice.set_visible(!text.is_empty());
    }

    /// Everything the window wrote in a language, written again in the one
    /// switched to. Fixed labels follow by themselves (`bind_label`); this
    /// is what is built from the vault and the runs.
    fn relabel(self: &Rc<Self>) {
        self.show_status();
        self.show_notice();
        self.sync_sidebar_button();
        self.editor.relabel();
        self.show_banners();
        self.show_vault();
    }

    /// The search boxes' query: the lists show what it finds.
    fn search(&self, query: &str) {
        if *self.query.borrow() == query {
            return;
        }
        self.query.replace(query.to_string());
        self.refresh_search();
        self.show_lists();
    }

    /// Ctrl+F: the sidebar shown, and its search box focused.
    pub fn focus_search(&self) {
        if !self.sidebar_shown() {
            self.toggle_sidebar();
        }
        let entry = &self.search_boxes[usize::from(self.narrow.get())];
        entry.grab_focus();
    }

    /// What the window keeps for its next start.
    fn settings(&self) -> Settings {
        let (width, height) = self.window.default_size();
        let mut widths = self.sidebar_widths.get();
        if self.laid_out.get() {
            widths[usize::from(self.narrow.get())] = self.split.sidebar_width();
        }
        let folder_pane = self.folder_pane.width_request();
        Settings {
            width,
            height,
            folder_pane,
            note_pane: widths[0] - folder_pane,
            tree_pane: widths[1],
            zoom: self.zoom.get(),
            expanded: self.expanded.borrow().clone(),
        }
    }

    /// The window, for a handler that must not keep it alive.
    pub fn weak(&self) -> Weak<Ui> {
        self.me.clone()
    }

    // ---- choosing ------------------------------------------------------------------

    /// A row chosen, by a click or by the arrows passing it.
    fn choose(self: &Rc<Self>, item: &Item) {
        match item {
            Item::Folder(folder) => self.open_folder(folder),
            Item::Note { folder, file } => {
                self.open_note(folder, file);
            }
        }
    }

    /// A row activated: Enter or a double click in the two lists, a click or
    /// Enter in the tree. A folder of the list goes on to its notes; one of
    /// the tree opens and unfolds, or folds when it was open and selected
    /// already. A note opens and goes on to the editor (in the tree, a click
    /// on a note that is not open yet only opens it). The note the tree's
    /// arrows have just reached counts as open, though it opens only when the
    /// window is next idle: Enter goes on to the editor however soon after
    /// the arrows it comes.
    fn activate(self: &Rc<Self>, item: &Item) {
        match item {
            Item::Folder(folder) if self.narrow.get() => {
                let was = self.backend.borrow().current_folder() == folder.as_str();
                let expanded = self.expanded.borrow().iter().any(|f| f == folder);
                self.open_folder(folder);
                if self.backend.borrow().current_folder() == folder.as_str() && self.hits.borrow().is_none() {
                    self.set_expanded(folder, !(was && expanded));
                }
            }
            Item::Folder(_) => focus_list(&self.lists.notes),
            Item::Note { folder, file } => {
                let path = icloud_notes_path(folder, file);
                let open = self.backend.borrow().current_path() == path;
                let reached = self.reached.take().flatten().as_ref() == Some(item);
                if !open && !self.open_note(folder, file) {
                    return;
                }
                if open || reached || !self.narrow.get() {
                    self.to_editor();
                }
            }
        }
    }

    /// The keyboard to the editor; one pane at a time, the editor shown.
    fn to_editor(&self) {
        if self.split.is_collapsed() {
            self.split.set_show_content(true);
        }
        self.editor.view.grab_focus();
    }

    /// The arrows across the panes: Right goes deeper (folders, notes,
    /// editor), Left and Escape back out; in the tree Right unfolds a folder
    /// and then steps into it, Left folds it or steps out to its parent.
    fn pane_keys(self: &Rc<Self>) {
        let on = |list: &gtk::ListBox, f: fn(&Rc<Ui>, &gtk::ListBox, gtk::gdk::Key) -> bool| {
            let keys = gtk::EventControllerKey::new();
            let weak = self.weak();
            let target = list.clone();
            keys.connect_key_pressed(move |_, key, _, modifiers| match weak.upgrade() {
                Some(ui) if modifiers.is_empty() && f(&ui, &target, key) => glib::Propagation::Stop,
                _ => glib::Propagation::Proceed,
            });
            list.add_controller(keys);
        };
        on(&self.lists.folders, |ui, list, key| {
            key == gtk::gdk::Key::Right && {
                if let Some(item) = list
                    .focus_child()
                    .and_downcast::<gtk::ListBoxRow>()
                    .as_ref()
                    .and_then(lists::item_of)
                {
                    ui.activate(&item);
                }
                true
            }
        });
        on(&self.lists.notes, |ui, list, key| match key {
            gtk::gdk::Key::Left | gtk::gdk::Key::Escape => {
                focus_list(&ui.lists.folders);
                true
            }
            gtk::gdk::Key::Right => {
                if let Some(item) = list
                    .focus_child()
                    .and_downcast::<gtk::ListBoxRow>()
                    .as_ref()
                    .and_then(lists::item_of)
                {
                    ui.activate(&item);
                }
                true
            }
            _ => false,
        });
        on(&self.lists.tree, |ui, list, key| {
            use gtk::gdk::Key;
            if matches!(
                key,
                Key::Up | Key::Down | Key::Home | Key::End | Key::Page_Up | Key::Page_Down
            ) {
                // The list moves the keyboard, then the note it lands on opens.
                ui.reached.replace(Some(None));
                let weak = ui.weak();
                let list = list.clone();
                glib::idle_add_local_once(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.reached.take();
                        ui.open_focused_note(&list);
                    }
                });
                return false;
            }
            let Some(row) = list.focus_child().and_downcast::<gtk::ListBoxRow>() else {
                return false;
            };
            let Some(item) = lists::item_of(&row) else { return false };
            let expanded = |folder: &str| ui.expanded.borrow().iter().any(|f| f == folder);
            match (key, &item) {
                (gtk::gdk::Key::Right, Item::Folder(folder)) => {
                    if !expanded(folder) && ui.hits.borrow().is_none() {
                        ui.toggle_folder(folder);
                        focus_row(list, row.index());
                    } else {
                        focus_row(list, row.index() + 1);
                        ui.open_focused_note(list);
                    }
                    true
                }
                (gtk::gdk::Key::Right, Item::Note { .. }) => {
                    ui.activate(&item);
                    ui.to_editor();
                    true
                }
                (gtk::gdk::Key::Left, Item::Folder(folder)) if expanded(folder) && ui.hits.borrow().is_none() => {
                    ui.toggle_folder(folder);
                    focus_row(list, row.index());
                    true
                }
                (gtk::gdk::Key::Left, _) => {
                    let depth = |row: &gtk::ListBoxRow| row.child().map_or(0, |c| c.margin_start());
                    let mine = depth(&row);
                    let parent = (0..row.index())
                        .rev()
                        .find(|&i| list.row_at_index(i).is_some_and(|r| depth(&r) < mine));
                    if let Some(parent) = parent {
                        focus_row(list, parent);
                    }
                    true
                }
                _ => false,
            }
        });
        // Which note the arrows reached is known once the list has moved the
        // keyboard: Enter that comes before the window is idle goes by it.
        let weak = self.weak();
        self.lists.tree.connect_local("move-cursor", true, move |values| {
            let ui = weak.upgrade()?;
            let row = values.first()?.get::<gtk::ListBox>().ok()?.focus_child();
            let item = row.and_downcast::<gtk::ListBoxRow>().as_ref().and_then(lists::item_of);
            if let Some(reached) = ui.reached.borrow_mut().as_mut() {
                *reached = item.filter(|item| matches!(item, Item::Note { .. }));
            }
            None
        });
        // Escape in the editor walks back out to the list (one pane at a
        // time, the split itself goes back to the sidebar).
        let keys = gtk::EventControllerKey::new();
        let weak = self.weak();
        keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
            Some(ui) if key == gtk::gdk::Key::Escape && !ui.split.is_collapsed() => {
                focus_list(if ui.narrow.get() {
                    &ui.lists.tree
                } else {
                    &ui.lists.notes
                });
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        self.editor.view.add_controller(keys);
    }

    /// The note the tree's keyboard is on opens, as the two lists open the
    /// row the arrows reach (a folder only opens on Enter or a click).
    fn open_focused_note(self: &Rc<Self>, tree: &gtk::ListBox) {
        let row = tree.focus_child().and_downcast::<gtk::ListBoxRow>();
        if let Some(Item::Note { folder, file }) = row.as_ref().and_then(lists::item_of)
            && self.backend.borrow().current_path() != icloud_notes_path(&folder, &file)
        {
            self.open_note(&folder, &file);
        }
    }

    fn toggle_folder(&self, folder: &str) {
        let open = self.expanded.borrow().iter().any(|f| f == folder);
        self.set_expanded(folder, !open);
    }

    /// A folder of the tree shown open, or folded.
    fn set_expanded(&self, folder: &str, open: bool) {
        {
            let mut expanded = self.expanded.borrow_mut();
            let at = expanded.iter().position(|f| f == folder);
            match (at, open) {
                (Some(at), false) => {
                    expanded.remove(at);
                }
                (None, true) => expanded.push(folder.to_string()),
                _ => return,
            }
        }
        self.show_lists();
    }

    pub fn open_folder(&self, folder: &str) {
        if folder == self.backend.borrow().current_folder() || !self.flush_edits() {
            return;
        }
        self.backend.borrow_mut().set_current_folder(folder);
        if let Some(ui) = self.me.upgrade() {
            ui.commit_soon();
        }
        if self.narrow.get() {
            self.reveal_current();
        }
        self.show_vault();
    }

    /// Makes `file` of `folder` the open note, to edit it. False when edits
    /// that cannot be saved yet keep the open one.
    pub fn open_note(self: &Rc<Self>, folder: &str, file: &str) -> bool {
        let opened = self.select_note(folder, file);
        if opened {
            self.pull_if_stale();
        }
        opened
    }

    /// Opens the note whose id is `path`, its path in the vault
    /// (`Groceries.md`, `Trips/Kyoto.md`, as `icloud notes list` gives it): what
    /// `icloud notes open ID` asks for. The vault is read again first, for a
    /// note written since. False when there is no such note, or edits that
    /// cannot be saved yet keep the open one.
    pub fn show_note(self: &Rc<Self>, path: &str) -> bool {
        let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
        if !self.backend.borrow().vault().path().join(path).is_file() || !self.flush_edits() {
            return false;
        }
        self.backend.borrow_mut().refresh();
        self.open_note(folder, file) && self.backend.borrow().current_path() == path
    }

    /// Makes it the open note, for acting on it (its menu, a drag) rather
    /// than editing it. False when edits that cannot be saved yet keep the
    /// open one.
    pub fn select_note(&self, folder: &str, file: &str) -> bool {
        if !self.flush_edits() {
            return false;
        }
        self.clear_notice();
        let before = self.backend.borrow().current_path();
        {
            let mut b = self.backend.borrow_mut();
            b.set_current_folder(folder);
            b.open_note(file);
        }
        if self.backend.borrow().current_path() != before {
            self.conflicts.as_text.set(false);
            if let Some(ui) = self.me.upgrade() {
                ui.commit_soon();
            }
        }
        if self.narrow.get() {
            self.reveal_current();
        }
        self.load_editor();
        self.show_vault();
        true
    }

    // ---- saving --------------------------------------------------------------------

    fn text_changed(&self) {
        self.unsaved.set_visible(self.editor.dirty());
        if let Some(source) = self.autosave.take() {
            source.remove();
        }
        let weak = self.weak();
        let source = glib::timeout_add_local_once(AUTOSAVE, move || {
            if let Some(ui) = weak.upgrade() {
                ui.autosave.take();
                ui.autosave();
            }
        });
        self.autosave.replace(Some(source));
    }

    /// Writes what typing left once it paused. Edits a guardrail holds back
    /// stay in the editor, flagged unsaved.
    fn autosave(&self) {
        if self.backend.borrow().current_note().is_empty() {
            return;
        }
        if !self.editor.dirty() {
            self.backend.borrow_mut().drop_queued_save();
        } else if self.backend.borrow().save_warning(&self.editor.text()).is_empty() {
            self.save();
        }
    }

    /// Saves the editor's text; false when it could not be written: the
    /// edits stay in the editor.
    pub fn save(&self) -> bool {
        let text = self.editor.text();
        let saved = self.backend.borrow_mut().save_note(&text, Some(&self.editor.saved()));
        if saved {
            self.editor.set_saved(&text);
            self.clear_notice();
        } else if self.editor.dirty() {
            if self.backend.borrow().sync_running() {
                self.set_notice(|| tr("Saving once the sync is done. Your edits are still in the editor."));
            } else {
                self.set_notice(|| tr("Could not save the note. Your edits are still in the editor."));
            }
        }
        self.unsaved.set_visible(self.editor.dirty());
        self.handle_events();
        saved
    }

    /// Closing saves what autosave has not written yet; a save that waits
    /// for the window's own sync is written once that sync is stopped. Edits
    /// a guardrail holds back, or that wait behind another program's sync,
    /// stop the close and ask first, so they are never dropped unseen.
    fn may_close(&self) -> bool {
        if !self.editor.dirty() || self.close_discards.get() {
            return true;
        }
        let held = !self.backend.borrow().save_warning(&self.editor.text()).is_empty();
        if !held && (self.save() || !self.editor.dirty()) {
            return true;
        }
        if !held && self.backend.borrow().close_writes_queued_save() {
            if let Some(stopper) = self.run_stopper.take() {
                stopper.stop();
            }
            self.backend.borrow_mut().write_queued_save_on_close();
            return true;
        }
        self.ask_to_discard(!held && self.backend.borrow().sync_running());
        false
    }

    /// The question a close asks when the edits cannot be saved. Only its
    /// Discard button loses them: Escape, Enter and closing the question all
    /// keep the window open and the edits in the editor. A second close
    /// while it is on screen (the compositor's, which no dialog holds back)
    /// leaves the one question there.
    fn ask_to_discard(&self, behind_a_sync: bool) {
        if self.close_asked.replace(true) {
            return;
        }
        let dialog = omui::Dialog::new(Some(""), Some(""));
        dialog.set_heading_translated("Discard your unsaved edits?");
        // In the language of the moment, as long as it is open.
        dialog.bind(move |dialog| {
            dialog.set_body(&if behind_a_sync {
                tr(
                    "Another sync has the notes, so your edits are not saved yet. Keep editing to wait for it, or \
                    discard them and close.",
                )
            } else {
                tr(
                    "Your edits to this note could not be saved (Ctrl+S shows why). Keep editing to fix that, or \
                    discard them and close.",
                )
            })
        });
        dialog.add_response("keep", "");
        dialog.set_response_translated("keep", "_Keep Editing");
        dialog.add_response("discard", "");
        dialog.set_response_translated("discard", "_Discard and Close");
        dialog.set_response_appearance("discard", omui::Appearance::Destructive);
        dialog.set_default_response("keep");
        dialog.set_close_response("keep");
        let weak = self.weak();
        dialog.connect_response(move |_, response| {
            let Some(ui) = weak.upgrade() else { return };
            ui.close_asked.set(false);
            if response == "discard" {
                ui.close_discards.set(true);
                ui.window.close();
            }
        });
        dialog.present(&self.window);
    }

    /// Saves before leaving the open note. Edits that fail the guardrails are
    /// never discarded: they stay in the editor, and this is false.
    pub fn flush_edits(&self) -> bool {
        if !self.editor.dirty() {
            return true;
        }
        if !self.backend.borrow().save_warning(&self.editor.text()).is_empty() {
            self.set_notice(|| tr("Kept your edits in the editor. Resolve the warning (Ctrl+S) before moving on."));
            return false;
        }
        self.save()
    }

    /// What the backend says happened: a change worth a sync soon, the open
    /// note changed on disk under a save (its edits are merged once no sync
    /// runs), edits kept as a new note, a save that waited for the sync
    /// written.
    pub fn handle_events(&self) {
        let Some(ui) = self.me.upgrade() else { return };
        let events = self.backend.borrow_mut().take_events();
        for event in events {
            match event {
                Event::VaultChanged => {
                    self.invalidate_search_index();
                    if self.query.borrow().trim().chars().count() >= 2 {
                        self.refresh_search();
                    }
                    self.show_lists();
                    ui.sync_soon();
                }
                Event::NoteChangedOnDisk => {
                    if !self.backend.borrow().sync_running() {
                        let base = self.editor.saved();
                        self.backend.borrow_mut().refresh();
                        ui.merge_edits(&base);
                        self.show_vault();
                    }
                }
                Event::EditsKeptAsNote(message) => self.set_notice(as_is(message)),
                Event::QueuedSaveWritten(body) => {
                    if self.editor.text() == body {
                        self.load_editor();
                        self.clear_notice();
                    } else {
                        // Typing went on: the edits now start from what was
                        // queued, merged with what the sync changed.
                        ui.merge_edits(&body);
                        if self.editor.dirty() {
                            self.editor.set_saved(&body);
                        }
                    }
                }
            }
        }
    }

    /// Watches the vault, its folders and the open note for changes made by
    /// other programs (a pull in a terminal, a file manager): the lists are
    /// read again, and the open note's unsaved edits kept apart from the change.
    fn watch_vault(&self) {
        let (root, folders, note) = {
            let b = self.backend.borrow();
            let note =
                (!b.current_note().is_empty()).then(|| b.vault().folder(b.current_folder()).join(b.current_note()));
            (b.vault().absolute(), b.folders().to_vec(), note)
        };
        let key = format!("{folders:?}{note:?}");
        if self.watching.borrow().0 == key {
            return;
        }
        let mut monitors = Vec::new();
        let paths = folders.iter().map(|folder| root.join(folder)).chain(note.clone());
        for path in paths {
            let file = gio::File::for_path(&path);
            let monitor = if Some(&path) == note.as_ref() {
                file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            } else {
                file.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            };
            let Ok(monitor) = monitor else { continue };
            let weak = self.weak();
            monitor.connect_changed(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.vault_changed();
                }
            });
            monitors.push(monitor);
        }
        self.watching.replace((key, monitors));
    }

    /// Something changed in the vault: read again once it settles. A sync
    /// reads the vault itself once it is done.
    fn vault_changed(self: &Rc<Self>) {
        if self.reread.borrow().is_some() {
            return;
        }
        let weak = self.weak();
        let source = glib::timeout_add_local_once(Duration::from_millis(300), move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.reread.take();
            if ui.backend.borrow().sync_running() {
                return;
            }
            let before = ui.backend.borrow().note_content().to_string();
            ui.backend.borrow_mut().refresh();
            let changed = ui.backend.borrow().note_content() != before;
            ui.after_reload();
            if changed || !ui.editor.dirty() {
                ui.sync_soon();
            }
        });
        self.reread.replace(Some(source));
    }
}

/// The keyboard to a list: its selected (or current) row, else its first.
fn focus_list(list: &gtk::ListBox) {
    let mut current = list.selected_row();
    let mut i = 0;
    while current.is_none()
        && let Some(row) = list.row_at_index(i)
    {
        if row.has_css_class("current") {
            current = Some(row);
        }
        i += 1;
    }
    if let Some(row) = current.or_else(|| list.row_at_index(0)) {
        row.grab_focus();
    }
}

/// The keyboard to row `index` of a list that was just refilled.
fn focus_row(list: &gtk::ListBox, index: i32) {
    if let Some(row) = list.row_at_index(index) {
        row.grab_focus();
    }
}

/// The line under a search box: what it found, each part a phrase of its own.
fn summary(hits: &[lists::Hit], truncated: bool) -> String {
    let related = hits.iter().filter(|hit| hit.related).count();
    let matches = hits.len() - related;
    let mut parts = vec![trn!("{n} results", matches)];
    if related > 0 {
        parts.push(trn!("{n} related", related));
    }
    if truncated {
        parts.push(trn!(
            "searched the first {n} notes",
            icloud_notes::backend::WINDOW_SEARCH_NOTES
        ));
    }
    parts.join(" · ")
}

fn icloud_notes_path(folder: &str, file: &str) -> String {
    icloud_notes::join_path(folder, file)
}

/// When a note was last changed, as its editor's header says it.
pub(crate) fn long_date(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    glib::DateTime::from_unix_local(ms / 1000)
        .map(|when| long_when(&when))
        .unwrap_or_default()
}

/// A moment spelled out in the language: its day and date in the order the
/// language writes them (the format is the translation's to change), and
/// the time as the language's clock tells it.
pub fn long_when(when: &glib::DateTime) -> String {
    let date = omui::i18n::format_datetime(when, &tr("%A, %-d %B %Y"));
    tr!("{} at {}", date, omui::i18n::format_time_short(when))
}
