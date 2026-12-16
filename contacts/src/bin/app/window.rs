//! The main window: the contacts in a searchable sidebar (sorted as Contacts
//! sorts them, by last name), the chosen one's card on the right, and one
//! dialog to add or edit a contact. Phone numbers and addresses copy on a
//! click, emails and links open; a contact, or all of them, export as vCard.
//! Fetches every contact on opening and every [`FETCH_SECS`] while shown.
//! From Cloud Contacts 0.5.5's window, iCloud alone.
//!
//! Its text is in Omarchy's language and follows a switch at once; the
//! contacts' names, numbers and notes are the user's, never translated.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gio, glib};
use omui::icons::name;
use omui::{background, i18n, tr, trn};

use icloud_app_ui::{SignInBanner, sign_in_ask};
use icloud_contacts::api::SessionTransport;
use icloud_contacts::draft::{self, Draft, Problem, Row, SCALARS, typed};
use icloud_contacts::error::{Error, Result};
use icloud_contacts::model::{self, Address, Change, Contact, Field, Multi};
use icloud_contacts::service::Service;
use icloud_contacts::store::{Cache, Store};
use icloud_contacts::vcard;

const FETCH_SECS: u32 = 300;

pub struct Window {
    window: gtk::ApplicationWindow,
    shell: Rc<omui::Shell>,
    banner: SignInBanner,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    /// What the sidebar shows in place of the contacts when it has none to show.
    list_empty: omui::EmptyState,
    sidebar_title: omui::Title,
    card: gtk::Box,
    card_stack: gtk::Stack,
    split: omui::Split,
    edit_button: gtk::Button,
    delete_button: gtk::Button,
    export_button: gtk::Button,
    /// The sidebar's menu, written again in a new language.
    main_menu: gio::Menu,
    /// What the card pane shows with no contact chosen.
    no_card: omui::EmptyState,
    transport: Arc<SessionTransport>,
    dir: Option<PathBuf>,
    /// Where an export is saved: the desktop's own file dialog.
    picker: Rc<dyn omui::FilePicker>,
    /// The contacts as the last fetch or write left them.
    cache: RefCell<Cache>,
    /// The chosen contact's id; empty for none.
    selected: RefCell<String>,
    /// The contact `icloud contacts open ID` asked for that the cache does not hold yet: shown once the fetch under
    /// way has brought it, and forgotten when it does not.
    wanted: RefCell<Option<String>>,
    /// The ids the search matches; `None` without a search.
    visible: RefCell<Option<HashSet<String>>>,
    syncing: Cell<bool>,
    /// Another fetch was asked for while one was in flight (e.g., on sign-in).
    sync_queued: Cell<bool>,
    /// Bumped on every sign-in so stale `SignInRequired` replies are ignored.
    sign_in_gen: Cell<u64>,
    last_error: RefCell<Option<String>>,
    /// While the add or edit dialog holds what was typed: whether that differs from the contact as it was loaded.
    /// Closing the window asks before it loses such work.
    editing: RefCell<Option<Rc<dyn Fn() -> bool>>>,
    /// Whether the question to discard what was typed is on screen: it is asked once, not again over itself.
    asking: Cell<bool>,
}

/// What the dialog holds as typed: the fields, and whether the card is shown by its company.
type Typed = (Draft, bool);

