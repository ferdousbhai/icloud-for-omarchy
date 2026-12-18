//! The rows of the mail list: a virtualized `gtk::ListView` backed by a small pool of recycled
//! [`ThreadRowWidgets`], updating only changed properties in place so scrolling and refreshes stay smooth even with
//! thousands of conversations.

use gtk::{gio, glib, pango, prelude::*};
use icloud_mail::text::{local_zone, short_time_at};
use icloud_mail::types::{Draft, ThreadSummary};
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use omui::{i18n, icons, tr};

use crate::page;

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .single_line_mode(true)
        .css_classes([class])
        .build()
}

#[inline]
fn set_label_if_changed(label: &gtk::Label, text: &str) {
    if label.label().as_str() != text {
        label.set_label(text);
    }
}

#[inline]
fn set_visible_if_changed(widget: &impl IsA<gtk::Widget>, visible: bool) {
    if widget.is_visible() != visible {
        widget.set_visible(visible);
    }
}

/// Shared view and clock state consulted when binding visible thread rows.
pub struct ListRenderCtx {
    pub drafts: bool,
    pub now: ZonedDateTime,
    pub zone: TimeZone,
}

impl ListRenderCtx {
    pub fn new() -> Self {
        let zone = local_zone();
        let now = ZonedDateTime::now().with_time_zone(zone.clone());
        Self {
            drafts: false,
            now,
            zone,
        }
    }

    pub fn refresh_clock(&mut self) -> jiff::civil::Date {
        self.zone = local_zone();
        self.now = ZonedDateTime::now().with_time_zone(self.zone.clone());
        self.now.date()
    }
}

/// Reusable widget tree for one visible slot of the virtualized thread `ListView`.
pub struct ThreadRowWidgets {
    pub body: gtk::Box,
    dot: gtk::Label,
    sender: gtk::Label,
    clip: gtk::Image,
    time: gtk::Label,
    subject: gtk::Label,
    snippet: gtk::Label,
}

impl ThreadRowWidgets {
    pub fn new() -> Self {
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let dot = label(" ", "unread-dot");
        top.append(&dot);
        let sender = label("", "sender");
        sender.set_hexpand(true);
        top.append(&sender);

        let clip = omui::icon(icons::name::ATTACH);
        clip.set_pixel_size(12);
        clip.add_css_class("time");
        clip.set_visible(false);
        top.append(&clip);

        let time = label("", "time");
        time.set_visible(false);
        top.append(&time);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 2);
        body.append(&top);

        let subject = label("", "subject");
        subject.set_margin_start(16);
        body.append(&subject);

        let snippet = label("", "snippet");
        snippet.set_margin_start(16);
        snippet.set_visible(false);
        body.append(&snippet);

        Self {
            body,
            dot,
            sender,
            clip,
            time,
            subject,
            snippet,
        }
    }

    /// Updates this recycled row in place to display `t` under `ctx`, writing only what changed.
    pub fn bind(&self, t: &ThreadSummary, ctx: &ListRenderCtx) {
        set_label_if_changed(&self.dot, if t.unread { "●" } else { " " });
        omui::set_class(&self.body, "unread", t.unread);

        let who_base = t.sender().unwrap_or_else(|| {
            if ctx.drafts {
                tr("(no recipient)")
            } else {
                tr("(unknown)")
            }
        });
        if t.message_count > 1 {
            let who = format!("{who_base} ({})", i18n::format_int(t.message_count));
            set_label_if_changed(&self.sender, &who);
        } else {
            set_label_if_changed(&self.sender, &who_base);
        }

        set_visible_if_changed(&self.clip, t.has_attachments);

        if t.last_at > 0 {
            let formatted = short_time_at(t.last_at, &ctx.now, &ctx.zone);
            set_label_if_changed(&self.time, &formatted);
            set_visible_if_changed(&self.time, true);
        } else {
            set_visible_if_changed(&self.time, false);
        }

        if t.subject.trim().is_empty() {
            set_label_if_changed(&self.subject, &page::subject_or_placeholder(""));
        } else {
            set_label_if_changed(&self.subject, &t.subject);
        }

        if t.snippet.is_empty() {
            set_label_if_changed(&self.snippet, "");
            set_visible_if_changed(&self.snippet, false);
        } else {
            set_label_if_changed(&self.snippet, &t.snippet);
            set_visible_if_changed(&self.snippet, true);
        }
    }
}

/// Converts a draft into the summary shape rendered by [`ThreadRowWidgets`], leaving a missing recipient as `None` so
/// [`ThreadRowWidgets::bind`] translates `(no recipient)` dynamically on language changes.
pub fn draft_summary(d: &Draft) -> ThreadSummary {
    d.summary()
}

fn update_if_same_id(
    store: &gio::ListStore,
    idx: usize,
    target: &ThreadSummary,
    on_update: &mut impl FnMut(usize),
) -> bool {
    let Some(obj) = store.item(idx as u32).and_downcast::<glib::BoxedAnyObject>() else {
        return false;
    };
    if obj.borrow::<ThreadSummary>().id != target.id {
        return false;
    }
    if *obj.borrow::<ThreadSummary>() != *target {
        *obj.borrow_mut::<ThreadSummary>() = target.clone();
        on_update(idx);
    }
    true
}

