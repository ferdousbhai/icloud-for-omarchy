//! The Mail window: the mailboxes in a sidebar (Inbox, Archive, Sent, All Mail, Drafts), the chosen one's
//! conversations, and the conversation open beside them, drawn by WebKitGTK from [`crate::page`]. Its keys, look and
//! ways are Cloudmail 0.9.0's window (`crates/cloudmail-gtk/src/ui/mod.rs`) on the iCloud Mail of `icloud_mail`,
//! called in this process: j and k move, e archives, # deletes (asking first), u marks unread, r and a reply, f
//! forwards, c writes, / searches, L loads a conversation's remote pictures.
//!
//! Every call to iCloud runs on a worker thread ([`omui::background`]); the window holds nothing of the mail on
//! disk. The list is asked for again on opening, every [`POLL_SECS`] while the window is the active one, and on
//! Ctrl+R. A move or a delete takes the conversation out of the list at once; a delete is only sent once its toast,
//! with its Undo, has gone, or the window closes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use icloud_app_ui::{SignInBanner, sign_in_ask};
use icloud_mail::open::Target;
use icloud_mail::search::SearchQuery;
use icloud_mail::service::{Mail, ThreadQuery};
use icloud_mail::text::{bare_email, local_zone, short_time_at};
use icloud_mail::types::{Address, Draft, OutgoingAttachment, ThreadDetail, ThreadSummary};
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use omui::{background, i18n, icons, tr};
use webkit6::prelude::*;

use crate::compose::{self, Kind, Seed};
use crate::page;

/// How many conversations a page of the list asks for; more come as it is scrolled to its end.
const PAGE: u32 = 50;
/// How often the list is asked for again while the window is the active one.
const POLL_SECS: u32 = 60;
/// How long the Undo of a move or a delete stays.
const UNDO_SECONDS: u32 = 6;
/// The most unread conversations the Inbox's count is read from.
const COUNT_LIMIT: u32 = 200;

/// A mailbox in the sidebar, by its place there (and its key, 1 to 5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Inbox,
    Archive,
    Sent,
    All,
    Drafts,
}

impl View {
    const ALL: [View; 5] = [View::Inbox, View::Archive, View::Sent, View::All, View::Drafts];

    /// The folder `icloud_mail` lists it by.
    fn folder(self) -> &'static str {
        match self {
            View::Inbox => "inbox",
            View::Archive => "archive",
            View::Sent => "sent",
            View::All => "all",
            View::Drafts => "drafts",
        }
    }

    fn of_folder(folder: &str) -> View {
        match folder {
            "archive" => View::Archive,
            "sent" => View::Sent,
            "drafts" => View::Drafts,
            _ => View::Inbox,
        }
    }

    fn title(self) -> String {
        match self {
            View::Inbox => tr("Inbox"),
            View::Archive => tr("Archive"),
            View::Sent => tr("Sent"),
            View::All => tr("All Mail"),
            View::Drafts => tr("Drafts"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            View::Inbox => icons::name::INBOX,
            View::Archive => icons::name::ARCHIVE,
            View::Sent => icons::name::SEND,
            View::All => icons::name::MAIL,
            View::Drafts => icons::name::EDIT,
        }
    }
}

/// What a call to iCloud failed with, as the window says it.
pub struct Failure {
    pub message: String,
    /// Nobody is signed in: the banner offers Sign In.
    pub sign_in: bool,
}

pub fn failure(e: icloud_mail::error::Error) -> Failure {
    let sign_in = matches!(
        e,
        icloud_mail::error::Error::Session(
            icloud_session::Error::SignInRequired | icloud_session::Error::Http { status: 401 | 421, .. }
        ) | icloud_mail::error::Error::Refused { status: 401 | 421, .. }
    );
    // What iCloud no longer has is said in the window's words; the library's names the ID, for a terminal.
    let message = if e.is_not_found() {
        tr("That is no longer there: it was moved or deleted, here or on another device.")
    } else {
        e.to_string()
    };
    Failure { message, sign_in }
}

/// A worker that panicked.
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure {
            message,
            sign_in: false,
        }
    }
}

/// What a composer did, for the main window to say and show.
pub enum Done {
    /// The thread a reply went into, when iCloud names one.
    Sent(Option<String>),
    DraftSaved,
    DraftDeleted,
}

/// A delete waiting for its toast to go.
struct Deleting {
    id: String,
    /// Undone, or sent already: nothing more to do.
    settled: Cell<bool>,
}

/// The buttons over the reading pane.
struct Actions {
    reply: gtk::Button,
    reply_all: gtk::Button,
    forward: gtk::Button,
    archive: gtk::Button,
    inbox: gtk::Button,
    delete: gtk::Button,
    unread: gtk::Button,
    images: gtk::Button,
}

pub struct Window {
    pub window: gtk::ApplicationWindow,
    pub mail: Arc<Mail>,
    /// The account's addresses, the usual one first, once read.
    pub identities: RefCell<Option<Vec<Address>>>,
    /// The desktop's file chooser (a QA script answers it with omui's `picker`).
    pub picker: Rc<omui::PortalFilePicker>,
    shell: Rc<omui::Shell>,
    banner: SignInBanner,
    boxes: gtk::ListBox,
    /// The Inbox row's count of unread conversations.
    inbox_count: gtk::Label,
    sidebar_title: omui::Title,
    outer: omui::Split,
    inner: omui::Split,
    list_title: omui::Title,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    list_stack: gtk::Stack,
    empty: omui::EmptyState,
    reader_stack: gtk::Stack,
    placeholder: omui::EmptyState,
    webview: webkit6::WebView,
    actions: Actions,
    view: Cell<View>,
    /// The words searched for; empty when the list is a mailbox.
    query: RefCell<String>,
    threads: RefCell<Vec<ThreadSummary>>,
    drafts: RefCell<Vec<Draft>>,
    /// The conversation open in the reading pane, once read.
    current: RefCell<Option<ThreadDetail>>,
    /// The conversation being read, or open: what the reading pane is for.
    opening: RefCell<Option<String>>,
    /// The conversation whose remote pictures were asked for (L).
    images_for: RefCell<Option<String>>,
    list_gen: Cell<u64>,
    open_gen: Cell<u64>,
    loading: Cell<bool>,
    loading_more: Cell<bool>,
    /// The mailbox has no more conversations than the list holds.
    exhausted: Cell<bool>,
    /// The list's or the sidebar's selection is being set by the window, not chosen.
    suppress: Cell<bool>,
    /// The conversation `open ID` asked for: chosen in the list once the list holds it.
    wanted: RefCell<Option<String>>,
    deleting: RefCell<Vec<Rc<Deleting>>>,
    last_error: RefCell<Option<String>>,
    /// The local date when rows were last rebuilt, so silent polls skip full widget teardown when unchanged.
    rendered_date: Cell<Option<jiff::civil::Date>>,
    keys: omui::Keys,
}