impl Window {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let this = Rc::new_cyclic(|weak: &Weak<Window>| {
            let (w1, w2) = (weak.clone(), weak.clone());
            let banner = SignInBanner::new(
                sign_in_ask("Sign in to iCloud to see your contacts"),
                move || {
                    if let Some(this) = w1.upgrade() {
                        this.sign_in_gen.set(this.sign_in_gen.get() + 1);
                        this.transport.reset();
                        *this.last_error.borrow_mut() = None;
                        this.sync();
                    }
                },
                move |msg| {
                    if let Some(this) = w2.upgrade() {
                        this.toast(&msg);
                    }
                },
            );
            build(app, banner)
        });
        let keep_alive = RefCell::new(Some(this.clone()));
        let weak = Rc::downgrade(&this);
        this.window.connect_close_request(move |_| {
            // The compositor can close the window over an open dialog, which the window's own keys cannot: what
            // was typed there is asked about first, and the window stays unless the answer is to discard it.
            if let Some(this) = weak.upgrade() {
                if this.asking.get() {
                    return glib::Propagation::Stop;
                }
                let unsaved = this.editing.borrow().clone();
                if unsaved.is_some_and(|unsaved| unsaved()) {
                    this.ask_discard(
                        |_| {},
                        |this| {
                            this.editing.take();
                            this.window.close();
                        },
                    );
                    return glib::Propagation::Stop;
                }
            }
            keep_alive.borrow_mut().take();
            glib::Propagation::Proceed
        });
        this.connect();
        omui::ShortcutOverlay::new(shortcut_sections).install(&this.window, true);
        omui::quit_keys(&this.window);
        let weak = Rc::downgrade(&this);
        i18n::on_change(&this.window, move || {
            if let Some(this) = weak.upgrade() {
                this.retranslate();
            }
        });
        if let Ok(store) = store_in(this.dir.clone()) {
            match store.cache() {
                Ok(cache) => *this.cache.borrow_mut() = cache,
                Err(e) => this.error(&e.to_string()),
            }
        }
        this.show_list();
        this.sync();
        let weak = Rc::downgrade(&this);
        glib::timeout_add_seconds_local(FETCH_SECS, move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.window.is_visible() && !this.window.is_suspended() {
                this.sync();
            }
            glib::ControlFlow::Continue
        });
        this
    }

    pub fn present(&self) {
        self.window.present();
        // Typing a name filters the list at once; GTK's own first focus would be the header's menu button.
        self.search.grab_focus();
    }

    fn toast(&self, msg: &str) {
        self.shell.toast(msg);
    }

    /// Shows the contact `id`, for `icloud contacts open ID`: its row chosen and in view, its card open (over the
    /// list in the narrow layout), the search cleared so that nothing hides it. While a fetch is under way it is
    /// shown again when that ends well, once: the fetch may be what brings it. An ID no contact has leaves the
    /// window as it was. Nothing moves under an open add or edit dialog.
    pub fn show_contact(self: &Rc<Self>, id: &str) {
        if self.editing.borrow().is_some() {
            return;
        }
        *self.wanted.borrow_mut() = self.syncing.get().then(|| id.to_owned());
        if self.cache.borrow().get(id).is_none() {
            return;
        }
        // The search says it changed only after a moment, so the rows are filtered again here.
        self.search.set_text("");
        self.follow_search();
        let mut row = None;
        let mut child = self.list.first_child();
        while let Some(w) = child {
            child = w.next_sibling();
            if let Ok(r) = w.downcast::<gtk::ListBoxRow>()
                && r.widget_name() == id
            {
                row = Some(r);
                break;
            }
        }
        let Some(row) = row else { return };
        // Choosing the row shows its card (`connect_row_selected`); the keyboard on it brings it into view.
        self.list.select_row(Some(&row));
        row.grab_focus();
        self.split.set_show_content(true);
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_selected(move |_, row| {
            let (Some(this), Some(row)) = (weak.upgrade(), row) else {
                return;
            };
            let id = row.widget_name().to_string();
            if *this.selected.borrow() != id {
                *this.selected.borrow_mut() = id;
                this.show_card();
            }
        });
        // Only a click (or Enter) opens the card in the narrow layout: show_list re-selects a row after every
        // fetch and write.
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.split.set_show_content(true);
            }
        });
        // The rows are built once per cache; a search only filters them.
        let weak = Rc::downgrade(self);
        self.list.set_filter_func(move |row| {
            weak.upgrade().is_none_or(|this| {
                this.visible
                    .borrow()
                    .as_ref()
                    .is_none_or(|ids| ids.contains(row.widget_name().as_str()))
            })
        });
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.follow_search();
            }
        });
        // Enter in the search box opens the first match.
        let weak = Rc::downgrade(self);
        self.search.connect_activate(move |_| {
            let Some(this) = weak.upgrade() else { return };
            if let Some(row) = this.first_visible() {
                this.list.select_row(Some(&row));
                this.split.set_show_content(true);
            }
        });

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
            this.sync();
        });
        action("new", |this| this.edit_draft(None, None));
        action("find", |this| {
            this.split.set_show_content(false);
            this.search.grab_focus();
        });
        action("edit", |this| {
            if let Some(c) = this.chosen() {
                this.edit_draft(Some(c), None);
            }
        });
        action("delete", |this| {
            if let Some(c) = this.chosen() {
                this.confirm_delete(c);
            }
        });
        action("export", |this| {
            if let Some(c) = this.chosen() {
                let name = format!("{}.vcf", file_name(&c.display_name()));
                this.export(vec![c], name);
            }
        });
        action("export-all", |this| {
            let all = this.cache.borrow().contacts.clone();
            if all.is_empty() {
                this.toast(&tr("No contacts to export"));
            } else {
                this.export(all, format!("{}.vcf", tr("Contacts")));
            }
        });
    }

    /// After a switch of language: what the window wrote from its state is written again. The widgets that hold one
    /// fixed string follow by themselves ([`i18n::bind_label`] and its kin); dialogs and toasts are made in the
    /// language of the moment.
    fn retranslate(self: &Rc<Self>) {
        main_menu_items(&self.main_menu);
        self.sidebar_title.set_title(&tr("Contacts"));
        self.no_card.set_title(&tr("No Contact Selected"));
        // The rows and the card, and the list's empty state with them.
        self.show_list();
    }

    fn chosen(&self) -> Option<Contact> {
        self.cache.borrow().get(&self.selected.borrow()).cloned()
    }

    /// Fetches every contact on a worker thread, then shows them.
    fn sync(self: &Rc<Self>) {
        if self.syncing.replace(true) {
            self.sync_queued.set(true);
            return;
        }
        let (t, dir) = (self.transport.clone(), self.dir.clone());
        let sign_in_gen = self.sign_in_gen.get();
        let weak = Rc::downgrade(self);
        background(
            move || {
                let svc = Service::new(&t, store_in(dir)?);
                Ok::<_, Error>(svc.sync()?.1)
            },
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                this.syncing.set(false);
                // What `open ID` asked for while this fetch ran: shown again if the fetch brought the contacts, and
                // forgotten if it failed, or a later fetch would move the window there unasked.
                let wanted = this.wanted.borrow_mut().take();
                match result {
                    Ok(Ok(cache)) => {
                        this.banner.hide();
                        *this.last_error.borrow_mut() = None;
                        // Most fetches change nothing: the rows stay.
                        let changed =
                            this.cache.borrow().contacts != cache.contacts || this.cache.borrow().me != cache.me;
                        *this.cache.borrow_mut() = cache;
                        if changed {
                            this.show_list();
                        }
                        if let Some(id) = wanted {
                            this.show_contact(&id);
                        }
                    }
                    Ok(Err(e)) if is_sign_in(&e) && sign_in_gen != this.sign_in_gen.get() => {}
                    Ok(Err(e)) if is_sign_in(&e) => this.banner.show(),
                    Ok(Err(e)) => this.error(&e.to_string()),
                    Err(e) => this.error(&e),
                }
                if this.sync_queued.replace(false) {
                    this.sync();
                }
            },
        );
    }

    /// Toasts an error once, not on every tick while it persists.
    fn error(&self, msg: &str) {
        if self.last_error.borrow().as_deref() != Some(msg) {
            self.toast(msg);
            *self.last_error.borrow_mut() = Some(msg.to_owned());
        }
    }

    /// Runs one write on a worker thread; shows the cache afterwards (the write updated it) and calls `done`, or
    /// shows the error and calls `failed`, which gives back what the user typed.
    fn write<T: Send + 'static>(
        self: &Rc<Self>,
        f: impl FnOnce(&Service) -> Result<T> + Send + 'static,
        done: impl FnOnce(&Rc<Self>, T) + 'static,
        failed: impl FnOnce(&Rc<Self>) + 'static,
    ) {
        let (t, dir) = (self.transport.clone(), self.dir.clone());
        let weak = Rc::downgrade(self);
        background(
            move || {
                let svc = Service::new(&t, store_in(dir)?);
                let out = f(&svc)?;
                // The write happened: a cache that can't be read is shown as a warning, not as a failed write.
                Ok::<_, Error>((out, svc.cache().map_err(|e| e.to_string())))
            },
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                let problem = match result {
                    Ok(Ok((out, cache))) => {
                        match cache {
                            Ok(cache) => *this.cache.borrow_mut() = cache,
                            Err(e) => this.toast(&tr!("Saved in iCloud; cannot read the local cache: {}", e)),
                        }
                        done(&this, out);
                        this.show_list();
                        return;
                    }
                    Ok(Err(e)) if is_sign_in(&e) => {
                        this.banner.show();
                        None
                    }
                    Ok(Err(e)) => Some(e.to_string()),
                    Err(e) => Some(e),
                };
                if let Some(problem) = problem {
                    this.toast(&problem);
                }
                failed(&this);
            },
        );
    }

    fn confirm_delete(self: &Rc<Self>, c: Contact) {
        let name = c.display_name();
        let shown = name.clone();
        let weak = Rc::downgrade(self);
        confirm_destructive(
            &self.window,
            move |dialog| {
                dialog.set_heading(&tr!("Delete {}?", shown));
                dialog.set_body(&tr(
                    "The contact is deleted from iCloud on all your devices. iCloud keeps no Recently Deleted for contacts.",
                ));
                dialog.set_response_label("confirm", &tr("_Delete"));
            },
            move || {
                let Some(this) = weak.upgrade() else { return };
                this.write(
                    move |svc| svc.delete(&c),
                    move |this, warning| {
                        this.selected.borrow_mut().clear();
                        this.split.set_show_content(false);
                        this.toast(&warning.unwrap_or_else(|| tr!("Deleted {}", name)));
                    },
                    |_| {},
                );
            },
        );
    }

    /// Saves `contacts` as one vCard file where the desktop's file dialog says, `name` the name it suggests.
    fn export(self: &Rc<Self>, contacts: Vec<Contact>, name: String) {
        let options = omui::PickOptions {
            name: Some(name),
            filters: vec![omui::FileFilter::new(&tr("vCard"), &["*.vcf"]).mime_types(&["text/vcard"])],
            accept_label: Some(tr("_Export")),
            ..omui::PickOptions::new(&tr("Export as vCard"))
        };
        let weak = Rc::downgrade(self);
        self.picker.save(
            options,
            Box::new(move |picked| {
                let Some(this) = weak.upgrade() else { return };
                let path = match picked {
                    Ok(mut files) if !files.is_empty() => files.remove(0),
                    Ok(_) | Err(omui::PickError::Cancelled) => return,
                    Err(failed) => {
                        if let Some(detail) = failed.detail() {
                            eprintln!("icloud-contacts: file chooser: {failed} ({detail})");
                        }
                        return this.toast(&failed.to_string());
                    }
                };
                let count = contacts.len();
                let weak = Rc::downgrade(&this);
                background(
                    move || {
                        let text: String = contacts.iter().map(vcard::card).collect();
                        // In one step: a write that fails leaves a file already there whole.
                        icloud_contacts::cli::write_replacing(&path, text.as_bytes())
                            .map(|()| path)
                            .map_err(|e| e.to_string())
                    },
                    move |result| {
                        let Some(this) = weak.upgrade() else { return };
                        match result {
                            Ok(Ok(path)) => this.toast(&trn!(
                                "Exported {n} contacts to {}",
                                count,
                                path.file_name().unwrap_or_default().to_string_lossy()
                            )),
                            Ok(Err(e)) | Err(e) => this.toast(&tr!("Cannot export: {}", e)),
                        }
                    },
                );
            }),
        );
    }

    /// Asks before typed work is lost. Only Discard loses it: Keep Editing, Escape and Enter all run `keep`.
    fn ask_discard(self: &Rc<Self>, keep: impl FnOnce(&Rc<Self>) + 'static, discard: impl FnOnce(&Rc<Self>) + 'static) {
        self.asking.set(true);
        let dialog = omui::Dialog::new(Some(""), Some(""));
        dialog.set_heading_translated("Discard your changes?");
        dialog.set_body_translated("What you typed for this contact is not saved.");
        dialog.add_response("keep", "");
        dialog.add_response("discard", "");
        dialog.set_response_translated("keep", "_Keep Editing");
        dialog.set_response_translated("discard", "_Discard");
        dialog.set_response_appearance("discard", omui::Appearance::Destructive);
        dialog.set_default_response("keep");
        dialog.set_close_response("keep");
        let weak = Rc::downgrade(self);
        let answers = Cell::new(Some((keep, discard)));
        dialog.connect_response(move |_, id| {
            let (Some(this), Some((keep, discard))) = (weak.upgrade(), answers.take()) else {
                return;
            };
            this.asking.set(false);
            if id == "discard" {
                discard(&this);
            } else {
                keep(&this);
            }
        });
        dialog.present(&self.window);
    }

    /// The add (`contact` `None`) or edit dialog, filled from the contact's values, or from `typed`: what was typed
    /// before a save that failed, or before a Cancel that was taken back.
    fn edit_draft(self: &Rc<Self>, contact: Option<Contact>, typed_before: Option<Typed>) {
        let before = contact.as_ref().map(Draft::of).unwrap_or_default();
        let was_company = contact.as_ref().is_some_and(Contact::is_company);
        let (draft, company) = typed_before.unwrap_or_else(|| (before.clone(), was_company));
        let dialog = omui::Dialog::new(Some(""), None);
        if contact.is_some() {
            dialog.set_heading_translated("Edit Contact");
        } else {
            dialog.set_heading_translated("New Contact");
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let group = |rows: &[&omui::Row]| {
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["boxed-list"])
                .build();
            for r in rows {
                list.append(&r.widget);
            }
            body.append(&list);
            list
        };
        let scalars: Vec<(Field, (omui::Row, gtk::Entry))> = SCALARS
            .iter()
            .map(|(f, _)| (*f, omui::entry_row(&field_title(*f), draft.scalar(*f))))
            .collect();
        let (company_row, company_switch) = omui::switch_row(&tr("Show as Company"), "", company);
        let mut first: Vec<&omui::Row> = scalars[..3].iter().map(|(_, (r, _))| r).collect();
        first.push(&company_row);
        group(&first);
        group(&scalars[3..].iter().map(|(_, (r, _))| r).collect::<Vec<_>>());
        let scalars: Vec<(Field, gtk::Entry)> = scalars.into_iter().map(|(f, (_, e))| (f, e)).collect();
        // Return in a one-line field saves, as it does in a form
        for (_, e) in &scalars {
            e.set_activates_default(true);
        }
        // One row per value, titled by its label, and an empty one to add.
        let mut multis: Vec<(Multi, Vec<ValueRow>)> = Vec::new();
        for (m, add_title) in [
            (Multi::Phone, tr("Add phone (work=+1 555 0100)")),
            (Multi::Email, tr("Add email")),
            (Multi::Url, tr("Add URL")),
        ] {
            let mut rows: Vec<(Option<Row>, (omui::Row, gtk::Entry))> = draft
                .values(m)
                .iter()
                .map(|r| (Some(r.clone()), omui::entry_row(&label_title(&r.label), &r.value)))
                .collect();
            rows.push((None, omui::entry_row(&add_title, "")));
            group(&rows.iter().map(|(_, (r, _))| r).collect::<Vec<_>>());
            for (_, (_, e)) in &rows {
                e.set_activates_default(true);
            }
            multis.push((m, rows.into_iter().map(|(shown, (_, e))| (shown, e)).collect()));
        }
        // Each address a group of its parts, and an empty one to add: its label is a field of its own.
        let mut addresses: Vec<AddressRows> = Vec::new();
        let new_address = Address {
            label: "HOME".into(),
            ..Address::default()
        };
        for (was, shown_label) in draft
            .addresses
            .iter()
            .filter(|a| !draft::is_blank(a))
            .map(|a| (Some(a.clone()), model::label_display(&a.label)))
            .chain([(None, String::new())])
        {
            let a = was.clone().unwrap_or_else(|| new_address.clone());
            let label = omui::entry_row(
                &if was.is_some() {
                    tr("Address label")
                } else {
                    tr("New address label (home)")
                },
                &shown_label,
            );
            let parts = [
                (tr("Street"), &a.street),
                (tr("City"), &a.city),
                (tr("State"), &a.state),
                (tr("Postal code"), &a.postal_code),
                (tr("Country"), &a.country),
            ]
            .map(|(title, text)| omui::entry_row(&title, text));
            let mut rows = vec![&label.0];
            rows.extend(parts.iter().map(|(r, _)| r));
            // Named, so that a screen reader (and a QA script) tells the address being added from those there.
            let list = group(&rows);
            let what = if was.is_some() {
                tr("Address")
            } else {
                tr("New address")
            };
            list.update_property(&[gtk::accessible::Property::Label(&what)]);
            let parts = parts.map(|(_, e)| e);
            for e in parts.iter().chain([&label.1]) {
                e.set_activates_default(true);
            }
            addresses.push(AddressRows {
                was,
                stored_label: a.label,
                shown_label,
                label: label.1,
                parts,
            });
        }
        let notes = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(8)
            .right_margin(8)
            .build();
        notes.update_property(&[gtk::accessible::Property::Label(&tr("Notes"))]);
        notes.buffer().set_text(&draft.notes);
        body.append(
            &gtk::Frame::builder()
                .child(
                    &gtk::ScrolledWindow::builder()
                        .child(&notes)
                        .min_content_height(70)
                        .build(),
                )
                .build(),
        );
        let problem = gtk::Label::builder()
            .css_classes(["error", "caption"])
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .build();
        // The fields scroll; what is wrong with them stays under them, over the Save it holds back.
        let fields = gtk::ScrolledWindow::builder()
            .child(&body)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(520)
            .accessible_role(gtk::AccessibleRole::Form)
            .build();
        fields.update_property(&[gtk::accessible::Property::Label(&tr("Fields"))]);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.append(&fields);
        content.append(&problem);
        dialog.set_extra_child(Some(content.upcast_ref()));
        dialog.add_response("cancel", "");
        dialog.add_response("save", "");
        dialog.set_response_translated("cancel", "_Cancel");
        dialog.set_response_translated("save", "_Save");
        dialog.set_response_appearance("save", omui::Appearance::Suggested);
        dialog.set_default_response("save");
        dialog.set_close_response("cancel");

        let scalars = Rc::new(scalars);
        let multis = Rc::new(multis);
        let addresses = Rc::new(addresses);
        let read = Rc::new({
            let (scalars, multis, addresses, notes, company_switch) = (
                scalars.clone(),
                multis.clone(),
                addresses.clone(),
                notes.clone(),
                company_switch.clone(),
            );
            let middle_name = before.middle_name;
            move || -> Typed {
                let buffer = notes.buffer();
                let draft = Draft {
                    scalars: scalars.iter().map(|(f, r)| (*f, r.text().to_string())).collect(),
                    multis: multis
                        .iter()
                        .map(|(m, rows)| {
                            let values = rows
                                .iter()
                                .map(|(shown, r)| {
                                    let (label, value) = typed(*m, shown.as_ref().map(|s| s.label.as_str()), &r.text());
                                    Row {
                                        origin: shown.as_ref().and_then(|s| s.origin),
                                        label,
                                        value,
                                    }
                                })
                                .filter(|r| !r.value.is_empty())
                                .collect();
                            (*m, values)
                        })
                        .collect(),
                    notes: buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string(),
                    addresses: addresses.iter().map(AddressRows::read).collect(),
                    middle_name,
                };
                (draft, company_switch.is_active())
            }
        });
        // Every change the dialog would save.
        let changes_of = {
            let before = before.clone();
            move |(typed, company): &Typed| -> Vec<Change> {
                let mut out = typed.changes(&before);
                if *company != was_company {
                    out.push(Change::Company(*company));
                }
                out
            }
        };
        // Save is enabled only while the draft is valid, so a mistake never closes the dialog and loses the edits.
        // Weak: the dialog owns the entries this is connected to.
        let validate = Rc::new({
            let (dialog, problem, read, before) = (dialog.downgrade(), problem.clone(), read.clone(), before.clone());
            move || {
                let Some(dialog) = dialog.upgrade() else { return };
                let text = read().0.problem(&before).map(|p| problem_text(&p));
                problem.set_visible(text.is_some());
                problem.set_label(text.as_deref().unwrap_or(""));
                dialog.set_response_enabled("save", text.is_none());
            }
        });
        for (_, r) in scalars.iter() {
            let validate = validate.clone();
            r.connect_changed(move |_| validate());
        }
        for (_, rows) in multis.iter() {
            for (_, r) in rows {
                let validate = validate.clone();
                r.connect_changed(move |_| validate());
            }
        }
        // Now, and after a switch of language, so what holds Save back is said in the new one.
        dialog.bind({
            let validate = validate.clone();
            move |_| validate()
        });

        // Unsaved is what saving would change, not whether a key was pressed: an edit typed and undone, or typed
        // back to what the contact has, is no work to ask about.
        *self.editing.borrow_mut() = Some(Rc::new({
            let (read, changes_of) = (read.clone(), changes_of.clone());
            move || !changes_of(&read()).is_empty()
        }));
        let weak = Rc::downgrade(self);
        dialog.connect_response(move |_, id| {
            let Some(this) = weak.upgrade() else { return };
            let typed = read();
            let changes = changes_of(&typed);
            let company = typed.1;
            let retry = {
                let contact = contact.clone();
                move |this: &Rc<Window>| this.edit_draft(contact, Some(typed))
            };
            if id != "save" {
                // Cancel and Escape close the dialog. With work in it they ask first, and anything but Discard
                // opens it again as it was; until then the window still counts the work as unsaved.
                if changes.is_empty() {
                    this.editing.take();
                } else {
                    this.ask_discard(retry, |this| {
                        this.editing.take();
                    });
                }
                return;
            }
            this.editing.take();
            match contact.clone() {
                None => {
                    // A new card has nothing to remove, and shows by its company from the start.
                    let changes: Vec<Change> = changes
                        .into_iter()
                        .filter(|c| !matches!(c, Change::Company(_)))
                        .collect();
                    this.write(
                        move |svc| svc.add(&changes, company),
                        move |this, saved| {
                            *this.selected.borrow_mut() = saved.value.id().to_owned();
                            this.toast(
                                &saved
                                    .warning
                                    .unwrap_or_else(|| tr!("Added {}", saved.value.display_name())),
                            );
                        },
                        retry,
                    )
                }
                Some(_) if changes.is_empty() => {}
                Some(c) => this.write(
                    move |svc| svc.update(&c, &changes),
                    |this, saved| {
                        if let Some(w) = saved.warning {
                            this.toast(&w);
                        }
                    },
                    retry,
                ),
            }
        });
        dialog.present(&self.window);
    }

    /// Rebuilds the sidebar from the cache (keeping the selection), then the card.
    fn show_list(self: &Rc<Self>) {
        let cache = self.cache.borrow();
        let selected = self.selected.borrow().clone();
        // The rows one by one: `remove_all` takes the list's placeholder with them.
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        for c in &cache.contacts {
            let row = contact_row(c, cache.is_me(c));
            self.list.append(&row);
            if c.id() == selected {
                self.list.select_row(Some(&row));
            }
        }
        let n = cache.contacts.len();
        drop(cache);
        self.sidebar_title
            .set_subtitle(&if n == 0 { String::new() } else { trn!("{n} contacts", n) });
        self.follow_search();
        self.show_card();
    }

    /// Filters the rows by the search text. In the wide layout a contact is always shown, as Contacts does: the
    /// first match when the chosen one is filtered out.
    fn follow_search(self: &Rc<Self>) {
        let query = self.search.text();
        *self.visible.borrow_mut() = (!query.trim().is_empty()).then(|| {
            let parsed = icloud_contacts::model::ContactQuery::new(&query);
            let cache = self.cache.borrow();
            cache
                .contacts
                .iter()
                .filter(|c| parsed.matches(c))
                .map(|c| c.id().to_owned())
                .collect()
        });
        self.list.invalidate_filter();
        // A search that finds nobody is not an account without contacts.
        self.list_empty.set_title(&if query.trim().is_empty() {
            tr("No Contacts")
        } else {
            tr("No Results")
        });
        let shown = self.list.selected_row().is_some_and(|r| r.is_child_visible());
        if !shown && !self.split.is_collapsed() {
            let first = self.first_visible();
            *self.selected.borrow_mut() = first.as_ref().map(|r| r.widget_name().to_string()).unwrap_or_default();
            self.list.select_row(first.as_ref());
            self.show_card();
        }
    }

    fn first_visible(&self) -> Option<gtk::ListBoxRow> {
        let mut child = self.list.first_child();
        while let Some(w) = child {
            child = w.next_sibling();
            if let Ok(r) = w.downcast::<gtk::ListBoxRow>()
                && r.is_child_visible()
            {
                return Some(r);
            }
        }
        None
    }

    fn show_card(self: &Rc<Self>) {
        let chosen = self.chosen();
        for button in [&self.edit_button, &self.delete_button, &self.export_button] {
            button.set_sensitive(chosen.is_some());
        }
        let Some(c) = chosen else {
            self.card_stack.set_visible_child_name("empty");
            return;
        };
        let me = self.cache.borrow().is_me(&c);
        self.card_stack.set_visible_child_name("card");
        omui::clear(&self.card);
        let name = c.display_name();
        let avatar = omui::avatar(96, &name);
        avatar.set_margin_top(12);
        self.card.append(&avatar);
        self.card.append(
            &gtk::Label::builder()
                .label(&name)
                .css_classes(["title-1"])
                .wrap(true)
                .justify(gtk::Justification::Center)
                .selectable(true)
                .build(),
        );
        let job = c.work(" · ");
        let nickname = c.field(Field::Nickname);
        let mine = if me { tr("My Card") } else { String::new() };
        for line in [job.as_str(), nickname, mine.as_str()] {
            if !line.is_empty() {
                self.card.append(
                    &gtk::Label::builder()
                        .label(line)
                        .css_classes(["dim-label"])
                        .wrap(true)
                        .justify(gtk::Justification::Center)
                        .selectable(true)
                        .build(),
                );
            }
        }
        let group = |rows: Vec<omui::Row>| {
            if rows.is_empty() {
                return;
            }
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["boxed-list"])
                .margin_top(6)
                .build();
            for r in rows {
                list.append(&r.widget);
            }
            self.card.append(&list);
        };
        let action = |m: Multi, v: &str| match m {
            Multi::Phone => Action::Copy,
            Multi::Email => {
                let mut enc = String::with_capacity(v.len());
                for b in v.bytes() {
                    if b.is_ascii_alphanumeric() || b"._+-@".contains(&b) {
                        enc.push(b as char);
                    } else {
                        enc.push_str(&format!("%{b:02X}"));
                    }
                }
                Action::Open(format!("mailto:{enc}"))
            }
            Multi::Url => {
                let lower = v.to_ascii_lowercase();
                if lower.starts_with("http://") || lower.starts_with("https://") {
                    Action::Open(v.to_owned())
                } else if v.contains("://") {
                    Action::Copy
                } else {
                    Action::Open(format!("https://{v}"))
                }
            }
        };
        for m in [Multi::Phone, Multi::Email, Multi::Url] {
            let rows = c
                .values(m)
                .into_iter()
                .map(|l| self.value_row(&label_title(&l.label), &l.value, action(m, &l.value)))
                .collect();
            group(rows);
        }
        let addresses = c
            .addresses()
            .into_iter()
            .map(|a| {
                let city = [a.postal_code.as_str(), a.city.as_str(), a.state.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                let text = [a.street.clone(), city, a.country.clone()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                self.value_row(&label_title(&a.label), &text, Action::Copy)
            })
            .collect();
        group(addresses);
        let birthday = c.field(Field::Birthday);
        if !birthday.is_empty() {
            // Shown as the language writes a date; a copy is the date as it is stored, which any app reads.
            group(vec![self.value_row_showing(
                &tr("birthday"),
                &birthday_text(birthday),
                &model::birthday_display(birthday),
                Action::Copy,
            )]);
        }
        let notes = c.field(Field::Notes);
        if !notes.is_empty() {
            group(vec![self.value_row(&tr("notes"), notes, Action::Copy)]);
        }
    }

    /// A row showing `value` under `label`; a click copies or opens it.
    fn value_row(self: &Rc<Self>, label: &str, value: &str, action: Action) -> omui::Row {
        self.value_row_showing(label, value, value, action)
    }

    /// A row showing `shown` under `label`, whose click copies `value` (or opens it).
    fn value_row_showing(self: &Rc<Self>, label: &str, shown: &str, value: &str, action: Action) -> omui::Row {
        let row = omui::Row::new(label, shown).property();
        row.set_subtitle_selectable(true);
        let (icon, tip) = match &action {
            Action::Copy => (name::COPY, tr("Copy")),
            Action::Open(_) => (name::EXTERNAL_LINK, tr("Open")),
        };
        let hint = omui::icon(icon);
        hint.set_tooltip_text(Some(&tip));
        row.add_suffix(&hint);
        let weak = Rc::downgrade(self);
        let value = value.to_owned();
        row.connect_activated(move || {
            let Some(this) = weak.upgrade() else { return };
            match &action {
                Action::Copy => {
                    this.window.clipboard().set_text(&value);
                    this.toast(&tr("Copied"));
                }
                Action::Open(uri) => {
                    let weak = Rc::downgrade(&this);
                    gtk::UriLauncher::new(uri).launch(Some(&this.window), gio::Cancellable::NONE, move |r| {
                        if let (Err(e), Some(this)) = (r, weak.upgrade()) {
                            this.toast(&tr!("Cannot open it: {}", e));
                        }
                    });
                }
            }
        });
        row
    }
}