/// Updates `store` in place against `new_threads`: mutates changed rows in place (avoiding `GtkSingleSelection`
/// deselection), prepends newly arrived top items without shifting the rest, and splices only the differing middle
/// slice.
pub fn sync_store(store: &gio::ListStore, new_threads: &[ThreadSummary], mut on_update: impl FnMut(usize)) {
    let old_len = store.n_items() as usize;
    let new_len = new_threads.len();
    if old_len == 0 {
        if new_len > 0 {
            let objs: Vec<glib::BoxedAnyObject> = new_threads.iter().cloned().map(glib::BoxedAnyObject::new).collect();
            store.splice(0, 0, &objs);
        }
        return;
    }
    if new_len == 0 {
        store.remove_all();
        return;
    }

    let first_old = store
        .item(0)
        .and_downcast::<glib::BoxedAnyObject>()
        .map(|obj| obj.borrow::<ThreadSummary>().id.clone());
    if let Some(first_old) = first_old
        && first_old != new_threads[0].id
        && let Some(prepend) = new_threads.iter().take(16).position(|t| t.id == first_old)
    {
        let objs: Vec<glib::BoxedAnyObject> = new_threads[..prepend]
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        store.splice(0, 0, &objs);
    }

    let old_len = store.n_items() as usize;
    let mut prefix = 0usize;
    let min_len = old_len.min(new_len);
    while prefix < min_len && update_if_same_id(store, prefix, &new_threads[prefix], &mut on_update) {
        prefix += 1;
    }

    let mut suffix = 0usize;
    let rem_old = old_len - prefix;
    let rem_new = new_len - prefix;
    let max_suffix = rem_old.min(rem_new);
    while suffix < max_suffix
        && update_if_same_id(
            store,
            old_len - 1 - suffix,
            &new_threads[new_len - 1 - suffix],
            &mut on_update,
        )
    {
        suffix += 1;
    }

    let remove_n = rem_old - suffix;
    let add_n = rem_new - suffix;
    if remove_n > 0 || add_n > 0 {
        let objs: Vec<glib::BoxedAnyObject> = new_threads[prefix..prefix + add_n]
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        store.splice(prefix as u32, remove_n as u32, &objs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn sync_store_updates_in_place_prepends_and_splices_minimally() {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let splices = Rc::new(Cell::new(0usize));
        let splices_cb = splices.clone();
        store.connect_items_changed(move |_, _, _, _| {
            splices_cb.set(splices_cb.get() + 1);
        });

        let make = |id: &str, subject: &str, unread: bool| ThreadSummary {
            id: id.into(),
            subject: subject.into(),
            unread,
            ..Default::default()
        };
        let ids = |s: &gio::ListStore| -> Vec<(String, String, bool)> {
            (0..s.n_items())
                .map(|i| {
                    let obj = s.item(i).and_downcast::<glib::BoxedAnyObject>().unwrap();
                    let t = obj.borrow::<ThreadSummary>();
                    (t.id.clone(), t.subject.clone(), t.unread)
                })
                .collect()
        };

        // Initial populate: 1 splice.
        let v1 = vec![
            make("t1", "One", true),
            make("t2", "Two", false),
            make("t3", "Three", true),
        ];
        let mut updates = Vec::new();
        sync_store(&store, &v1, |i| updates.push(i));
        assert_eq!(splices.get(), 1);
        assert!(updates.is_empty());
        assert_eq!(ids(&store).len(), 3);

        // Unchanged refresh: 0 splices, 0 updates.
        sync_store(&store, &v1, |i| updates.push(i));
        assert_eq!(splices.get(), 1);
        assert!(updates.is_empty());

        // In-place field mutation on middle row: 0 splices, 1 update.
        let mut v2 = v1.clone();
        v2[1].unread = true;
        v2[1].subject = "Two!".into();
        sync_store(&store, &v2, |i| updates.push(i));
        assert_eq!(splices.get(), 1);
        assert_eq!(updates, vec![1]);
        assert_eq!(ids(&store)[1], ("t2".into(), "Two!".into(), true));

        // Prepend new item at top + drop last (sliding Inbox page): minimal splices, middle items intact.
        updates.clear();
        let v3 = vec![make("t0", "Zero", true), v2[0].clone(), v2[1].clone()];
        sync_store(&store, &v3, |i| updates.push(i));
        assert_eq!(
            ids(&store),
            vec![
                ("t0".into(), "Zero".into(), true),
                ("t1".into(), "One".into(), true),
                ("t2".into(), "Two!".into(), true),
            ]
        );

        // Remove middle item: 1 splice.
        let v4 = vec![v3[0].clone(), v3[2].clone()];
        sync_store(&store, &v4, |i| updates.push(i));
        assert_eq!(
            ids(&store),
            vec![("t0".into(), "Zero".into(), true), ("t2".into(), "Two!".into(), true)]
        );

        // Empty list clears cleanly.
        sync_store(&store, &[], |i| updates.push(i));
        assert_eq!(store.n_items(), 0);
    }
}