impl Window {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let this = Rc::new_cyclic(|weak: &Weak<Window>| {
            let (w1, w2) = (weak.clone(), weak.clone());
            let banner = SignInBanner::new(
                sign_in_ask("Sign in to iCloud to see your mail"),
                move || {
                    if let Some(this) = w1.upgrade() {
                        this.mail.reset();
                        *this.identities.borrow_mut() = None;
                        *this.current.borrow_mut() = None;
                        this.refresh();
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
        // A window that is closing takes its toasts with it: the deletes still waiting on one are sent now, while the
        // application is there to be held until they are done.
        let weak = Rc::downgrade(&this);
        this.window.connect_close_request(move |_| {
            if let Some(this) = weak.upgrade() {
                let waiting: Vec<Rc<Deleting>> = this.deleting.borrow().clone();
                for delete in &waiting {
                    this.send_delete(delete);
                }
            }
            glib::Propagation::Proceed
        });
        // The window's state lives as long as the window: the application holds the window, and the window this.
        let keep_alive = RefCell::new(Some(this.clone()));
        this.window
            .connect_destroy(move |_| drop(keep_alive.borrow_mut().take()));
        this.connect();
        this.add_keys();
        shortcuts(&this.window, false);
        omui::quit_keys(&this.window);
        let weak = Rc::downgrade(&this);
        i18n::on_change(&this.window, move || {
            if let Some(this) = weak.upgrade() {
                this.relabel();
            }
        });
        // The page in the web view is drawn from the theme's colours, which CSS does not reach.
        if let Some(theme) = omui::Theme::get() {
            let weak = Rc::downgrade(&this);
            theme.on_change(&this.window, move |_| {
                if let Some(this) = weak.upgrade() {
                    this.apply_webview_background();
                    this.render_current();
                }
            });
        }
        this.apply_webview_background();
        this.set_actions(None);
        this.select_box(View::Inbox);
        this.relabel();
        this.refresh();
        let weak = Rc::downgrade(&this);
        glib::timeout_add_seconds_local(POLL_SECS, move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.window.is_active() && !this.window.is_suspended() && !this.loading.get() {
                this.load_list(true);
                this.count_unread();
            }
            glib::ControlFlow::Continue
        });
        this
    }

    pub fn present(&self) {
        self.window.present();
    }

    /// `open ID`: a conversation in the reading pane, in its mailbox, or a draft in a composer.
    pub fn show(self: &Rc<Self>, id: &str) {
        match Target::parse(id) {
            Some(Target::Thread(id)) => {
                *self.wanted.borrow_mut() = Some(id.clone());
                self.outer.set_show_content(true);
                self.inner.set_show_content(true);
                self.open_thread(&id);
            }
            Some(Target::Draft(id)) => self.open_draft(&id),
            None => {}
        }
    }

    // ---- what the window says ----

    fn toast(&self, msg: &str) {
        self.shell.toast(msg);
    }

    /// Says a failure, once while it lasts; a sign-in that is needed shows the banner instead.
    pub fn failed(&self, e: &Failure) {
        if e.sign_in {
            self.banner.show();
            return;
        }
        if self.last_error.borrow().as_deref() != Some(e.message.as_str()) {
            self.toast(&e.message);
            *self.last_error.borrow_mut() = Some(e.message.clone());
        }
    }

    /// What a composer did.
    pub fn composed(self: &Rc<Self>, done: Done) {
        match done {
            Done::Sent(thread) => {
                self.toast(&tr("Sent"));
                // A reply joins the conversation on screen: read again, it shows the reply.
                let open = self.opening.borrow().clone();
                if let (Some(_), Some(id)) = (thread, open) {
                    self.current.borrow_mut().take();
                    self.open_thread(&id);
                }
            }
            Done::DraftSaved => self.toast(&tr("Draft saved")),
            Done::DraftDeleted => self.toast(&tr("Draft deleted")),
        }
        if matches!(self.view.get(), View::Sent | View::All | View::Drafts) || !self.query.borrow().is_empty() {
            self.load_list(true);
        }
    }

    /// Writes again, in the language now in use, whatever was built from translated text.
    fn relabel(self: &Rc<Self>) {
        self.sidebar_title.set_title(&tr("Mail"));
        self.placeholder.set_title(&tr("No Conversation Selected"));
        self.placeholder.set_description(&tr(
            "j and k move through the list, 1 to 5 open a mailbox, and ? shows every key.",
        ));
        if !self.loading.get() {
            self.rebuild_rows();
        }
        self.update_titles();
        self.render_current();
    }

    fn apply_webview_background(&self) {
        if let Ok(rgba) = gdk::RGBA::parse(tokens().background) {
            self.webview.set_background_color(&rgba);
        }
    }

    fn update_titles(&self) {
        let searching = !self.query.borrow().is_empty();
        let view = self.view.get();
        self.list_title
            .set_title(&if searching { tr("Search") } else { view.title() });
        let count = if view == View::Drafts && !searching {
            self.drafts.borrow().len()
        } else {
            self.threads.borrow().len()
        };
        let unread = self.threads.borrow().iter().filter(|t| t.unread).count();
        let more = !self.exhausted.get() && !searching && view != View::Drafts;
        let subtitle = match (count, unread) {
            (0, _) => String::new(),
            (n, 0) if view == View::Drafts && !searching => omui::trn!("{n} drafts", n as i64),
            (n, 0) => {
                let shown = omui::trn!("{n} conversations", n as i64);
                if more { omui::tr!("{} and more", shown) } else { shown }
            }
            (n, u) => omui::tr!(
                "{} · {}",
                omui::trn!("{n} conversations", n as i64),
                omui::trn!("{n} unread", u as i64)
            ),
        };
        self.list_title.set_subtitle(&subtitle);
        let (title, description) = if searching {
            (
                tr("No Results"),
                tr("Nothing in Inbox, Archive or Sent has those words."),
            )
        } else if view == View::Drafts {
            (
                tr("No Drafts"),
                tr("Drafts you save here or on your other devices are listed here."),
            )
        } else {
            (tr("No Mail"), String::new())
        };
        self.empty.set_title(&title);
        self.empty.set_description(&description);
    }

    // ---- wiring ----

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.boxes.connect_row_selected(move |_, row| {
            let (Some(this), Some(row)) = (weak.upgrade(), row) else {
                return;
            };
            if this.suppress.get() {
                return;
            }
            if let Some(view) = View::ALL.get(row.index() as usize) {
                this.set_view(*view);
            }
        });
        // Only a click (or Enter) opens the list in a narrow window: a mailbox chosen by its key does not.
        let weak = Rc::downgrade(self);
        self.boxes.connect_row_activated(move |_, row| {
            let Some(this) = weak.upgrade() else { return };
            if let Some(view) = View::ALL.get(row.index() as usize) {
                if *view != this.view.get() || !this.query.borrow().is_empty() {
                    this.set_view(*view);
                }
                this.outer.set_show_content(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_row_selected(move |_, row| {
            let (Some(this), Some(row)) = (weak.upgrade(), row) else {
                return;
            };
            if this.suppress.get() {
                return;
            }
            let id = row.widget_name().to_string();
            if this.in_drafts() {
                this.show_draft_hint();
            } else {
                this.open_thread(&id);
            }
        });
        // A click or Enter on a conversation shows it in a narrow window; on a draft, opens it to write.
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            let Some(this) = weak.upgrade() else { return };
            let id = row.widget_name().to_string();
            if this.in_drafts() {
                this.open_draft(&id);
            } else {
                if this.opening.borrow().as_deref() != Some(id.as_str()) {
                    this.open_thread(&id);
                }
                this.inner.set_show_content(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.scroller.connect_edge_reached(move |_, pos| {
            if let Some(this) = weak.upgrade()
                && pos == gtk::PositionType::Bottom
            {
                this.load_more();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_activate(move |entry| {
            let Some(this) = weak.upgrade() else { return };
            let q = entry.text().trim().to_string();
            if q.is_empty() {
                this.exit_search();
            } else {
                *this.query.borrow_mut() = q;
                this.outer.set_show_content(true);
                this.load_list(false);
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_stop_search(move |entry| {
            let Some(this) = weak.upgrade() else { return };
            entry.set_text("");
            this.exit_search();
            this.list_focus();
        });
        let weak = Rc::downgrade(self);
        self.webview.connect_load_changed(move |_, event| {
            if let Some(this) = weak.upgrade()
                && event == webkit6::LoadEvent::Finished
                && this.current.borrow().is_some()
                && this.reader_stack.visible_child_name().as_deref() == Some("loading")
            {
                this.reader_stack.set_visible_child_name("thread");
            }
        });
        let weak = Rc::downgrade(self);
        self.webview
            .connect_decide_policy(move |_, decision, kind| match weak.upgrade() {
                Some(this) => this.decide_policy(decision, kind),
                None => false,
            });
        let a = &self.actions;
        for (button, f) in [
            (&a.reply, (|this: &Rc<Window>| this.reply(false)) as fn(&Rc<Window>)),
            (&a.reply_all, |this| this.reply(true)),
            (&a.forward, |this| this.forward()),
            (&a.archive, |this| this.move_current("archive")),
            (&a.inbox, |this| this.move_current("inbox")),
            (&a.delete, |this| this.delete_current()),
            (&a.unread, |this| this.toggle_unread()),
            (&a.images, |this| this.load_images()),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            });
        }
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
            this.refresh();
            this.toast(&tr("Refreshed"));
        });
        action("compose", |this| compose::open(this, Seed::default()));
        // A file of the conversation on screen, by its ID: what a click on it in the page does (`decide_policy`).
        let save = gio::SimpleAction::new("save-attachment", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        save.connect_activate(move |_, id| {
            if let (Some(this), Some(id)) = (weak.upgrade(), id.and_then(|id| id.str())) {
                this.save_attachment(id);
            }
        });
        self.window.add_action(&save);
        action("search", |this| {
            this.outer.set_show_content(true);
            this.search.grab_focus();
        });
    }

    /// The single keys, which act unless a text field has the keyboard (where they are characters) or a dialog is
    /// open.
    fn add_keys(self: &Rc<Self>) {
        let on = |key: &str, action: fn(&Rc<Window>)| {
            let weak = Rc::downgrade(self);
            self.keys.on(key, move || {
                if let Some(this) = weak.upgrade() {
                    action(&this);
                }
            });
        };
        on("j", |this| this.move_selection(1));
        on("k", |this| this.move_selection(-1));
        on("o", |this| this.focus_reader());
        on("Return", |this| {
            if this.in_drafts() {
                if let Some(row) = this.list.selected_row() {
                    this.open_draft(&row.widget_name());
                }
            } else {
                this.focus_reader();
            }
        });
        on("e", |this| this.move_current("archive"));
        on("i", |this| this.move_current("inbox"));
        on("numbersign", |this| this.delete_current());
        on("u", |this| this.toggle_unread());
        on("r", |this| this.reply(false));
        on("a", |this| this.reply(true));
        on("f", |this| this.forward());
        on("c", |this| compose::open(this, Seed::default()));
        on("slash", |this| {
            this.outer.set_show_content(true);
            this.search.grab_focus();
        });
        on("<Shift>l", |this| this.load_images());
        on("<Shift>r", |this| {
            *this.last_error.borrow_mut() = None;
            this.refresh();
            this.toast(&tr("Refreshed"));
        });
        for (i, view) in View::ALL.iter().enumerate() {
            let (weak, view) = (Rc::downgrade(self), *view);
            self.keys.on(&(i + 1).to_string(), move || {
                if let Some(this) = weak.upgrade() {
                    this.set_view(view);
                    this.outer.set_show_content(true);
                }
            });
        }
    }

    // ---- mailboxes and the list ----

    fn in_drafts(&self) -> bool {
        self.view.get() == View::Drafts && self.query.borrow().is_empty()
    }

    fn select_box(&self, view: View) {
        self.suppress.set(true);
        let row = self
            .boxes
            .row_at_index(View::ALL.iter().position(|v| *v == view).unwrap_or(0) as i32);
        self.boxes.select_row(row.as_ref());
        self.suppress.set(false);
    }

    fn set_view(self: &Rc<Self>, view: View) {
        let searching = !self.query.borrow().is_empty();
        if searching {
            self.query.borrow_mut().clear();
            self.search.set_text("");
        }
        self.select_box(view);
        if view == self.view.get() && !searching {
            return;
        }
        self.view.set(view);
        self.threads.borrow_mut().clear();
        self.drafts.borrow_mut().clear();
        self.exhausted.set(false);
        self.rebuild_rows();
        self.update_titles();
        self.load_list(false);
    }

    fn exit_search(self: &Rc<Self>) {
        if self.query.borrow().is_empty() {
            return;
        }
        self.query.borrow_mut().clear();
        self.load_list(false);
    }

    /// Everything asked for again: the list, the Inbox's count, the account's addresses.
    fn refresh(self: &Rc<Self>) {
        self.load_list(true);
        self.count_unread();
        let (mail, weak) = (self.mail.clone(), Rc::downgrade(self));
        background(
            move || mail.identities(),
            move |found| {
                if let (Some(this), Ok(Ok(ids))) = (weak.upgrade(), found) {
                    *this.identities.borrow_mut() = Some(ids);
                }
            },
        );
    }

    /// The list of the mailbox, the search or Drafts, asked for again. `soft` keeps what is on screen until the
    /// answer comes, and the open conversation chosen in it.
    fn load_list(self: &Rc<Self>, soft: bool) {
        let generation = self.list_gen.get() + 1;
        self.list_gen.set(generation);
        self.loading.set(true);
        self.loading_more.set(false);
        if !soft {
            self.list_stack.set_visible_child_name("loading");
        }
        let (mail, weak) = (self.mail.clone(), Rc::downgrade(self));
        let query = self.query.borrow().clone();
        let view = self.view.get();
        enum Listed {
            Threads(Vec<ThreadSummary>),
            Drafts(Vec<Draft>),
        }
        background(
            move || -> icloud_mail::error::Result<Listed> {
                if !query.is_empty() {
                    Ok(Listed::Threads(one_row_each(
                        mail.search(&SearchQuery::words(&query, 100))?.threads,
                    )))
                } else if view == View::Drafts {
                    Ok(Listed::Drafts(mail.drafts()?))
                } else {
                    Ok(Listed::Threads(mail.threads(&ThreadQuery {
                        folder: view.folder().into(),
                        limit: PAGE,
                        ..Default::default()
                    })?))
                }
            },
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                if this.list_gen.get() != generation {
                    return;
                }
                this.loading.set(false);
                match result.map_err(Failure::from).and_then(|r| r.map_err(failure)) {
                    Ok(listed) => {
                        this.banner.hide();
                        *this.last_error.borrow_mut() = None;
                        let today = ZonedDateTime::now().with_time_zone(local_zone()).date();
                        let unchanged = match listed {
                            Listed::Threads(list) => {
                                this.exhausted
                                    .set(list.len() < PAGE as usize || !this.query.borrow().is_empty());
                                let expected_page = if list.is_empty() { "empty" } else { "list" };
                                let same = soft
                                    && !this.in_drafts()
                                    && this.rendered_date.get() == Some(today)
                                    && *this.threads.borrow() == list
                                    && this.list.first_child().is_some() == !list.is_empty()
                                    && this.list_stack.visible_child_name().as_deref() == Some(expected_page);
                                if !same {
                                    *this.threads.borrow_mut() = list;
                                    this.drafts.borrow_mut().clear();
                                }
                                same
                            }
                            Listed::Drafts(list) => {
                                this.exhausted.set(true);
                                let expected_page = if list.is_empty() { "empty" } else { "list" };
                                let same = soft
                                    && this.in_drafts()
                                    && this.rendered_date.get() == Some(today)
                                    && *this.drafts.borrow() == list
                                    && this.list.first_child().is_some() == !list.is_empty()
                                    && this.list_stack.visible_child_name().as_deref() == Some(expected_page);
                                if !same {
                                    *this.drafts.borrow_mut() = list;
                                    this.threads.borrow_mut().clear();
                                }
                                same
                            }
                        };
                        if !unchanged {
                            this.rebuild_rows();
                        }
                        this.update_titles();
                        // What `open ID` asked for, chosen once the list holds it.
                        let wanted = this.wanted.borrow().clone();
                        if let Some(id) = wanted
                            && this.select_id(&id)
                        {
                            this.wanted.borrow_mut().take();
                        }
                    }
                    Err(e) => {
                        this.list_stack
                            .set_visible_child_name(if this.list.row_at_index(0).is_some() {
                                "list"
                            } else {
                                "empty"
                            });
                        this.failed(&e);
                    }
                }
            },
        );
    }

    /// The next page of a mailbox, as its list is scrolled to the end.
    fn load_more(self: &Rc<Self>) {
        if self.loading.get() || self.loading_more.get() || self.exhausted.get() || self.in_drafts() {
            return;
        }
        let Some(before) = self.threads.borrow().last().map(|t| t.last_at) else {
            return;
        };
        self.loading_more.set(true);
        let generation = self.list_gen.get();
        let (mail, weak, folder) = (self.mail.clone(), Rc::downgrade(self), self.view.get().folder());
        background(
            move || {
                mail.threads(&ThreadQuery {
                    folder: folder.into(),
                    before: Some(before),
                    limit: PAGE,
                    ..Default::default()
                })
            },
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                this.loading_more.set(false);
                if this.list_gen.get() != generation {
                    return;
                }
                match result.map_err(Failure::from).and_then(|r| r.map_err(failure)) {
                    Ok(more) => {
                        this.exhausted.set(more.len() < PAGE as usize);
                        let new: Vec<ThreadSummary> = {
                            let existing = this.threads.borrow();
                            let have: HashSet<&str> = existing.iter().map(|t| t.id.as_str()).collect();
                            more.into_iter().filter(|t| !have.contains(t.id.as_str())).collect()
                        };
                        if new.is_empty() {
                            this.exhausted.set(true);
                        }
                        let zone = local_zone();
                        let now = ZonedDateTime::now().with_time_zone(zone.clone());
                        for t in &new {
                            this.list.append(&thread_row_at(t, &now, &zone));
                        }
                        this.threads.borrow_mut().extend(new);
                        this.update_titles();
                    }
                    Err(e) => this.failed(&e),
                }
            },
        );
    }

    /// How many conversations in the Inbox are unread, beside it in the sidebar.
    fn count_unread(self: &Rc<Self>) {
        let (mail, weak) = (self.mail.clone(), Rc::downgrade(self));
        background(
            move || {
                mail.threads(&ThreadQuery {
                    folder: "inbox".into(),
                    unread: true,
                    limit: COUNT_LIMIT,
                    ..Default::default()
                })
            },
            move |result| {
                if let (Some(this), Ok(Ok(list))) = (weak.upgrade(), result) {
                    this.set_inbox_count(list.len());
                }
            },
        );
    }

    fn set_inbox_count(&self, n: usize) {
        let text = match n {
            0 => String::new(),
            n if n >= COUNT_LIMIT as usize => format!("{}+", i18n::format_int(n as i64)),
            n => i18n::format_int(n as i64),
        };
        self.inbox_count.set_label(&text);
        self.inbox_count.set_visible(n > 0);
        if let Some(row) = self.boxes.row_at_index(0) {
            let title = View::Inbox.title();
            let name = if text.is_empty() {
                title
            } else {
                format!("{title}, {text}")
            };
            row.update_property(&[gtk::accessible::Property::Label(&name)]);
        }
    }

    fn rebuild_rows(&self) {
        let selected = self.list.selected_row().map(|r| r.widget_name().to_string());
        let zone = local_zone();
        let now = ZonedDateTime::now().with_time_zone(zone.clone());
        self.rendered_date.set(Some(now.date()));
        self.suppress.set(true);
        self.list.remove_all();
        if self.in_drafts() {
            for d in self.drafts.borrow().iter() {
                self.list.append(&draft_row_at(d, &now, &zone));
            }
        } else {
            for t in self.threads.borrow().iter() {
                self.list.append(&thread_row_at(t, &now, &zone));
            }
        }
        // The open conversation stays chosen; the list's keyboard place too.
        let keep = selected.or_else(|| self.opening.borrow().clone());
        if let Some(id) = keep
            && let Some(row) = self.row_of(&id)
        {
            self.list.select_row(Some(&row));
        }
        self.suppress.set(false);
        let any = self.list.first_child().is_some();
        if !self.loading.get() || any {
            self.list_stack
                .set_visible_child_name(if any { "list" } else { "empty" });
        }
    }

    fn row_of(&self, id: &str) -> Option<gtk::ListBoxRow> {
        let mut child = self.list.first_child();
        while let Some(w) = child {
            child = w.next_sibling();
            if let Ok(row) = w.downcast::<gtk::ListBoxRow>()
                && row.widget_name() == id
            {
                return Some(row);
            }
        }
        None
    }

    /// Chooses the row of `id` without opening it again (it is open), and gives it the keyboard.
    fn select_id(&self, id: &str) -> bool {
        let Some(row) = self.row_of(id) else { return false };
        self.suppress.set(true);
        self.list.select_row(Some(&row));
        self.suppress.set(false);
        row.grab_focus();
        true
    }

    fn list_focus(&self) {
        match self.list.selected_row().or_else(|| self.list.row_at_index(0)) {
            Some(row) => {
                row.grab_focus();
            }
            None => {
                self.list.grab_focus();
            }
        }
    }

    fn move_selection(self: &Rc<Self>, delta: i32) {
        let next = match self.list.selected_row() {
            Some(row) => row.index() + delta,
            None if delta > 0 => 0,
            None => return,
        };
        if let Some(row) = self.list.row_at_index(next) {
            self.list.select_row(Some(&row));
            row.grab_focus();
        }
    }

    // ---- reading ----

    fn clear_reader(&self) {
        self.open_gen.set(self.open_gen.get() + 1);
        self.current.borrow_mut().take();
        self.opening.borrow_mut().take();
        self.reader_stack.set_visible_child_name("empty");
        self.set_actions(None);
    }

    fn show_draft_hint(&self) {
        self.clear_reader();
        self.placeholder.set_title(&tr("Draft"));
        self.placeholder
            .set_description(&tr("Press Enter, or click it, to change, send or discard the draft."));
    }

    fn open_thread(self: &Rc<Self>, id: &str) {
        if self.opening.borrow().as_deref() == Some(id) && self.current.borrow().is_some() {
            self.reader_stack.set_visible_child_name("thread");
            return;
        }
        let generation = self.open_gen.get() + 1;
        self.open_gen.set(generation);
        *self.opening.borrow_mut() = Some(id.to_string());
        self.current.borrow_mut().take();
        self.reader_stack.set_visible_child_name("loading");
        self.set_actions(None);
        let (mail, weak, id) = (self.mail.clone(), Rc::downgrade(self), id.to_string());
        let asked = id.clone();
        background(
            move || mail.thread(&asked),
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                if this.open_gen.get() != generation {
                    return;
                }
                match result.map_err(Failure::from).and_then(|r| r.map_err(failure)) {
                    Ok(detail) => {
                        let unread = this
                            .threads
                            .borrow()
                            .iter()
                            .find(|t| t.id == id)
                            .map_or(detail.thread.unread, |t| t.unread);
                        // A conversation `open ID` asked for is shown in its own mailbox.
                        let wanted = this.wanted.borrow().as_deref() == Some(id.as_str());
                        let folder = View::of_folder(&detail.thread.folder);
                        *this.current.borrow_mut() = Some(detail);
                        this.render_current();
                        if wanted {
                            if this.view.get() != folder && this.view.get() != View::All
                                || !this.query.borrow().is_empty()
                            {
                                this.set_view(folder);
                            } else if this.select_id(&id) {
                                this.wanted.borrow_mut().take();
                            }
                        }
                        if unread {
                            this.mark(&id, false, false);
                        }
                    }
                    Err(e) => {
                        this.clear_reader();
                        if this.wanted.borrow().as_deref() == Some(id.as_str()) {
                            this.wanted.borrow_mut().take();
                        }
                        this.failed(&e);
                    }
                }
            },
        );
    }

    fn render_current(&self) {
        let current = self.current.borrow();
        let Some(detail) = current.as_ref() else { return };
        // Consent covers the conversation on screen when L was pressed; moving to another ends it.
        if self
            .images_for
            .borrow()
            .as_deref()
            .is_some_and(|id| *id != detail.thread.id)
        {
            self.images_for.borrow_mut().take();
        }
        let images = self.images_for.borrow().is_some();
        let radius = omui::Theme::get().map_or(0, |theme| theme.radius());
        let html = page::thread(detail, &tokens(), radius, images);
        self.webview.load_html(&html, Some("about:blank"));
        // A conversation being opened keeps its spinner until the page is drawn (`connect`); one on screen already
        // is drawn again in place.
        if self.reader_stack.visible_child_name().as_deref() != Some("loading") {
            self.reader_stack.set_visible_child_name("thread");
        }
        self.set_actions(Some(detail));
    }

    /// The reading pane's buttons for the conversation on screen, or none.
    fn set_actions(&self, detail: Option<&ThreadDetail>) {
        let a = &self.actions;
        let folder = detail.map(|d| d.thread.folder.as_str());
        for b in [&a.reply, &a.reply_all, &a.forward, &a.delete, &a.unread, &a.images] {
            b.set_sensitive(detail.is_some());
        }
        a.archive.set_visible(folder != Some("archive"));
        a.archive.set_sensitive(folder == Some("inbox"));
        a.inbox.set_visible(folder == Some("archive"));
    }

    fn focus_reader(&self) {
        if self.current.borrow().is_some() {
            self.inner.set_show_content(true);
            self.webview.grab_focus();
        }
    }

    fn load_images(&self) {
        let id = self.current.borrow().as_ref().map(|d| d.thread.id.clone());
        if let Some(id) = id
            && self.images_for.borrow().as_deref() != Some(id.as_str())
        {
            *self.images_for.borrow_mut() = Some(id);
            self.render_current();
        }
    }

    fn decide_policy(self: &Rc<Self>, decision: &webkit6::PolicyDecision, kind: webkit6::PolicyDecisionType) -> bool {
        if !matches!(
            kind,
            webkit6::PolicyDecisionType::NavigationAction | webkit6::PolicyDecisionType::NewWindowAction
        ) {
            return false;
        }
        let Some(nav) = decision.downcast_ref::<webkit6::NavigationPolicyDecision>() else {
            return false;
        };
        let uri = nav
            .navigation_action()
            .and_then(|a| a.request())
            .and_then(|r| r.uri())
            .map(|u| u.to_string())
            .unwrap_or_default();
        if uri.is_empty() || uri == "about:blank" {
            return false;
        }
        // Nothing but the page itself is loaded in the view: a link goes to the program for it.
        decision.ignore();
        if let Some(id) = uri.strip_prefix(page::ATTACHMENT_SCHEME) {
            self.save_attachment(id);
        } else if uri.starts_with("mailto:") {
            compose::open(self, mailto(&uri));
        } else if uri.starts_with("http://") || uri.starts_with("https://") {
            gtk::UriLauncher::new(&uri).launch(Some(&self.window), gio::Cancellable::NONE, |_| {});
        }
        true
    }

    /// A file of the conversation on screen, saved in Downloads under its own name (never over another file), with
    /// a toast that opens it.
    fn save_attachment(self: &Rc<Self>, id: &str) {
        // Only this conversation's own files: a link in a message cannot fetch another by naming its id.
        let Some(filename) = self.current.borrow().as_ref().and_then(|d| {
            d.messages
                .iter()
                .flat_map(|m| &m.attachments)
                .find(|a| a.id == id && !a.inline)
                .map(|a| a.filename.clone())
        }) else {
            return;
        };
        let (mail, weak, id) = (self.mail.clone(), Rc::downgrade(self), id.to_string());
        self.toast(&omui::tr!("Downloading {}…", filename));
        background(
            move || -> Result<PathBuf, String> {
                let bytes = mail.download_attachment(&id).map_err(|e| e.to_string())?.bytes;
                let safe = icloud_mail::attach::safe_filename(&filename);
                let visible = safe.trim_start_matches('.');
                let name = if visible.is_empty() { "attachment" } else { visible };
                save_new(&downloads(), name, &bytes).map_err(|e| e.to_string())
            },
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                match result.and_then(|r| r) {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let parent = this.window.clone();
                        this.shell
                            .add_toast(omui::Toast::new(&omui::tr!("Saved {} in Downloads", name)).action(
                                &tr("Open"),
                                move || {
                                    gtk::FileLauncher::new(Some(&gio::File::for_path(&path))).launch(
                                        Some(&parent),
                                        gio::Cancellable::NONE,
                                        |_| {},
                                    );
                                },
                            ));
                    }
                    Err(e) => this.toast(&omui::tr!("Could not save the file: {}", e)),
                }
            },
        );
    }

    // ---- acting on a conversation ----

    /// The conversation the keys and buttons act on: the one open, else the one chosen in the list.
    fn target(&self) -> Option<ThreadSummary> {
        if self.in_drafts() {
            return None;
        }
        let id = self
            .opening
            .borrow()
            .clone()
            .or_else(|| self.list.selected_row().map(|r| r.widget_name().to_string()))?;
        let listed = self.threads.borrow().iter().find(|t| t.id == id).cloned();
        listed.or_else(|| {
            self.current
                .borrow()
                .as_ref()
                .map(|d| d.thread.clone())
                .filter(|t| t.id == id)
        })
    }

    /// Takes a conversation out of the list, the next one opening in its place, as Mail does after a move.
    fn take_out(self: &Rc<Self>, id: &str) {
        let Some(row) = self.row_of(id) else {
            if self.opening.borrow().as_deref() == Some(id) {
                self.clear_reader();
            }
            return;
        };
        let index = row.index();
        let chosen = self.list.selected_row().is_some_and(|r| r == row);
        self.suppress.set(true);
        self.list.remove(&row);
        self.suppress.set(false);
        self.threads.borrow_mut().retain(|t| t.id != id);
        let was_open = self.opening.borrow().as_deref() == Some(id);
        if was_open {
            self.clear_reader();
        }
        if chosen || was_open {
            let next = self
                .list
                .row_at_index(index)
                .or_else(|| self.list.row_at_index(index - 1));
            match next {
                Some(row) => {
                    self.list.select_row(Some(&row));
                    row.grab_focus();
                }
                None => self.inner.set_show_content(false),
            }
        }
        self.rebuild_empty();
        self.update_titles();
    }

    fn rebuild_empty(&self) {
        if self.list.row_at_index(0).is_none() {
            self.list_stack.set_visible_child_name("empty");
        }
    }

    /// Archive (e) or back to the Inbox (i): out of this list at once, then moved, with an Undo.
    fn move_current(self: &Rc<Self>, folder: &'static str) {
        let Some(t) = self.target() else { return };
        let movable = match folder {
            "archive" => t.folder == "inbox",
            _ => t.folder == "archive",
        };
        if !movable {
            return;
        }
        let (Some(moved), back) = (
            Mail::moved_id(&t.id, folder),
            if folder == "archive" { "inbox" } else { "archive" },
        ) else {
            return;
        };
        let stays = self.view.get() == View::All || !self.query.borrow().is_empty();
        if !stays {
            self.take_out(&t.id);
        }
        let (mail, weak, id) = (self.mail.clone(), Rc::downgrade(self), t.id.clone());
        background(
            move || mail.move_thread(&id, folder),
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                match result.map_err(Failure::from).and_then(|r| r.map_err(failure)) {
                    Ok(()) => {
                        if stays {
                            this.load_list(true);
                        }
                        let said = if folder == "archive" {
                            tr("Archived")
                        } else {
                            tr("Moved to Inbox")
                        };
                        let weak = Rc::downgrade(&this);
                        let moved = moved.clone();
                        this.shell
                            .add_toast(
                                omui::Toast::new(&said)
                                    .seconds(UNDO_SECONDS)
                                    .action(&tr("Undo"), move || {
                                        if let Some(this) = weak.upgrade() {
                                            this.move_back(&moved, back);
                                        }
                                    }),
                            );
                    }
                    Err(e) => {
                        this.failed(&e);
                        this.load_list(true);
                    }
                }
            },
        );
    }

    /// An Undo of a move: the conversation goes back, and is chosen and open again where it is listed.
    fn move_back(self: &Rc<Self>, id: &str, folder: &'static str) {
        let Some(back) = Mail::moved_id(id, folder) else { return };
        let (mail, weak, id) = (self.mail.clone(), Rc::downgrade(self), id.to_string());
        background(
            move || mail.move_thread(&id, folder),
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                match result.map_err(Failure::from).and_then(|r| r.map_err(failure)) {
                    Ok(()) => {
                        this.toast(&tr("Undone"));
                        *this.wanted.borrow_mut() = Some(back.clone());
                        this.open_thread(&back);
                        this.load_list(true);
                    }
                    Err(e) => this.failed(&e),
                }
            },
        );
    }

    /// Delete (#): asked first, then out of the list with an Undo; sent to iCloud once the toast has gone.
    fn delete_current(self: &Rc<Self>) {
        let Some(t) = self.target() else { return };
        let weak = Rc::downgrade(self);
        omui::confirm(
            &self.window,
            "Delete this conversation?",
            "It goes to Trash in iCloud Mail, which empties itself after 30 days.",
            "_Delete",
            omui::Appearance::Destructive,
            move || {
                let Some(this) = weak.upgrade() else { return };
                this.take_out(&t.id);
                let delete = Rc::new(Deleting {
                    id: t.id.clone(),
                    settled: Cell::new(false),
                });
                this.deleting.borrow_mut().push(delete.clone());
                let (undo, gone) = (Rc::downgrade(&this), Rc::downgrade(&this));
                let (to_undo, to_send) = (delete.clone(), delete);
                this.shell.add_toast(
                    omui::Toast::new(&tr("Deleted"))
                        .seconds(UNDO_SECONDS)
                        .action(&tr("Undo"), move || {
                            if let Some(this) = undo.upgrade()
                                && !to_undo.settled.replace(true)
                            {
                                this.deleting.borrow_mut().retain(|d| !Rc::ptr_eq(d, &to_undo));
                                *this.wanted.borrow_mut() = Some(to_undo.id.clone());
                                this.open_thread(&to_undo.id);
                                this.load_list(true);
                            }
                        })
                        .on_dismissed(move || {
                            if let Some(this) = gone.upgrade() {
                                this.send_delete(&to_send);
                            }
                        }),
                );
            },
        );
    }

    fn send_delete(&self, delete: &Rc<Deleting>) {
        if delete.settled.replace(true) {
            return;
        }
        self.deleting.borrow_mut().retain(|d| !Rc::ptr_eq(d, delete));
        let (mail, id) = (self.mail.clone(), delete.id.clone());
        let shell = Rc::downgrade(&self.shell);
        background(
            move || mail.delete_thread(&id),
            move |result| {
                let failed = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e.to_string()),
                    Err(e) => Some(e),
                };
                if let (Some(shell), Some(e)) = (shell.upgrade(), failed) {
                    shell.toast(&omui::tr!("Not deleted: {}", e));
                }
            },
        );
    }

    /// u: unread, or read again.
    fn toggle_unread(self: &Rc<Self>) {
        let Some(t) = self.target() else { return };
        self.mark(&t.id, !t.unread, true);
    }

    /// Marks a conversation read or unread in iCloud, and in the list at once.
    fn mark(self: &Rc<Self>, id: &str, unread: bool, say: bool) {
        self.set_row_unread(id, unread);
        let (mail, weak, id) = (self.mail.clone(), Rc::downgrade(self), id.to_string());
        let asked = id.clone();
        background(
            move || mail.set_unread(&asked, unread),
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                match result.map_err(Failure::from).and_then(|r| r.map_err(failure)) {
                    Ok(()) => {
                        if say {
                            this.toast(&if unread {
                                tr("Marked as unread")
                            } else {
                                tr("Marked as read")
                            });
                        }
                        this.count_unread();
                    }
                    Err(e) => {
                        this.set_row_unread(&id, !unread);
                        this.failed(&e);
                    }
                }
            },
        );
    }

    fn set_row_unread(&self, id: &str, unread: bool) {
        if let Some(t) = self.threads.borrow_mut().iter_mut().find(|t| t.id == id) {
            t.unread = unread;
        }
        if let Some(row) = self.row_of(id) {
            set_row_unread(&row, unread);
        }
        self.update_titles();
    }

    // ---- writing ----

    fn own_addresses(&self) -> Vec<String> {
        self.identities
            .borrow()
            .iter()
            .flatten()
            .map(|a| a.email.to_ascii_lowercase())
            .collect()
    }

    fn reply(self: &Rc<Self>, all: bool) {
        let current = self.current.borrow();
        let Some(detail) = current.as_ref() else { return };
        let own = self.own_addresses();
        let Ok((req, quoted)) =
            icloud_mail::mail::build_reply(detail, &own, own.first().map(String::as_str), all, None)
        else {
            return;
        };
        let seed = Seed {
            from: req.from,
            to: req.to.join(", "),
            cc: req.cc.join(", "),
            subject: req.subject,
            body: format!("\n\n{quoted}"),
            reply_to_message_id: req.reply_to_message_id,
            kind: Kind::Reply,
            ..Default::default()
        };
        drop(current);
        compose::open(self, seed);
    }

    /// f: the conversation's latest message, its text and its files, to send on.
    fn forward(self: &Rc<Self>) {
        let current = self.current.borrow();
        let Some(detail) = current.as_ref() else { return };
        let Some(m) = detail.messages.last().cloned() else {
            return;
        };
        let own = self.own_addresses();
        let from = detail
            .thread
            .to_address
            .as_deref()
            .map(bare_email)
            .filter(|t| own.contains(t));
        drop(current);
        let seed = Seed {
            from,
            subject: icloud_mail::mail::forward_subject(&m.subject),
            body: icloud_mail::mail::forwarded(&m),
            kind: Kind::Forward,
            ..Default::default()
        };
        let files: Vec<_> = m.attachments.into_iter().filter(|a| !a.inline).collect();
        if files.is_empty() {
            compose::open(self, seed);
            return;
        }
        // Its files are fetched first, to go with it.
        self.toast(&tr("Getting the attachments…"));
        let (mail, weak) = (self.mail.clone(), Rc::downgrade(self));
        background(
            move || -> icloud_mail::error::Result<Vec<OutgoingAttachment>> {
                files
                    .into_iter()
                    .map(|a| {
                        Ok(OutgoingAttachment {
                            content: mail.download_attachment(&a.id)?.bytes,
                            filename: a.filename,
                            mime_type: a.mime_type,
                        })
                    })
                    .collect()
            },
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                match result.map_err(Failure::from).and_then(|r| r.map_err(failure)) {
                    Ok(attachments) => compose::open(&this, Seed { attachments, ..seed }),
                    Err(e) => this.failed(&e),
                }
            },
        );
    }