enum Action {
    Copy,
    Open(String),
}

/// A row of the dialog for one phone, email or URL: the draft's row it shows (its label and the stored value it
/// came from), or `None` for the row that adds one, and the field typed in.
type ValueRow = (Option<Row>, gtk::Entry);

/// The dialog's rows of one street address.
struct AddressRows {
    /// The address the rows were filled with; `None` for the rows that add one.
    was: Option<Address>,
    /// The label it is stored under (a new one's: home), and as its field showed it.
    stored_label: String,
    shown_label: String,
    label: gtk::Entry,
    /// Street, city, state, postal code, country.
    parts: [gtk::Entry; 5],
}

impl AddressRows {
    fn read(&self) -> Address {
        let label = draft::typed_label(&self.stored_label, &self.shown_label, &self.label.text(), "HOME");
        let parts = self.parts.each_ref().map(|e| e.text());
        draft::typed_address(self.was.as_ref(), label, parts.each_ref().map(|p| p.as_str()))
    }
}

/// The iCloud web session is gone: the window shows its sign-in banner.
fn is_sign_in(e: &Error) -> bool {
    matches!(
        e,
        Error::Session(icloud_session::Error::SignInRequired | icloud_session::Error::Http { status: 401 | 421, .. })
    )
}

fn store_in(dir: Option<PathBuf>) -> Result<Store> {
    dir.map(Store::new)
        .ok_or_else(|| Error::Other(tr("no data directory ($HOME is not set)")))
}

