//! The editor pane: the open note's date, its title in a vault that titles
//! notes by file name, what keeps it from being edited, and its Markdown as
//! plain text. Notes has no Save button: what is typed is written once
//! typing pauses (the window's autosave).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use omui::i18n::bind_label;
use omui::icons::name;
use omui::tr;

use crate::highlight::Highlighter;

pub struct Editor {
    pub widget: gtk::Stack,
    /// What shows with no note open.
    empty: omui::EmptyState,
    pub date: gtk::Label,
    /// The title of a note in a vault titled by file name: renaming it
    /// renames the file. In-body vaults title a note by its first line.
    pub title: gtk::Entry,
    pub conflict_copy: gtk::Label,
    pub read_only: gtk::Label,
    /// Why the changes to the note cannot go to iCloud.
    pub not_sent: gtk::Label,
    pub view: gtk::TextView,
    pub buffer: gtk::TextBuffer,
    /// The note's page, and where its text scrolls.
    pub page: gtk::Box,
    pub scroller: gtk::ScrolledWindow,
    /// What the editor was last loaded from or saved as; edits diverge from it.
    saved: RefCell<String>,
}

/// A centred line of the note's header.
fn header_line(class: &str) -> gtk::Label {
    gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["caption", class])
        .margin_start(32)
        .margin_end(32)
        .visible(false)
        .build()
}

impl Editor {
    pub fn new() -> Editor {
        let empty = omui::EmptyState::new(Some(name::DOCUMENT), "", Some(""));
        let date = gtk::Label::builder()
            .css_classes(["caption", "dim-label"])
            .margin_top(16)
            .build();
        let title = gtk::Entry::builder()
            .css_classes(["note-title"])
            .margin_start(28)
            .margin_end(28)
            .margin_top(12)
            .visible(false)
            .build();
        let conflict_copy = header_line("warning");
        bind_label(
            &conflict_copy,
            "This is a Syncthing conflict copy, so it is not synced. Merge what you want from it into the note and delete it.",
        );
        let read_only = header_line("warning");
        let not_sent = header_line("error");
        let buffer = gtk::TextBuffer::new(None);
        let view = gtk::TextView::builder()
            .buffer(&buffer)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(32)
            .right_margin(32)
            .top_margin(4)
            .bottom_margin(32)
            .css_classes(["note-text"])
            .build();
        omui::i18n::bind(&view, |view| {
            view.update_property(&[gtk::accessible::Property::Label(&tr("Note"))]);
        });
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .margin_top(8)
            .child(&view)
            .build();
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for widget in [
            date.upcast_ref::<gtk::Widget>(),
            title.upcast_ref(),
            conflict_copy.upcast_ref(),
            read_only.upcast_ref(),
            not_sent.upcast_ref(),
            scroller.upcast_ref(),
        ] {
            page.append(widget);
        }
        let widget = gtk::Stack::builder().hexpand(true).vexpand(true).build();
        widget.add_named(&empty.widget, Some("empty"));
        widget.add_named(&page, Some("note"));
        let highlight = Rc::new(Highlighter::new(&buffer));
        follow_cursor(&view, &highlight);
        let editor = Editor {
            widget,
            empty,
            date,
            title,
            conflict_copy,
            read_only,
            not_sent,
            view,
            buffer,
            page,
            scroller,
            saved: RefCell::default(),
        };
        editor.relabel();
        editor
    }

    /// What the editor says itself, in the language of the moment.
    pub fn relabel(&self) {
        self.empty.set_description(&tr("Select a note, or create a new one."));
    }

    pub fn text(&self) -> String {
        self.buffer
            .text(&self.buffer.start_iter(), &self.buffer.end_iter(), true)
            .into()
    }

    /// The text differs from what was loaded or saved.
    pub fn dirty(&self) -> bool {
        self.text() != *self.saved.borrow()
    }

    pub fn saved(&self) -> String {
        self.saved.borrow().clone()
    }

    pub fn set_saved(&self, text: &str) {
        self.saved.replace(text.to_string());
    }