    /// A draft of Drafts, read whole and opened to write.
    fn open_draft(self: &Rc<Self>, id: &str) {
        let (mail, weak, id) = (self.mail.clone(), Rc::downgrade(self), id.to_string());
        background(
            move || mail.draft(&id),
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                match result.map_err(Failure::from).and_then(|r| r.map_err(failure)) {
                    Ok(draft) => {
                        let list = |l: &[Address]| l.iter().map(Address::formatted).collect::<Vec<_>>().join(", ");
                        let seed = Seed {
                            to: list(&draft.to),
                            cc: list(&draft.cc),
                            subject: draft.subject.clone(),
                            body: draft.text.clone(),
                            kind: Kind::Draft,
                            draft: Some(draft),
                            ..Default::default()
                        };
                        compose::open(&this, seed);
                    }
                    Err(e) => this.failed(&e),
                }
            },
        );
    }
}

fn tokens() -> omui::Tokens {
    omui::Theme::get().map_or_else(omui::Tokens::fallback, |theme| theme.tokens())
}

/// A row of the conversations: who, when, the subject and the first words, a dot while it is unread.
fn thread_row_at(t: &ThreadSummary, now: &ZonedDateTime, zone: &TimeZone) -> gtk::ListBoxRow {
    let label = |text: &str, class: &str| {
        gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .single_line_mode(true)
            .css_classes([class])
            .build()
    };
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    top.append(&label(if t.unread { "●" } else { " " }, "unread-dot"));
    let who = t.sender().unwrap_or_else(|| tr("(unknown)"));
    let who = if t.message_count > 1 {
        format!("{who} ({})", i18n::format_int(t.message_count))
    } else {
        who
    };
    let sender = label(&who, "sender");
    sender.set_hexpand(true);
    top.append(&sender);
    if t.has_attachments {
        let clip = omui::icon(icons::name::ATTACH);
        clip.set_pixel_size(12);
        clip.add_css_class("time");
        top.append(&clip);
    }
    if t.last_at > 0 {
        top.append(&label(&short_time_at(t.last_at, now, zone), "time"));
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 2);
    body.append(&top);
    let subject = label(&page::subject_or_placeholder(&t.subject), "subject");
    subject.set_margin_start(16);
    body.append(&subject);
    if !t.snippet.is_empty() {
        let snippet = label(&t.snippet, "snippet");
        snippet.set_margin_start(16);
        body.append(&snippet);
    }
    if t.unread {
        body.add_css_class("unread");
    }
    gtk::ListBoxRow::builder().name(&t.id).child(&body).build()
}

