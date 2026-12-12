//! Writing: a window of its own for each message, as Cloudmail 0.9.0's composer (`crates/cloudmail-gtk/src/ui/
//! compose.rs`): From, To, Cc and Subject, the text, files attached from the file chooser or dropped on the window,
//! Ctrl+Enter to send and Escape to close. A draft is iCloud Mail's own, in Drafts, where its other apps see it:
//! Save Draft puts it there (or changes the one this window opened), Discard takes it out, and nothing of a draft is
//! kept on this computer. Closing a window with something written in it asks first.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use icloud_mail::service::Mail;
use icloud_mail::text::{human_size, split_addresses};
use icloud_mail::types::{Address, Attachment, Draft, DraftEdit, OutgoingAttachment, SendRequest};
use omui::{background, i18n, icons, tr};

use crate::window::{Done, Window, failure};

/// What a composer starts from.
#[derive(Default)]
pub struct Seed {
    /// The address it is from, when not the account's usual one: a reply's, from the address it was sent to.
    pub from: Option<String>,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub body: String,
    /// A reply's: the message it answers.
    pub reply_to_message_id: Option<String>,
    /// Files to send: a forward's.
    pub attachments: Vec<OutgoingAttachment>,
    /// The draft of Drafts it is: Send sends that draft, Save Draft changes it and Discard deletes it.
    pub draft: Option<Draft>,
    /// What the window is called.
    pub kind: Kind,
}

/// What is being written, which names the window.
#[derive(Clone, Copy, Default)]
pub enum Kind {
    #[default]
    New,
    Reply,
    Forward,
    Draft,
}

impl Kind {
    fn title(self) -> String {
        match self {
            Kind::New => tr("New Message"),
            Kind::Reply => tr("Reply"),
            Kind::Forward => tr("Forward"),
            Kind::Draft => tr("Draft"),
        }
    }
}

struct Compose {
    window: gtk::Window,
    main: Weak<Window>,
    mail: Arc<Mail>,
    from: gtk::DropDown,
    /// The addresses `from` offers, in its order.
    from_emails: RefCell<Vec<String>>,
    to: gtk::Entry,
    cc: gtk::Entry,
    subject: gtk::Entry,
    body: gtk::TextView,
    error: gtk::Label,
    send: gtk::Button,
    discard: gtk::Button,
    chips: gtk::FlowBox,
    /// Files attached here.
    added: RefCell<Vec<OutgoingAttachment>>,
    /// The draft's own files still on it.
    kept: RefCell<Vec<Attachment>>,
    /// One of the draft's own files was taken off.
    unkept: Cell<bool>,
    /// From, To, Cc, Subject and the text as the window opened, to tell what was changed.
    initial: RefCell<[String; 5]>,
    reply_to_message_id: Option<String>,
    /// The draft this is in Drafts, by its id: none until it is saved there.
    remote: RefCell<Option<String>>,
    /// The conversation a reply draft belongs to, when known.
    thread_id: RefCell<Option<String>>,
    /// A send or a save is on its way: nothing else is started until it is back.
    busy: Cell<bool>,
}