/// A name as a file name: what a file system or a shell reads in it left out.
fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_start_matches('.').trim();
    if clean.is_empty() {
        tr("Contact")
    } else {
        clean.to_owned()
    }
}

/// A sidebar row: the avatar, the name, and under it the company or "My Card".
fn contact_row(c: &Contact, me: bool) -> gtk::ListBoxRow {
    let name = c.display_name();
    let b = gtk::Box::builder().spacing(10).margin_top(4).margin_bottom(4).build();
    b.append(&omui::avatar(32, &name));
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_valign(gtk::Align::Center);
    text.append(
        &gtk::Label::builder()
            .label(&name)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build(),
    );
    let sub = if me {
        tr("My Card")
    } else if c.is_company() {
        String::new()
    } else {
        c.field(Field::Company).to_owned()
    };
    if !sub.is_empty() {
        text.append(
            &gtk::Label::builder()
                .label(&sub)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }
    b.append(&text);
    let row = gtk::ListBoxRow::builder().child(&b).build();
    // A screen reader would otherwise read the avatar's initials first.
    let spoken = if sub.is_empty() { name } else { tr!("{}, {}", name, sub) };
    row.update_property(&[gtk::accessible::Property::Label(&spoken)]);
    row.set_widget_name(c.id());
    row
}

fn build(app: &gtk::Application, banner: SignInBanner) -> Window {
    // Sidebar: search and the contacts.
    let search = gtk::SearchEntry::builder()
        .margin_start(8)
        .margin_end(8)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    i18n::bind(&search, |search| {
        search.set_placeholder_text(Some(&tr("Search (Ctrl+F)")));
    });
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .activate_on_single_click(true)
        .build();
    let list_empty = omui::EmptyState::new(Some(name::USER), &tr("No Contacts"), None).compact();
    list.set_placeholder(Some(&list_empty.widget));
    let sidebar_title = omui::Title::new(&tr("Contacts"), "");
    let sidebar_header = omui::header(Some(sidebar_title.widget.upcast_ref()));
    // Refresh (Ctrl+R) and Export All in one menu: with two buttons the sidebar still has room to say "Contacts".
    // Its items are written by `main_menu_items`, again in a new language.
    let main_menu = gio::Menu::new();
    main_menu_items(&main_menu);
    let main_button = omui::icon_menu_button(name::MENU, "", &main_menu);
    i18n::bind_tooltip(&main_button, "Main Menu");
    sidebar_header.pack_start(&main_button);
    let new = omui::icon_button(name::ADD, "");
    i18n::bind_tooltip(&new, "New Contact (Ctrl+N)");
    new.set_action_name(Some("win.new"));
    sidebar_header.pack_end(&new);
    let sidebar_body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["sidebar"])
        .vexpand(true)
        .build();
    sidebar_body.append(&search);
    sidebar_body.append(&gtk::ScrolledWindow::builder().child(&list).vexpand(true).build());
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar.append(&sidebar_header);
    sidebar.append(&sidebar_body);

    // Content: the chosen card, with a way back to the list when the two do not fit side by side.
    let back = omui::icon_button(name::BACK, "");
    i18n::bind_tooltip(&back, "Contacts");
    let edit_button = omui::icon_button(name::EDIT, "");
    i18n::bind_tooltip(&edit_button, "Edit (Ctrl+E)");
    edit_button.set_action_name(Some("win.edit"));
    let export_button = omui::icon_button(name::DOWNLOAD, "");
    i18n::bind_tooltip(&export_button, "Export as vCard…");
    export_button.set_action_name(Some("win.export"));
    let delete_button = omui::icon_button(name::DELETE, "");
    i18n::bind_tooltip(&delete_button, "Delete");
    delete_button.set_action_name(Some("win.delete"));
    let content_header = omui::header_without_title();
    content_header.pack_start(&back);
    content_header.pack_end(&delete_button);
    content_header.pack_end(&export_button);
    content_header.pack_end(&edit_button);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let clamp = omui::clamp(&card, 560);
    clamp.set_margin_top(12);
    clamp.set_margin_bottom(24);
    clamp.set_margin_start(12);
    clamp.set_margin_end(12);
    let card_stack = gtk::Stack::new();
    card_stack.add_named(
        &gtk::ScrolledWindow::builder()
            .child(&clamp)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build(),
        Some("card"),
    );
    let no_card = omui::EmptyState::new(Some(name::USER), &tr("No Contact Selected"), None);
    card_stack.add_named(&no_card.widget, Some("empty"));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&content_header);
    content.append(&card_stack);

    let split = omui::Split::new(&sidebar, &content, (240, 320), Some(600));
    back.set_visible(false);
    split.connect_changed({
        let back = back.downgrade();
        move |split| {
            if let Some(back) = back.upgrade() {
                back.set_visible(split.is_collapsed());
            }
        }
    });
    back.connect_clicked({
        let split = split.downgrade();
        move |_| {
            if let Some(split) = split.upgrade() {
                split.set_show_content(false);
            }
        }
    });
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&banner.widget);
    split.widget.set_vexpand(true);
    body.append(&split.widget);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .icon_name(super::NAME)
        .default_width(900)
        .default_height(640)
        .width_request(360)
        .height_request(320)
        .build();
    // The header bars are the panes' own, in the content.
    omui::claim_titlebar(&window);
    i18n::bind(&window, |window| window.set_title(Some(&tr("Contacts"))));
    let shell = omui::Shell::new(&window, &body);

    Window {
        window,
        shell,
        banner,
        search,
        list,
        list_empty,
        sidebar_title,
        card,
        card_stack,
        split,
        edit_button,
        delete_button,
        export_button,
        main_menu,
        no_card,
        transport: Arc::default(),
        dir: Store::default_dir(),
        picker: Rc::new(omui::PortalFilePicker::new()),
        cache: RefCell::default(),
        selected: RefCell::default(),
        wanted: RefCell::default(),
        visible: RefCell::default(),
        syncing: Cell::new(false),
        sync_queued: Cell::new(false),
        sign_in_gen: Cell::new(0),
        last_error: RefCell::default(),
        editing: RefCell::default(),
        asking: Cell::new(false),
    }
}