/// A draft's row: whom it is to, when it was saved, its subject and first words.
/// A search's conversations, each once: iCloud answers for every mailbox a conversation has messages in, and a
/// conversation with an answer in Sent comes back twice, the same messages each time. The first stays (the Inbox's or
/// the Archive's, which the search asks before Sent), unread if either is.
fn one_row_each(threads: Vec<ThreadSummary>) -> Vec<ThreadSummary> {
    let mut kept: Vec<ThreadSummary> = Vec::with_capacity(threads.len());
    let mut seen: HashMap<(String, Option<Address>, i64, i64, String), usize> = HashMap::with_capacity(threads.len());
    for t in threads {
        let key = (
            t.subject.clone(),
            t.from.clone(),
            t.last_at,
            t.message_count,
            t.snippet.clone(),
        );
        match seen.get(&key) {
            Some(&idx) => kept[idx].unread |= t.unread,
            None => {
                seen.insert(key, kept.len());
                kept.push(t);
            }
        }
    }
    kept
}

fn draft_row_at(d: &Draft, now: &ZonedDateTime, zone: &TimeZone) -> gtk::ListBoxRow {
    let mut t = d.summary();
    if t.from.is_none() {
        t.from = Some(Address {
            name: Some(tr("(no recipient)")),
            email: String::new(),
        });
    }
    thread_row_at(&t, now, zone)
}