/// Opens a composer over `main`.
pub fn open(main: &Rc<Window>, seed: Seed) {
    let window = gtk::Window::builder()
        .transient_for(&main.window)
        .icon_name(crate::NAME)
        .default_width((main.window.width() - 80).clamp(480, 720))
        .default_height((main.window.height() - 60).clamp(420, 640))
        .width_request(360)
        .height_request(360)
        .build();
    window.add_css_class("compose");
    let kind = seed.kind;
    i18n::bind(&window, move |w| w.set_title(Some(&kind.title())));
    let heading = Rc::new(omui::Title::new(&kind.title(), ""));
    let header = omui::header(Some(heading.widget.upcast_ref()));
    i18n::on_change(&window, move || heading.set_title(&kind.title()));
    let send = gtk::Button::builder().css_classes(["suggested-action"]).build();
    i18n::bind_label(&send, "Send");
    i18n::bind_tooltip(&send, "Send (Ctrl+Enter)");
    header.pack_end(&send);
    let attach = omui::icon_button(icons::name::ATTACH, "");
    i18n::bind_tooltip(&attach, "Attach Files");
    header.pack_start(&attach);
    let save = omui::icon_button(icons::name::SAVE, "");
    i18n::bind_tooltip(&save, "Save Draft (Ctrl+S)");
    header.pack_start(&save);
    let discard = omui::icon_button(icons::name::DELETE, "");
    i18n::bind_tooltip(&discard, "Discard Draft");
    header.pack_end(&discard);
    window.set_titlebar(Some(&header));

    let grid = gtk::Grid::builder()
        .row_spacing(8)
        .column_spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(14)
        .margin_end(14)
        .build();
    let field = |row: i32, name: &'static str, widget: &gtk::Widget| {
        // The end of the caption meets its field, whichever way the language reads.
        let label = gtk::Label::builder().xalign(1.0).css_classes(["dim-label"]).build();
        i18n::bind(&label, move |label| label.set_label(&i18n::translate(name)));
        grid.attach(&label, 0, row, 1, 1);
        // The caption is the field's name to a screen reader, and to the QA scripts.
        widget.update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
        widget.set_hexpand(true);
        grid.attach(widget, 1, row, 1, 1);
    };
    let from = gtk::DropDown::from_strings(&[]);
    let to = gtk::Entry::builder().text(&seed.to).build();
    i18n::bind(&to, |to| to.set_placeholder_text(Some(&tr("name@example.com, …"))));
    let cc = gtk::Entry::builder().text(&seed.cc).build();
    let subject = gtk::Entry::builder().text(&seed.subject).build();
    field(0, caption("From"), from.upcast_ref());
    field(1, caption("To"), to.upcast_ref());
    field(2, caption("Cc"), cc.upcast_ref());
    field(3, caption("Subject"), subject.upcast_ref());
    let chips = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .max_children_per_line(20)
        .visible(false)
        .build();
    chips.add_css_class("attachments");
    grid.attach(&chips, 0, 4, 2, 1);
    let body = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .vexpand(true)
        .hexpand(true)
        .build();
    body.update_property(&[gtk::accessible::Property::Label(&tr("Message"))]);
    body.buffer().set_text(&seed.body);
    body.buffer().place_cursor(&body.buffer().start_iter());
    let scroller = gtk::ScrolledWindow::builder()
        .child(&body)
        .vexpand(true)
        .hexpand(true)
        .build();
    grid.attach(&gtk::Frame::builder().child(&scroller).build(), 0, 5, 2, 1);
    let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let error = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .css_classes(["error"])
        .build();
    let hint = gtk::Label::builder().css_classes(["dim-label", "caption"]).build();
    i18n::bind_label(&hint, "Ctrl+Enter to send · Esc to close");
    bottom.append(&error);
    bottom.append(&hint);
    grid.attach(&bottom, 0, 6, 2, 1);
    window.set_child(Some(&grid));

    let remote = seed.draft.as_ref().map(|d| d.id.clone());
    let thread_id = seed.draft.as_ref().and_then(|d| d.thread_id.clone());
    discard.set_visible(remote.is_some());
    let from_seed = seed
        .from
        .clone()
        .or_else(|| seed.draft.as_ref().map(|d| d.from.clone()).filter(|f| !f.is_empty()));
    let c = Rc::new(Compose {
        window,
        main: Rc::downgrade(main),
        mail: main.mail.clone(),
        from,
        from_emails: RefCell::default(),
        to,
        cc,
        subject,
        body,
        error,
        send,
        discard: discard.clone(),
        chips,
        added: RefCell::new(seed.attachments),
        kept: RefCell::new(seed.draft.map(|d| d.attachments).unwrap_or_default()),
        unkept: Cell::new(false),
        initial: RefCell::default(),
        reply_to_message_id: seed.reply_to_message_id,
        remote: RefCell::new(remote),
        thread_id: RefCell::new(thread_id),
        busy: Cell::new(false),
    });
    fill_from(
        &c,
        main.identities.borrow().as_deref().unwrap_or_default(),
        from_seed.as_deref(),
    );
    *c.initial.borrow_mut() = fields(&c);
    render_chips(&c);
    i18n::on_change(&c.window, {
        let weak = Rc::downgrade(&c);
        move || {
            if let Some(c) = weak.upgrade() {
                render_chips(&c);
            }
        }
    });
    // The account's addresses, when the main window has not had them yet.
    if main.identities.borrow().is_none() {
        let (mail, weak, main_weak) = (c.mail.clone(), Rc::downgrade(&c), Rc::downgrade(main));
        background(
            move || mail.identities(),
            move |found| {
                if let Ok(Ok(ids)) = found {
                    if let Some(main) = main_weak.upgrade() {
                        *main.identities.borrow_mut() = Some(ids.clone());
                    }
                    if let Some(c) = weak.upgrade() {
                        let was = fields(&c);
                        fill_from(&c, &ids, from_seed.as_deref());
                        // Filling From is not an edit.
                        if *c.initial.borrow() == was {
                            *c.initial.borrow_mut() = fields(&c);
                        }
                    }
                }
            },
        );
    }

    // The window holds the composer; its handlers hold it weakly.
    let keep = RefCell::new(Some(c.clone()));
    c.window.connect_destroy(move |_| {
        keep.borrow_mut().take();
    });
    c.window.connect_close_request({
        let weak = Rc::downgrade(&c);
        move |_| match weak.upgrade() {
            Some(c) => {
                close(&c);
                glib::Propagation::Stop
            }
            None => glib::Propagation::Proceed,
        }
    });
    let on = |button: &gtk::Button, f: fn(&Rc<Compose>)| {
        let weak = Rc::downgrade(&c);
        button.connect_clicked(move |_| {
            if let Some(c) = weak.upgrade() {
                f(&c);
            }
        });
    };
    on(&c.send, send_message);
    on(&save, |c| save_draft(c, false));
    on(&discard, ask_discard);
    let weak = Rc::downgrade(&c);
    let picker = main.picker.clone();
    attach.connect_clicked(move |_| {
        if let Some(c) = weak.upgrade() {
            choose_files(&c, picker.as_ref());
        }
    });

    // Files dropped anywhere on the window are attached (before the text could take them as text).
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    drop.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&c);
    drop.connect_drop(
        move |_, value, _, _| match (weak.upgrade(), value.get::<gdk::FileList>()) {
            (Some(c), Ok(list)) => {
                add_files(&c, list.files().iter().filter_map(|f| f.path()).collect());
                true
            }
            _ => false,
        },
    );
    c.window.add_controller(drop);

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&c);
    keys.connect_key_pressed(move |_, key, _, mods| {
        let Some(c) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        if ctrl && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
            send_message(&c);
            return glib::Propagation::Stop;
        }
        if ctrl && matches!(key, gdk::Key::s | gdk::Key::S) {
            save_draft(&c, false);
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Escape && !omui::dialog_open(&c.window) {
            // Escape in an open drop-down (From) closes the drop-down, not the draft.
            let in_popover =
                GtkWindowExt::focus(&c.window).is_some_and(|w| w.ancestor(gtk::Popover::static_type()).is_some());
            if in_popover {
                return glib::Propagation::Proceed;
            }
            close(&c);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    c.window.add_controller(keys);
    crate::window::shortcuts(&c.window, true);
    omui::quit_keys(&c.window);

    c.window.present();
    if c.to.text().is_empty() {
        c.to.grab_focus();
    } else if c.subject.text().is_empty() {
        c.subject.grab_focus();
    } else {
        c.body.grab_focus();
    }
}

/// A field's caption, named here for the catalog test; translated where `field` binds it.
fn caption(text: &'static str) -> &'static str {
    let _ = || tr("From") + &tr("To") + &tr("Cc") + &tr("Subject");
    text
}

/// From: the account's addresses, the wanted one (a reply's, a draft's) chosen, else the usual one, the first.
fn fill_from(c: &Compose, ids: &[Address], wanted: Option<&str>) {
    let mut shown: Vec<String> = ids.iter().map(Address::formatted).collect();
    let mut emails: Vec<String> = ids.iter().map(|a| a.email.to_ascii_lowercase()).collect();
    let wanted = wanted.map(icloud_mail::text::bare_email).filter(|w| !w.is_empty());
    if let Some(w) = &wanted
        && !emails.contains(w)
    {
        shown.push(w.clone());
        emails.push(w.clone());
    }
    let list: Vec<&str> = shown.iter().map(String::as_str).collect();
    c.from.set_model(Some(&gtk::StringList::new(&list)));
    let at = wanted.and_then(|w| emails.iter().position(|e| *e == w)).unwrap_or(0);
    c.from.set_selected(at as u32);
    c.from.set_sensitive(emails.len() > 1);
    *c.from_emails.borrow_mut() = emails;
}

fn from_now(c: &Compose) -> Option<String> {
    c.from_emails.borrow().get(c.from.selected() as usize).cloned()
}

fn body_text(c: &Compose) -> String {
    let b = c.body.buffer();
    b.text(&b.start_iter(), &b.end_iter(), false).to_string()
}

fn fields(c: &Compose) -> [String; 5] {
    [
        from_now(c).unwrap_or_default(),
        c.to.text().to_string(),
        c.cc.text().to_string(),
        c.subject.text().to_string(),
        body_text(c),
    ]
}

fn is_dirty(c: &Compose) -> bool {
    let [_, to, cc, subject, body] = fields(c);
    let [_, to0, cc0, subject0, body0] = c.initial.borrow().clone();
    // A change of From alone is no writing to lose.
    (to, cc, subject, body) != (to0, cc0, subject0, body0) || !c.added.borrow().is_empty() || c.unkept.get()
}

fn request(c: &Compose) -> SendRequest {
    SendRequest {
        from: from_now(c),
        to: split_addresses(&c.to.text()),
        cc: split_addresses(&c.cc.text()),
        bcc: Vec::new(),
        subject: c.subject.text().to_string(),
        text: body_text(c),
        reply_to_message_id: c.reply_to_message_id.clone(),
        attachments: c.added.borrow().clone(),
    }
}

/// What changed of the draft in Drafts since the window opened or last saved it.
fn changes(c: &Compose) -> DraftEdit {
    let now = fields(c);
    let then = c.initial.borrow().clone();
    let changed = |i: usize| (now[i] != then[i]).then(|| now[i].clone());
    DraftEdit {
        from: changed(0),
        to: changed(1).map(|t| split_addresses(&t)),
        cc: changed(2).map(|t| split_addresses(&t)),
        bcc: None,
        subject: changed(3),
        text: changed(4),
        keep: c
            .unkept
            .get()
            .then(|| c.kept.borrow().iter().map(|a| a.id.clone()).collect()),
        add: c.added.borrow().clone(),
    }
}

/// Puts the window into a state of waiting for a send or a save, or out of it.
fn set_busy(c: &Compose, busy: bool) {
    c.busy.set(busy);
    c.send.set_sensitive(!busy);
    if let Some(grid) = c.window.child() {
        grid.set_sensitive(!busy);
    }
}

fn say(c: &Compose, error: &str) {
    c.error.set_label(error);
}

fn send_message(c: &Rc<Compose>) {
    if c.busy.get() {
        return;
    }
    let req = request(c);
    if req.to.is_empty() && req.cc.is_empty() && req.bcc.is_empty() {
        say(c, &tr("Add someone to send it to."));
        c.to.grab_focus();
        return;
    }
    if req.subject.trim().is_empty()
        && req.text.trim().is_empty()
        && req.attachments.is_empty()
        && c.kept.borrow().is_empty()
    {
        say(c, &tr("There is nothing to send."));
        return;
    }
    let remote = c.remote.borrow().clone();
    let edit = changes(c);
    let mail = c.mail.clone();
    set_busy(c, true);
    say(c, "");
    let weak = Rc::downgrade(c);
    // The message goes from here whatever the window does: closed while it is on its way, the window is only put
    // away, and comes back if it fails (the application is held until it is done).
    background(
        move || match remote {
            Some(id) => {
                if edit.is_empty() {
                    (None, mail.send_draft(&id))
                } else {
                    match mail.update_draft(&id, &edit) {
                        Ok(saved) => {
                            let res = mail.send_draft(&saved.id);
                            (Some(saved), res)
                        }
                        Err(e) => (None, Err(e)),
                    }
                }
            }
            None => (None, mail.send(&req)),
        },
        move |result| {
            let Some(c) = weak.upgrade() else { return };
            set_busy(&c, false);
            let result = match result {
                Ok((updated, sent)) => {
                    if let Some(saved) = updated {
                        apply_saved(&c, saved);
                    }
                    sent.map_err(failure)
                }
                Err(e) => Err(e.into()),
            };
            match result {
                Ok(mut sent) => {
                    if sent.thread_id.is_none() {
                        sent.thread_id = c.thread_id.borrow().clone();
                    }
                    if let Some(main) = c.main.upgrade() {
                        main.composed(Done::Sent(sent.thread_id));
                    }
                    c.window.destroy();
                }
                Err(e) => {
                    if let Some(main) = c.main.upgrade() {
                        main.failed(&e);
                    }
                    say(&c, &omui::tr!("Not sent: {}", e.message));
                    c.window.present();
                }
            }
        },
    );
}

/// Adopts a saved draft into the composer's state so later edits/sends use its new ID and parts.
fn apply_saved(c: &Rc<Compose>, saved: Draft) {
    *c.remote.borrow_mut() = Some(saved.id);
    if saved.thread_id.is_some() {
        *c.thread_id.borrow_mut() = saved.thread_id;
    }
    *c.kept.borrow_mut() = saved.attachments;
    c.added.borrow_mut().clear();
    c.unkept.set(false);
    c.discard.set_visible(true);
    *c.initial.borrow_mut() = fields(c);
    render_chips(c);
}

/// Saves the draft to Drafts, a new one or the one this is; `then_close` closes the window once it is saved.
fn save_draft(c: &Rc<Compose>, then_close: bool) {
    if c.busy.get() {
        return;
    }
    let remote = c.remote.borrow().clone();
    let edit = changes(c);
    if remote.is_some() && edit.is_empty() {
        if then_close {
            c.window.destroy();
        }
        return;
    }
    let req = request(c);
    let mail = c.mail.clone();
    set_busy(c, true);
    say(c, "");
    let weak = Rc::downgrade(c);
    background(
        move || match remote {
            Some(id) => mail.update_draft(&id, &edit),
            None => mail.create_draft(&req),
        },
        move |result| {
            let Some(c) = weak.upgrade() else { return };
            set_busy(&c, false);
            match result.map_err(Into::into).and_then(|r| r.map_err(failure)) {
                Ok(saved) => {
                    if let Some(main) = c.main.upgrade() {
                        main.composed(Done::DraftSaved);
                    }
                    if then_close {
                        c.window.destroy();
                        return;
                    }
                    // What is in Drafts now is where the next change starts from.
                    apply_saved(&c, saved);
                }
                Err(e) => {
                    if let Some(main) = c.main.upgrade() {
                        main.failed(&e);
                    }
                    say(&c, &omui::tr!("The draft was not saved: {}", e.message));
                    c.window.present();
                }
            }
        },
    );
}

/// Discard Draft, for a draft in Drafts: asks, then deletes it there.
fn ask_discard(c: &Rc<Compose>) {
    let weak = Rc::downgrade(c);
    omui::confirm(
        &c.window,
        "Delete this draft?",
        "It goes to Trash in iCloud Mail, which empties itself after 30 days.",
        "_Delete",
        omui::Appearance::Destructive,
        move || {
            if let Some(c) = weak.upgrade() {
                discard(&c);
            }
        },
    );
}

fn discard(c: &Rc<Compose>) {
    let Some(id) = c.remote.borrow().clone() else {
        c.window.destroy();
        return;
    };
    let mail = c.mail.clone();
    set_busy(c, true);
    let weak = Rc::downgrade(c);
    background(
        move || mail.delete_draft(&id),
        move |result| {
            let Some(c) = weak.upgrade() else { return };
            set_busy(&c, false);
            match result.map_err(Into::into).and_then(|r| r.map_err(failure)) {
                Ok(()) => {
                    if let Some(main) = c.main.upgrade() {
                        main.composed(Done::DraftDeleted);
                    }
                    c.window.destroy();
                }
                Err(e) => {
                    say(&c, &omui::tr!("The draft was not deleted: {}", e.message));
                    c.window.present();
                }
            }
        },
    );
}

/// Escape, Ctrl+W and the compositor's close: put away at once when nothing would be lost, else asked.
fn close(c: &Rc<Compose>) {
    if c.busy.get() {
        // On its way: the window goes out of sight and comes back if it fails.
        c.window.set_visible(false);
        return;
    }
    if !is_dirty(c) {
        c.window.destroy();
        return;
    }
    let saved = c.remote.borrow().is_some();
    let dialog = omui::Dialog::new(Some(""), Some(""));
    dialog.add_response("keep", "");
    dialog.add_response("save", "");
    dialog.add_response("discard", "");
    dialog.bind(move |dialog| {
        dialog.set_heading(&tr("Save this draft?"));
        dialog.set_body(&if saved {
            tr("Save Draft keeps your changes in Drafts. Discard leaves the draft as it was.")
        } else {
            tr("A saved draft waits in Drafts, on your other devices too.")
        });
        dialog.set_response_label("keep", &tr("Keep Editing"));
        dialog.set_response_label("save", &tr("Save Draft"));
        dialog.set_response_label("discard", &tr("Discard"));
    });
    dialog.set_response_appearance("discard", omui::Appearance::Destructive);
    dialog.set_default_response("save");
    dialog.set_close_response("keep");
    let weak = Rc::downgrade(c);
    dialog.connect_response(move |_, id| {
        let Some(c) = weak.upgrade() else { return };
        match id {
            "save" => save_draft(&c, true),
            // A draft in Drafts stays as it was saved; what was written since goes.
            "discard" => c.window.destroy(),
            _ => {}
        }
    });
    dialog.present(&c.window);
}

fn choose_files(c: &Rc<Compose>, picker: &dyn omui::FilePicker) {
    let options = omui::PickOptions {
        accept_label: Some(tr("Attach")),
        multiple: true,
        ..omui::PickOptions::new(&tr("Attach Files"))
    };
    let weak = Rc::downgrade(c);
    picker.open(
        options,
        Box::new(move |picked| {
            let Some(c) = weak.upgrade() else { return };
            match picked {
                Ok(paths) => add_files(&c, paths),
                Err(omui::PickError::Cancelled) => {}
                Err(e) => say(&c, &omui::tr!("Could not open the file chooser: {}", e)),
            }
        }),
    );
}

/// Reads the files off the main loop and adds a chip for each; the first that cannot be read, or that would take the
/// message past iCloud Mail's limit, is said, and the rest are still attached.
fn add_files(c: &Rc<Compose>, paths: Vec<std::path::PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let weak = Rc::downgrade(c);
    background(
        move || {
            paths
                .iter()
                .map(|p| OutgoingAttachment::from_path(p).map_err(|e| e.to_string()))
                .collect::<Vec<_>>()
        },
        move |result| {
            let Some(c) = weak.upgrade() else { return };
            let mut problem = None;
            for r in result.unwrap_or_else(|e| vec![Err(e)]) {
                match r {
                    Ok(a) => {
                        let kept_total: u64 = c.kept.borrow().iter().map(|k| u64::try_from(k.size).unwrap_or(0)).sum();
                        let added_total: u64 = c.added.borrow().iter().map(|x| x.size()).sum();
                        let total = kept_total.saturating_add(added_total).saturating_add(a.size());
                        if total <= icloud_mail::attach::LIMIT {
                            c.added.borrow_mut().push(a);
                        } else {
                            problem = problem.or_else(|| {
                                Some(format!(
                                    "attachments total {} — iCloud Mail rejects messages over {} (after encoding)",
                                    icloud_mail::text::human_size(total as i64),
                                    icloud_mail::text::human_size(icloud_mail::attach::LIMIT as i64)
                                ))
                            });
                        }
                    }
                    Err(e) => problem = problem.or(Some(e)),
                }
            }
            say(
                &c,
                &problem
                    .map(|e| omui::tr!("Could not attach: {}", e))
                    .unwrap_or_default(),
            );
            render_chips(&c);
        },
    );
}

fn render_chips(c: &Rc<Compose>) {
    omui::clear(&c.chips);
    // The draft's own files first, then the ones attached here; `i` counts through both.
    let kept: Vec<(String, i64)> = c.kept.borrow().iter().map(|a| (a.filename.clone(), a.size)).collect();
    let added: Vec<(String, i64)> = c
        .added
        .borrow()
        .iter()
        .map(|a| (a.filename.clone(), a.size() as i64))
        .collect();
    let from_draft = kept.len();
    for (i, (name, size)) in kept.into_iter().chain(added).enumerate() {
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        chip.add_css_class("attachment-chip");
        chip.set_halign(gtk::Align::Start);
        chip.append(
            &gtk::Label::builder()
                .label(&name)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(32)
                .build(),
        );
        chip.append(
            &gtk::Label::builder()
                .label(human_size(size))
                .css_classes(["dim-label"])
                .build(),
        );
        let remove = omui::icon_button(icons::name::CLOSE, &omui::tr!("Remove {}", name));
        let weak = Rc::downgrade(c);
        remove.connect_clicked(move |_| {
            let Some(c) = weak.upgrade() else { return };
            if i < from_draft {
                if i < c.kept.borrow().len() {
                    c.kept.borrow_mut().remove(i);
                    c.unkept.set(true);
                }
            } else if i - from_draft < c.added.borrow().len() {
                c.added.borrow_mut().remove(i - from_draft);
            }
            render_chips(&c);
        });
        chip.append(&remove);
        c.chips.append(&chip);
    }
    c.chips.set_visible(c.chips.child_at_index(0).is_some());
}