/// The sidebar menu's items, in the language of the moment.
fn main_menu_items(menu: &gio::Menu) {
    menu.remove_all();
    menu.append(Some(&tr("Refresh")), Some("win.refresh"));
    menu.append(Some(&tr("Export All as vCard…")), Some("win.export-all"));
    icloud_app_ui::append_version(menu);
}

/// Every shortcut, for the overlay; README.md's Keyboard table lists the same.
fn shortcut_sections() -> Vec<omui::ShortcutSection> {
    vec![
        omui::ShortcutSection::new(
            &tr("Contacts"),
            &[
                ("Ctrl+N", &tr("New contact")),
                ("Ctrl+E", &tr("Edit the chosen contact")),
                ("Ctrl+F", &tr("Search")),
                ("Enter", &tr("In the search, open the first match")),
            ],
        )
        .alternatives(&["Up", "Down"], &tr("The contact above or below in the list"))
        .alternatives(&["Ctrl+R", "F5"], &tr("Fetch the contacts now"))
        .alternatives(
            &["Escape", "Alt+Left"],
            &tr("In a narrow window, back from a contact to the list"),
        ),
        omui::ShortcutSection::new(&tr("Window"), &[])
            .alternatives(&["F1", "Ctrl+?"], &tr("Show or hide the shortcuts"))
            .alternatives(&["Ctrl+W", "Ctrl+Q"], &tr("Close the window")),
        omui::ShortcutSection::new(
            &tr("Dialogs"),
            &[
                ("Enter", &tr("Save, or the dialog's default answer")),
                ("Escape", &tr("Cancel; with something typed, it asks first")),
                ("Alt+S", &tr("Save")),
                ("Alt+C", &tr("Cancel")),
            ],
        )
        .alternatives(&["Ctrl+Z", "Ctrl+Shift+Z"], &tr("Undo and redo in a field")),
    ]
}