fn set_row_unread(row: &gtk::ListBoxRow, unread: bool) {
    let Some(body) = row.child() else { return };
    omui::set_class(&body, "unread", unread);
    if let Some(dot) = body
        .first_child()
        .and_then(|top| top.first_child())
        .and_then(|w| w.downcast::<gtk::Label>().ok())
    {
        dot.set_label(if unread { "●" } else { " " });
    }
}

/// A mailbox's row in the sidebar: its icon, its name and, for the Inbox, its count.
fn box_row(view: View) -> (gtk::ListBoxRow, gtk::Label) {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let icon = omui::icon(view.icon());
    icon.add_css_class("mailbox-icon");
    icon.set_margin_end(10);
    content.append(&icon);
    let name = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    content.append(&name);
    let count = gtk::Label::builder()
        .css_classes(["count", "numeric"])
        .visible(false)
        .build();
    content.append(&count);
    let row = gtk::ListBoxRow::builder()
        .css_classes(["sidebar-row"])
        .child(&content)
        .build();
    let weak = row.downgrade();
    i18n::bind(&name, move |name| {
        let title = view.title();
        name.set_label(&title);
        if let Some(row) = weak.upgrade() {
            row.update_property(&[gtk::accessible::Property::Label(&title)]);
        }
    });
    (row, count)
}