    /// Shows `body`, the note as the editor holds it. A reload of the open
    /// note (a pull) keeps the cursor where it was. Loading is not an edit:
    /// undo (Ctrl+Z) must never bring back the note shown before, or the text
    /// of before a pull, which autosave would then write over this note.
    pub fn load(&self, body: &str) {
        if self.text() != body {
            let at = self.buffer.cursor_position();
            self.replace_irreversibly(body);
            let at = at.min(self.buffer.char_count());
            self.buffer.place_cursor(&self.buffer.iter_at_offset(at));
        }
        self.set_saved(body);
    }

    /// No note: the empty page, and nothing in the editor.
    pub fn close(&self) {
        self.replace_irreversibly("");
        self.set_saved("");
        self.widget.set_visible_child_name("empty");
    }

    /// Puts `text` in the buffer as something undo cannot take back, which
    /// also forgets the edits made before it.
    fn replace_irreversibly(&self, text: &str) {
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(text);
        self.buffer.end_irreversible_action();
    }
}

/// Styles the text as it changes (re-highlighting only the lines touched by an
/// edit, since Markdown styling is per-line), shows the marks of the line the
/// cursor is on while the editor has the keyboard, and follows the theme.
fn follow_cursor(view: &gtk::TextView, highlight: &Rc<Highlighter>) {
    let buffer = view.buffer();
    let dirty: Rc<Cell<Option<(i32, i32)>>> = Rc::new(Cell::new(None));
    let shifted_active: Rc<Cell<Option<i32>>> = Rc::new(Cell::new(None));
    let mark_dirty = |dirty: &Cell<Option<(i32, i32)>>, from: i32, to: i32| {
        let next = match dirty.get() {
            Some((a, b)) => (a.min(from), b.max(to)),
            None => (from, to),
        };
        dirty.set(Some(next));
    };
    let (d, sa, h) = (dirty.clone(), shifted_active.clone(), highlight.clone());
    buffer.connect_insert_text(move |_, loc, text| {
        let start = loc.line();
        let breaks = text
            .chars()
            .filter(|&c| {
                matches!(
                    c,
                    '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
                )
            })
            .count() as i32;
        mark_dirty(&d, start, start.saturating_add(breaks));
        if breaks > 0
            && let Some(act) = h.active_line()
            && act > start
        {
            sa.set(Some(act.saturating_add(breaks)));
        }
    });
    let (d, sa, h) = (dirty.clone(), shifted_active.clone(), highlight.clone());
    buffer.connect_delete_range(move |_, start, end| {
        let (s, e) = (start.line(), end.line());
        mark_dirty(&d, s, s);
        if e > s
            && let Some(act) = h.active_line()
            && act > e
        {
            sa.set(Some(act - (e - s)));
        }
    });
    let (h, d, sa) = (highlight.clone(), dirty, shifted_active);
    buffer.connect_changed(move |_| match d.take() {
        Some((from, to)) => {
            h.lines(from, to);
            if let Some(shifted) = sa.take() {
                h.lines(shifted, shifted);
            }
        }
        None => {
            sa.set(None);
            h.all();
        }
    });
    let cursor_line = |buffer: &gtk::TextBuffer| buffer.iter_at_offset(buffer.cursor_position()).line();
    let focus = gtk::EventControllerFocus::new();
    let (h, f) = (highlight.clone(), focus.downgrade());
    buffer.connect_cursor_position_notify(move |buffer| {
        if let Some(focus) = f.upgrade() {
            h.set_active_line(focus.contains_focus().then(|| cursor_line(buffer)));
        }
    });
    // The view's own has_focus is not set yet as the focus enters it.
    let (h, b) = (highlight.clone(), buffer.clone());
    focus.connect_enter(move |_| h.set_active_line(Some(cursor_line(&b))));
    let h = highlight.clone();
    focus.connect_leave(move |_| h.set_active_line(None));
    view.add_controller(focus);
    if let Some(theme) = omui::Theme::get() {
        let h = Rc::downgrade(highlight);
        theme.on_change(view, move |tokens| {
            if let Some(h) = h.upgrade() {
                h.set_colours(tokens);
            }
        });
    }
}