/// The edit dialog's title for one of its single-line fields.
fn field_title(field: Field) -> String {
    match field {
        Field::First => tr("First name"),
        Field::Last => tr("Last name"),
        Field::Company => tr("Company"),
        Field::JobTitle => tr("Job title"),
        Field::Nickname => tr("Nickname"),
        Field::Birthday => tr("Birthday (1990-05-01, or 05-01)"),
        // Not among the dialog's fields (`SCALARS`); named as the library names it.
        other => SCALARS
            .iter()
            .find(|(f, _)| *f == other)
            .map(|(_, title)| i18n::translate(title))
            .unwrap_or_default(),
    }
}

/// A phone's, email's, URL's or address's label as the window shows it: the standard ones iCloud stores in capitals
/// in the person's language, and one the person typed as they typed it.
fn label_title(label: &str) -> String {
    match label {
        "" | "OTHER" => tr("other"),
        "MOBILE" => tr("mobile"),
        "HOME" => tr("home"),
        "WORK" => tr("work"),
        "MAIN" => tr("main"),
        "PAGER" => tr("pager"),
        "HOME FAX" => tr("home fax"),
        "WORK FAX" => tr("work fax"),
        "HOMEPAGE" => tr("homepage"),
        "SCHOOL" => tr("school"),
        _ => model::label_display(label),
    }
}