fn tip_button(icon: &str, tooltip: &'static str) -> gtk::Button {
    let button = omui::icon_button(icon, "");
    tooltip_of(&button, tooltip);
    button
}

/// The tooltip, which is also the button's name to a screen reader (and a QA script), in the language of the moment.
/// Its callers' text is in the catalog (main.rs's test names them).
fn tooltip_of(button: &gtk::Button, tooltip: &'static str) {
    i18n::bind(button, move |button| {
        let text = i18n::translate(tooltip);
        button.set_tooltip_text(Some(&text));
        button.update_property(&[gtk::accessible::Property::Label(&text)]);
    });
}

fn build(app: &gtk::Application, banner: SignInBanner) -> Window {
    // The sidebar: the mailboxes, under a header with Refresh and New Message.
    let boxes = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .activate_on_single_click(true)
        .build();
    let mut inbox_count = None;
    for view in View::ALL {
        let (row, count) = box_row(view);
        boxes.append(&row);
        inbox_count.get_or_insert(count);
    }
    omui::single_tab_stop(&boxes);
    let sidebar_title = omui::Title::new("", "");
    let sidebar_header = omui::header(Some(sidebar_title.widget.upcast_ref()));
    let refresh = tip_button(icons::name::REFRESH, "Refresh (Ctrl+R)");
    refresh.set_action_name(Some("win.refresh"));
    sidebar_header.pack_start(&refresh);
    let compose_button = tip_button(icons::name::COMPOSE, "New Message (c)");
    compose_button.set_action_name(Some("win.compose"));
    sidebar_header.pack_end(&icloud_app_ui::main_menu_button());
    sidebar_header.pack_end(&compose_button);
    let hint = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["dim-label", "caption", "keys-hint"])
        .build();
    i18n::bind_label(&hint, "? all shortcuts");
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar.append(&sidebar_header);
    sidebar.append(
        &gtk::ScrolledWindow::builder()
            .child(&boxes)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .css_classes(["sidebar"])
            .build(),
    );
    sidebar.append(&hint);

    // The conversations: the mailbox's name and counts, search, the list.
    let list_title = omui::Title::new("", "");
    let list_header = omui::header(Some(list_title.widget.upcast_ref()));
    let back_to_boxes = tip_button(icons::name::BACK, "Mailboxes");
    back_to_boxes.set_visible(false);
    list_header.pack_start(&back_to_boxes);
    let search_button = tip_button(icons::name::SEARCH, "Search (/)");
    search_button.set_action_name(Some("win.search"));
    list_header.pack_end(&search_button);
    let search = gtk::SearchEntry::builder().hexpand(true).build();
    i18n::bind(&search, |s| {
        s.set_placeholder_text(Some(&tr("Search Inbox, Archive and Sent")))
    });
    search.add_css_class("mail-search");
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .css_classes(["threadlist"])
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let empty = omui::EmptyState::new(Some(icons::name::MAIL), "", None).compact();
    let loading = gtk::Spinner::builder()
        .spinning(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .width_request(24)
        .height_request(24)
        .build();
    // ListBox::remove_all() also drops a placeholder, so the empty state is a page of a stack.
    let list_stack = gtk::Stack::builder().vexpand(true).build();
    list_stack.add_named(&scroller, Some("list"));
    list_stack.add_named(&empty.widget, Some("empty"));
    list_stack.add_named(&loading, Some("loading"));
    list_stack.set_visible_child_name("loading");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&list_header);
    column.append(&search);
    column.append(&list_stack);

    // The reading pane: the actions over the conversation.
    let reader_header = omui::header_without_title();
    let back_to_list = tip_button(icons::name::BACK, "Conversations");
    back_to_list.set_visible(false);
    reader_header.pack_start(&back_to_list);
    let actions = Actions {
        reply: tip_button(icons::name::REPLY, "Reply (r)"),
        reply_all: tip_button(icons::name::REPLY_ALL, "Reply All (a)"),
        forward: tip_button(icons::name::MAIL_FORWARD, "Forward (f)"),
        archive: tip_button(icons::name::ARCHIVE, "Archive (e)"),
        inbox: tip_button(icons::name::INBOX, "Move to Inbox (i)"),
        delete: tip_button(icons::name::DELETE, "Delete (#)"),
        unread: tip_button(icons::name::MAIL, "Mark as Unread or Read (u)"),
        images: tip_button(icons::name::IMAGE, "Load Remote Images (L)"),
    };
    // Packed from the end: the last here is the first on screen.
    for b in [
        &actions.images,
        &actions.unread,
        &actions.delete,
        &actions.inbox,
        &actions.archive,
    ] {
        reader_header.pack_end(b);
    }
    for b in [&actions.reply, &actions.reply_all, &actions.forward] {
        reader_header.pack_start(b);
    }
    let settings = webkit6::Settings::new();
    settings.set_enable_javascript(false);
    settings.set_enable_javascript_markup(false);
    settings.set_enable_developer_extras(false);
    settings.set_enable_back_forward_navigation_gestures(false);
    let webview = webkit6::WebView::builder()
        .network_session(&webkit6::NetworkSession::new_ephemeral())
        .settings(&settings)
        .vexpand(true)
        .hexpand(true)
        .build();
    webview.update_property(&[gtk::accessible::Property::Label(&tr("Conversation"))]);
    let placeholder = omui::EmptyState::new(Some(icons::name::MAIL), "", None);
    let opening = gtk::Spinner::builder()
        .spinning(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .width_request(24)
        .height_request(24)
        .build();
    i18n::bind(&opening, |spinner| {
        spinner.update_property(&[gtk::accessible::Property::Label(&tr("Opening the conversation"))]);
    });
    let reader_stack = gtk::Stack::builder().vexpand(true).hexpand(true).build();
    reader_stack.add_named(&placeholder.widget, Some("empty"));
    reader_stack.add_named(&webview, Some("thread"));
    reader_stack.add_named(&opening, Some("loading"));
    reader_stack.set_visible_child_name("empty");
    let reader = gtk::Box::new(gtk::Orientation::Vertical, 0);
    reader.append(&reader_header);
    reader.append(&reader_stack);

    // The list beside the reading pane, and the two beside the mailboxes: each pair one pane at a time when narrow.
    let inner = omui::Split::new(&column, &reader, (300, 400), Some(620));
    inner.widget.add_css_class("mail-inner");
    let outer = omui::Split::new(&sidebar, &inner.widget, (180, 220), Some(720));
    // Narrow, the window opens on the Inbox's list, the mailboxes a button away.
    outer.set_show_content(true);
    inner.connect_changed({
        let back = back_to_list.downgrade();
        move |split| {
            if let Some(back) = back.upgrade() {
                back.set_visible(split.is_collapsed());
            }
        }
    });
    outer.connect_changed({
        let back = back_to_boxes.downgrade();
        move |split| {
            if let Some(back) = back.upgrade() {
                back.set_visible(split.is_collapsed());
            }
        }
    });
    back_to_boxes.connect_clicked({
        let split = outer.downgrade();
        move |_| {
            if let Some(split) = split.upgrade() {
                split.set_show_content(false);
            }
        }
    });
    back_to_list.connect_clicked({
        let split = inner.downgrade();
        move |_| {
            if let Some(split) = split.upgrade() {
                split.set_show_content(false);
            }
        }
    });
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&banner.widget);
    outer.widget.set_vexpand(true);
    body.append(&outer.widget);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .icon_name(crate::NAME)
        .default_width(1000)
        .default_height(680)
        .width_request(360)
        .height_request(360)
        .build();
    i18n::bind(&window, |window| window.set_title(Some(&tr("Mail"))));
    // Each pane has a header of its own.
    omui::claim_titlebar(&window);
    let shell = omui::Shell::new(&window, &body);
    let keys = omui::Keys::new(&window);

    Window {
        window,
        mail: Arc::new(Mail::new()),
        identities: RefCell::default(),
        picker: Rc::new(omui::PortalFilePicker::new()),
        shell,
        banner,
        boxes,
        inbox_count: inbox_count.expect("the Inbox row"),
        sidebar_title,
        outer,
        inner,
        list_title,
        search,
        list,
        scroller,
        list_stack,
        empty,
        reader_stack,
        placeholder,
        webview,
        actions,
        view: Cell::new(View::Inbox),
        query: RefCell::default(),
        threads: RefCell::default(),
        drafts: RefCell::default(),
        current: RefCell::default(),
        opening: RefCell::default(),
        images_for: RefCell::default(),
        list_gen: Cell::new(0),
        open_gen: Cell::new(0),
        loading: Cell::new(false),
        loading_more: Cell::new(false),
        exhausted: Cell::new(false),
        suppress: Cell::new(false),
        wanted: RefCell::default(),
        deleting: RefCell::default(),
        last_error: RefCell::default(),
        rendered_date: Cell::new(None),
        keys,
    }
}

