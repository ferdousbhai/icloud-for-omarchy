//! Contacts as vCard 3.0 (RFC 2426), the format every address book
//! imports: `icloud contacts export`. Only what [`Contact`] reads is
//! written; the photo is not. From Cloud Contacts 0.5.5's `vcard.rs`.

use crate::model::{Contact, Field, Multi};

/// Appends an escaped text value: backslash, comma, semicolon and line breaks
/// (CRLF, LF, or a lone CR: none may appear raw inside a line).
fn push_esc(out: &mut String, s: &str) {
    let bytes = s.as_bytes();
    let mut last = 0;
    let mut i = 0;
    while i < bytes.len() {
        let repl = match bytes[i] {
            b'\\' => "\\\\",
            b',' => "\\,",
            b';' => "\\;",
            b'\r' => {
                out.push_str(&s[last..i]);
                out.push_str("\\n");
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 2;
                } else {
                    i += 1;
                }
                last = i;
                continue;
            }
            b'\n' => "\\n",
            _ => {
                i += 1;
                continue;
            }
        };
        out.push_str(&s[last..i]);
        out.push_str(repl);
        i += 1;
        last = i;
    }
    out.push_str(&s[last..]);
}

/// Appends a `TYPE=` parameter from an iCloud label: the standard ones as vCard
/// names them, a custom one quoted.
fn push_kind(out: &mut String, label: &str) {
    let has_ctrl = label.chars().any(char::is_control);
    let clean: std::borrow::Cow<'_, str> = if has_ctrl {
        std::borrow::Cow::Owned(label.chars().filter(|c| !c.is_control()).collect())
    } else {
        std::borrow::Cow::Borrowed(label)
    };
    match clean.as_ref() {
        "MOBILE" | "IPHONE" => out.push_str("CELL"),
        "HOME FAX" => out.push_str("HOME,FAX"),
        "WORK FAX" => out.push_str("WORK,FAX"),
        "" => out.push_str("OTHER"),
        l if l.bytes().all(|b| b.is_ascii_uppercase()) => out.push_str(l),
        l => {
            out.push('"');
            if l.contains('"') {
                for ch in l.chars() {
                    out.push(if ch == '"' { '\'' } else { ch });
                }
            } else {
                out.push_str(l);
            }
            out.push('"');
        }
    }
}

/// Folds `line` at 75 octets (on a character boundary), as RFC 2425 asks,
/// appending directly to `out`.
fn push_folded(out: &mut String, line: &str) {
    if line.len() <= 75 {
        out.push_str(line);
        out.push_str("\r\n");
        return;
    }
    let mut len = 0;
    for ch in line.chars() {
        let ch_len = ch.len_utf8();
        if len + ch_len > 75 {
            out.push_str("\r\n ");
            len = 1;
        }
        out.push(ch);
        len += ch_len;
    }
    out.push_str("\r\n");
}

#[cfg(test)]
fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 8);
    push_folded(&mut out, line);
    out
}

