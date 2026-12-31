//! `icloud contacts`: iCloud Contacts (`contacts/`).

use crate::schema::Effect::{Delete, Read, Write};
use crate::schema::{App, Record};

pub const APP: App = App {
    name: "contacts",
    base: &["error"],
    records: &[
        Record::new("contacts.status", Read)
            .local()
            .data("{signed_in, contacts}: contacts is how many the last fetch left on this computer; signed out, the same data and exit 1")
            .errors(&["session_service"]),
        Record::new("contacts.add", Write).data("{action: \"add\", contact: {id, name, first, middle, last, nickname, company, job_title, department, is_company, me, phones: [{label, value}], emails, urls, addresses: [{label, street, city, state, postal_code, country, country_code}], birthday, notes, has_photo}, warning?}"),
        Record::new("contacts.edit", Write)
            .data("{action: \"edit\", contact, warning?}")
            .errors(&["not_found", "ambiguous"]),
        Record::new("contacts.delete", Delete)
            .data("{action: \"delete\", contact: {id, name}, warning?}")
            .errors(&["not_found", "ambiguous", "cancelled"]),
        Record::new("contacts.export", Read)
            .data("{action: \"export\", count, file?, vcard?} (vcard when there is no --output); in text mode into a pipe, the vCards themselves")
            .errors(&["not_found", "ambiguous"]),
        Record::new("contacts.sync", Write)
            .data("{contacts, changed}; --count prints changed")
            .meta("{mirror?: {dir, written, removed}}")
            .errors(&["io"]),
        Record::new("contacts.open", Read)
            .local()
            .data("nothing: the Contacts window opens (at the contact), in this command's place")
            .errors(&["not_found"]),
    ],
};