/// A mailto: link, as a new message to its address, with the subject, Cc and text it names.
fn mailto(uri: &str) -> Seed {
    let mut seed = Seed::default();
    let Ok(url) = url::Url::parse(uri) else { return seed };
    seed.to = percent_decode(url.path().trim_start_matches('/'));
    for (k, v) in url.query_pairs() {
        match k.to_ascii_lowercase().as_str() {
            "to" if seed.to.is_empty() => seed.to = v.into_owned(),
            "to" => seed.to = format!("{}, {v}", seed.to),
            "cc" => seed.cc = v.into_owned(),
            "subject" => seed.subject = v.into_owned(),
            "body" => seed.body = v.into_owned(),
            _ => {}
        }
    }
    seed
}

fn percent_decode(s: &str) -> String {
    let encoded = s.replace('+', "%2B").replace('&', "%26");
    url::form_urlencoded::parse(format!("x={encoded}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// The desktop's Downloads folder, or ~/Downloads.
fn downloads() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
}

/// Writes `bytes` as a new file named `name` in `dir`, whole or not at all, and never over a file already there:
/// `name (1).ext` and so on, when one is.
fn save_new(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    let mut path = dir.join(name);
    for _ in 0..10_000 {
        path = icloud_mail::text::unused_path(path);
        match tmp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => tmp = e.file,
            Err(e) => return Err(e.error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not find a free file name",
    ))
}

/// Every key the window answers to, by section, as the shortcuts overlay lists them. The README has the same keys in
/// one table, in this order, and a test fails when the two differ.
pub fn sections() -> Vec<(String, Vec<(&'static str, String)>)> {
    vec![
        (
            tr("Reading"),
            vec![
                ("j / k", tr("Next / previous conversation")),
                ("Enter / o", tr("Read the conversation (arrows and Space scroll it)")),
                ("e", tr("Archive")),
                ("i", tr("Move to Inbox")),
                ("#", tr("Delete (asks first; to Trash)")),
                ("u", tr("Mark as unread or read")),
                ("r", tr("Reply")),
                ("a", tr("Reply all")),
                ("f", tr("Forward")),
                ("c", tr("New message")),
                ("L", tr("Load remote images")),
                ("R / Ctrl+R", tr("Refresh")),
            ],
        ),
        (
            tr("Mailboxes and search"),
            vec![
                ("1 2 3 4 5", tr("Inbox · Archive · Sent · All Mail · Drafts")),
                ("/", tr("Search")),
                ("Esc", tr("Clear the search; in a narrow window, back")),
            ],
        ),
        (
            tr("Writing"),
            vec![
                ("Enter", tr("Drafts: open the draft, to change, send or discard it")),
                ("Ctrl+Enter", tr("Send")),
                ("Ctrl+S", tr("Save the draft in Drafts")),
                ("Esc", tr("Close (asks first when there is something to lose)")),
            ],
        ),
        (
            tr("General"),
            vec![
                ("Ctrl+W", tr("Close the window")),
                ("Ctrl+Q", tr("Quit (every window)")),
                ("? / F1", tr("Every shortcut (while typing: F1)")),
            ],
        ),
    ]
}

/// The overlay of [`sections`], for one window: the main window shows it on `?` and F1, a composer, which is typed
/// into, on F1.
pub fn shortcuts(window: &impl IsA<gtk::Window>, typed_into: bool) {
    omui::ShortcutOverlay::new(|| {
        sections()
            .iter()
            .map(|(title, keys)| {
                let keys: Vec<(&str, &str)> = keys.iter().map(|(key, does)| (*key, does.as_str())).collect();
                omui::ShortcutSection::new(title, &keys)
            })
            .collect()
    })
    .install(window, typed_into);
}

/// Over omui's stylesheet: the mailboxes' icons, the conversations' rows, the composer's files. Colours are omui's
/// @om_* tokens and corners its --om-radius, so every rule follows the Omarchy theme.
pub const CSS: &str = "\
.sidebar-row .mailbox-icon { color: @om_dim_text; }
.sidebar-row:selected .mailbox-icon { color: @om_accent; }
.keys-hint { padding: 6px 16px 10px; }
.mail-search { margin: 8px 12px 6px; }
.threadlist > row {
  border: none;
  border-radius: var(--om-radius-small);
  margin: 1px 8px;
  padding: 11px 12px;
}
.threadlist > row:hover { background: alpha(@om_text, 0.045); }
.threadlist > row:selected, .threadlist > row:selected:hover {
  background-color: alpha(@om_text, 0.08);
  background-image: linear-gradient(@om_accent, @om_accent);
  background-position: 0 50%;
  background-repeat: no-repeat;
  background-size: 2px 18px;
}
.threadlist > row:selected:dir(rtl), .threadlist > row:selected:hover:dir(rtl) { background-position: 100% 50%; }
.threadlist > row:focus:focus-visible { outline: none; }
.threadlist > row:not(:selected):focus:focus-visible { box-shadow: inset 0 0 0 1px alpha(@om_accent, 0.5); }
.threadlist .sender { font-weight: 500; }
.threadlist .unread .sender { font-weight: 600; }
.unread-dot { color: @om_accent; }
.snippet, .time { color: @om_dim_text; }
.time { font-size: 0.82em; }
.mail-inner > * > * { border-color: alpha(@om_text, 0.07); }
.compose textview { padding: 12px 14px; }
.compose .error { color: @om_danger; }
.compose .attachment-chip {
  background: @om_raised;
  border: 1px solid alpha(@om_text, 0.09);
  border-radius: var(--om-radius);
  padding: 0 0 0 8px;
}
.compose .attachment-chip:dir(rtl) { padding: 0 8px 0 0; }
.compose flowboxchild { padding: 0; }
window.compose:drop(active) { box-shadow: inset 0 0 0 2px @om_accent; }
";

#[cfg(test)]
mod tests {
    use super::*;

    /// The README's table of keys, row for row: change a key above and the failure prints the table to paste.
    #[test]
    fn the_readme_lists_every_shortcut() {
        let rows: String = sections()
            .iter()
            .flat_map(|(_, keys)| keys.iter())
            .map(|(key, what)| format!("| `{key}` | {what} |\n"))
            .collect();
        let table = format!("| Key | Does |\n|---|---|\n{rows}");
        let readme = include_str!("../../../README.md");
        assert!(
            readme.contains(&table),
            "mail/README.md's table of keys is out of step with the shortcuts; it should be:\n\n{table}"
        );
    }

    #[test]
    fn a_mailto_link_is_a_new_message() {
        let seed = mailto("mailto:ann@example.com?subject=Hi%20there&cc=bob@example.com&body=See%20you");
        assert_eq!(seed.to, "ann@example.com");
        assert_eq!(seed.subject, "Hi there");
        assert_eq!(seed.cc, "bob@example.com");
        assert_eq!(seed.body, "See you");
        assert_eq!(mailto("mailto:a%2Bb@example.com").to, "a+b@example.com");
    }

    #[test]
    fn a_saved_file_never_replaces_another() {
        let dir = tempfile::tempdir().unwrap();
        let first = save_new(dir.path(), "plan.pdf", b"one").unwrap();
        let second = save_new(dir.path(), "plan.pdf", b"two").unwrap();
        assert_eq!(first.file_name().unwrap(), "plan.pdf");
        assert_eq!(second.file_name().unwrap(), "plan (1).pdf");
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        // Nothing half-written is left beside them.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn the_mailboxes_are_the_ones_icloud_mail_lists() {
        for view in [View::Inbox, View::Archive, View::Sent] {
            assert_eq!(View::of_folder(view.folder()), view);
        }
        assert_eq!(View::ALL.len(), 5, "keys 1 to 5");
    }
}