pub fn card(c: &Contact) -> String {
    let mut out = String::with_capacity(512);
    let mut line = String::with_capacity(128);
    out.push_str("BEGIN:VCARD\r\nVERSION:3.0\r\n");

    line.push_str("N:");
    for (i, k) in ["lastName", "firstName", "middleName", "prefix", "suffix"]
        .iter()
        .enumerate()
    {
        if i > 0 {
            line.push(';');
        }
        push_esc(&mut line, c.get(k));
    }
    push_folded(&mut out, &line);
    line.clear();

    line.push_str("FN:");
    push_esc(&mut line, &c.display_name());
    push_folded(&mut out, &line);
    line.clear();

    for (prop, f) in [
        ("NICKNAME", Field::Nickname),
        ("TITLE", Field::JobTitle),
        ("NOTE", Field::Notes),
    ] {
        let v = c.field(f);
        if !v.is_empty() {
            line.push_str(prop);
            line.push(':');
            push_esc(&mut line, v);
            push_folded(&mut out, &line);
            line.clear();
        }
    }
    let (company, dept) = (c.field(Field::Company), c.field(Field::Department));
    if !company.is_empty() || !dept.is_empty() {
        line.push_str("ORG:");
        push_esc(&mut line, company);
        line.push(';');
        push_esc(&mut line, dept);
        push_folded(&mut out, &line);
        line.clear();
    }
    if c.is_company() {
        out.push_str("X-ABShowAs:COMPANY\r\n");
    }
    for (label, value) in c.labeled_iter(Multi::Phone) {
        line.push_str("TEL;TYPE=");
        push_kind(&mut line, label);
        line.push(':');
        push_esc(&mut line, value);
        push_folded(&mut out, &line);
        line.clear();
    }
    for (label, value) in c.labeled_iter(Multi::Email) {
        line.push_str("EMAIL;TYPE=INTERNET,");
        push_kind(&mut line, label);
        line.push(':');
        push_esc(&mut line, value);
        push_folded(&mut out, &line);
        line.clear();
    }
    for (label, value) in c.labeled_iter(Multi::Url) {
        // A URL is a URI, not text: written as it is, with no escapes (a
        // line break cannot be in one).
        line.push_str("URL;TYPE=");
        push_kind(&mut line, label);
        line.push(':');
        if value.contains(['\r', '\n']) {
            for ch in value.chars() {
                if ch != '\r' && ch != '\n' {
                    line.push(ch);
                }
            }
        } else {
            line.push_str(value);
        }
        push_folded(&mut out, &line);
        line.clear();
    }
    for a in c.addresses() {
        line.push_str("ADR;TYPE=");
        push_kind(&mut line, &a.label);
        line.push_str(":;;");
        push_esc(&mut line, &a.street);
        line.push(';');
        push_esc(&mut line, &a.city);
        line.push(';');
        push_esc(&mut line, &a.state);
        line.push(';');
        push_esc(&mut line, &a.postal_code);
        line.push(';');
        push_esc(&mut line, &a.country);
        push_folded(&mut out, &line);
        line.clear();
    }
    let raw_bday = c.field(Field::Birthday);
    if !raw_bday.is_empty() {
        let bday: std::borrow::Cow<'_, str> = if raw_bday.chars().any(char::is_control) {
            std::borrow::Cow::Owned(raw_bday.chars().filter(|ch| !ch.is_control()).collect())
        } else {
            std::borrow::Cow::Borrowed(raw_bday)
        };
        if !bday.is_empty() {
            // A birthday without a year is --MM-DD in vCard.
            line.push_str("BDAY:");
            if let Some(md) = bday.strip_prefix("1604") {
                line.push('-');
                line.push_str(md);
            } else {
                line.push_str(&bday);
            }
            push_folded(&mut out, &line);
            line.clear();
        }
    }
    line.push_str("UID:");
    push_esc(&mut line, c.id());
    push_folded(&mut out, &line);
    out.push_str("END:VCARD\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_a_vcard() {
        let c = Contact(
            json!({
                "contactId": "ID1", "firstName": "Ann", "lastName": "Lee, Jr",
                "companyName": "Acme; Inc", "birthday": "1604-02-29", "notes": "line 1\nline 2",
                "phones": [{"label": "IPHONE", "field": "+1 555"}, {"label": "WhatsApp", "field": "+62 8"}],
                "emailAddresses": [{"label": "WORK", "field": "ann@acme.com"}],
                "streetAddresses": [{"label": "HOME", "field": {"street": "1 Main St", "city": "Oslo", "countryCode": "no"}}],
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        let v = card(&c);
        for line in [
            "N:Lee\\, Jr;Ann;;;\r\n",
            "FN:Ann Lee\\, Jr\r\n",
            "ORG:Acme\\; Inc;\r\n",
            "TEL;TYPE=CELL:+1 555\r\n",
            "TEL;TYPE=\"WhatsApp\":+62 8\r\n",
            "EMAIL;TYPE=INTERNET,WORK:ann@acme.com\r\n",
            "ADR;TYPE=HOME:;;1 Main St;Oslo;;;\r\n",
            "BDAY:--02-29\r\n",
            "NOTE:line 1\\nline 2\r\n",
        ] {
            assert!(v.contains(line), "{line:?} in\n{v}");
        }
        assert!(v.starts_with("BEGIN:VCARD\r\nVERSION:3.0\r\n") && v.ends_with("END:VCARD\r\n"));
    }

    #[test]
    fn a_lone_carriage_return_in_a_note_is_a_line_break_not_a_raw_cr() {
        let c = Contact(
            json!({ "contactId": "ID1", "notes": "old mac\rline" })
                .as_object()
                .unwrap()
                .clone(),
        );
        assert!(card(&c).contains("NOTE:old mac\\nline\r\n"), "{}", card(&c));
    }

    #[test]
    fn fax_labels_are_two_types_and_urls_are_not_escaped() {
        let c = Contact(
            json!({ "contactId": "ID1",
                "phones": [{"label": "HOME FAX", "field": "+1 555"}, {"label": "WORK FAX", "field": "+1 666"}],
                "urls": [{"label": "HOME", "field": "https://x.org/?a=b,c;d"}] })
            .as_object()
            .unwrap()
            .clone(),
        );
        let v = card(&c);
        for line in [
            "TEL;TYPE=HOME,FAX:+1 555\r\n",
            "TEL;TYPE=WORK,FAX:+1 666\r\n",
            "URL;TYPE=HOME:https://x.org/?a=b,c;d\r\n",
        ] {
            assert!(v.contains(line), "{line:?} in\n{v}");
        }
    }

    #[test]
    fn folds_long_lines() {
        let folded = fold(&"é".repeat(60));
        assert!(folded.split("\r\n").all(|l| l.len() <= 75));
    }

    #[test]
    fn labels_and_birthday_strip_control_chars_to_prevent_vcard_injection() {
        let c = Contact(
            json!({
                "contactId": "ID1",
                "phones": [{"label": "Work\r\nEMAIL:evil@example.com", "field": "+1 555"}],
                "birthday": "1990-05-01\r\nNOTE:injected"
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        let v = card(&c);
        assert!(!v.contains("\r\nEMAIL:"), "{v}");
        assert!(!v.contains("\r\nNOTE:"), "{v}");
    }
}