/// Why Save is held back, in the person's language.
fn problem_text(problem: &Problem) -> String {
    match problem {
        Problem::Birthday(typed) => tr!("birthday \"{}\": use YYYY-MM-DD, or MM-DD without a year", typed),
        Problem::Empty(Multi::Phone) => tr("an empty phone number"),
        Problem::Empty(Multi::Email) => tr("an empty email address"),
        Problem::Empty(Multi::Url) => tr("an empty URL"),
        Problem::NotPhone(value) => tr!("\"{}\" is not a phone number", value),
        Problem::NotEmail(value) => tr!("\"{}\" is not an email address", value),
        Problem::Nameless => tr("A contact needs a name, a company, a phone number or an email."),
    }
}

/// A stored birthday (`1990-05-01`, or `1604-05-01` without a year) as the person's language writes a date: its own
/// short date, or the day and the month's name without a year. One that is not a date shows as stored.
fn birthday_text(stored: &str) -> String {
    let parts: Vec<i32> = stored.split('-').filter_map(|p| p.parse().ok()).collect();
    let [year, month, day] = parts[..] else {
        return model::birthday_display(stored);
    };
    match glib::DateTime::from_local(year, month, day, 0, 0, 0.0) {
        Ok(date) if year == 1604 => i18n::format_day_month(&date),
        Ok(date) => i18n::format_date(&date),
        Err(_) => model::birthday_display(stored),
    }
}

/// Asks before something that cannot be taken back, as [`omui::confirm`] does with a destructive action (Enter and
/// Escape cancel), for a heading with a name in it, which `confirm`'s English-in, translated-out text cannot be:
/// `text` writes the heading, the body and the `confirm` button's label now and after each switch of language.
fn confirm_destructive(
    parent: &impl IsA<gtk::Widget>,
    text: impl Fn(&omui::Dialog) + 'static,
    yes: impl FnOnce() + 'static,
) {
    let dialog = omui::Dialog::new(Some(""), Some(""));
    dialog.add_response("cancel", "");
    dialog.add_response("confirm", "");
    dialog.set_response_translated("cancel", "_Cancel");
    dialog.bind(text);
    dialog.set_response_appearance("confirm", omui::Appearance::Destructive);
    dialog.set_default_response("cancel");
    dialog.set_close_response("cancel");
    let yes = Cell::new(Some(yes));
    dialog.connect_response(move |_, id| {
        if id == "confirm"
            && let Some(yes) = yes.take()
        {
            yes();
        }
    });
    dialog.present(parent);
}
