//! A contact is kept as the card iCloud sent, whole: a `PUT` replaces the
//! card, so an edit must send back every field it did not touch (the photo,
//! social profiles, related names, dates, whatever this version does not
//! read). [`Contact`] reads the fields people use, and [`Change`]s are
//! applied to a copy of the card. From Cloud Contacts 0.5.5's `model.rs`.
//!
//! Card fields: `contactId`, `etag`, `firstName`, `middleName`, `lastName`,
//! `prefix`, `suffix`, `nickName`, `companyName`, `jobTitle`, `department`,
//! `isCompany`, `phones`, `emailAddresses`, `urls` (each `[{label, field}]`),
//! `streetAddresses` (`[{label, field: {street, city, state, postalCode,
//! country, countryCode}}]`), `birthday` (`YYYY-MM-DD`), `notes`, `photo`
//! (`{url, crop, signature}`), `dateCreated`, `dateModified`, `normalized`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Contact(pub Map<String, Value>);

/// A phone, email or URL with its label.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Labeled {
    /// As iCloud stores it: `MOBILE`, `HOME`, `WORK`, ... or a custom one.
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub label: String,
    pub street: String,
    pub city: String,
    pub state: String,
    pub postal_code: String,
    pub country: String,
    pub country_code: String,
}

/// The single-valued fields an edit can set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    First,
    Middle,
    Last,
    Prefix,
    Suffix,
    Nickname,
    Company,
    JobTitle,
    Department,
    Birthday,
    Notes,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::First => "firstName",
            Field::Middle => "middleName",
            Field::Last => "lastName",
            Field::Prefix => "prefix",
            Field::Suffix => "suffix",
            Field::Nickname => "nickName",
            Field::Company => "companyName",
            Field::JobTitle => "jobTitle",
            Field::Department => "department",
            Field::Birthday => "birthday",
            Field::Notes => "notes",
        }
    }
}

/// The multi-valued fields an edit can add to or remove from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Multi {
    Phone,
    Email,
    Url,
}

impl Multi {
    pub fn key(self) -> &'static str {
        match self {
            Multi::Phone => "phones",
            Multi::Email => "emailAddresses",
            Multi::Url => "urls",
        }
    }

    /// The label a new value gets when none is given (Contacts' own).
    pub fn default_label(self) -> &'static str {
        match self {
            Multi::Phone => "MOBILE",
            Multi::Email => "HOME",
            Multi::Url => "HOMEPAGE",
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Multi::Phone => "phone number",
            Multi::Email => "email address",
            Multi::Url => "URL",
        }
    }

    /// Why `value` can't be one of these, if it can't.
    pub fn check(self, value: &str) -> Result<(), String> {
        match self {
            _ if value.trim().is_empty() => Err(format!("an empty {}", self.noun())),
            Multi::Phone if digits(value).is_empty() => Err(format!("\"{value}\" is not a phone number")),
            Multi::Email if !value.contains('@') => Err(format!("\"{value}\" is not an email address")),
            _ => Ok(()),
        }
    }

    /// Whether `stored` is the value `query` names: phone numbers by their
    /// digits (see [`same_number`]) or as written (one with no digits),
    /// emails ignoring case, URLs exactly.
    pub fn matches(self, stored: &str, query: &str) -> bool {
        match self {
            Multi::Phone => same_number(stored, query) || stored.trim() == query.trim(),
            Multi::Email => stored.trim().eq_ignore_ascii_case(query.trim()),
            Multi::Url => stored.trim() == query.trim(),
        }
    }
}

/// One intended change; applied to the card as it is on the server, so a
/// change made on another device meanwhile is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Set a field; empty removes it.
    Set(Field, String),
    Add(Multi, Labeled),
    /// Remove the value (see [`Multi::matches`]), whatever its label.
    Remove(Multi, String),
    /// Remove exactly one entry, label and value as stored: a row of the
    /// window's dialog, where another row may hold the same number written
    /// another way, or the very same entry twice. The `usize` is which of
    /// the entries stored exactly so (0: the first); when fewer are left
    /// (another device removed some meanwhile), the last of them goes.
    RemoveExact(Multi, Labeled, usize),
    /// Make the street addresses these, in this order: an address the card
    /// already has (label and every part the same) keeps its entry whole.
    Addresses(Vec<Address>),
    /// Show the card by its company (a company's card), or by its name.
    Company(bool),
}

impl Change {
    /// Whether this is a removal that takes the stored entry `e` away.
    fn removes(&self, e: &Labeled) -> bool {
        match self {
            Change::Remove(m, v) => m.matches(&e.value, v),
            Change::RemoveExact(_, l, _) => e == l,
            Change::Set(..) | Change::Add(..) | Change::Addresses(..) | Change::Company(_) => false,
        }
    }
}

/// Whether two phone numbers are the same: equal digits, or one the other's
/// tail of seven digits or more (`555-010-0199` is `+1 555 010 0199`), once
/// a trunk 0 or an international 00 in front is dropped: Finland's local
/// `0408 400701` is `+358 40 8400701`.
pub fn same_number(a: &str, b: &str) -> bool {
    let (a, b) = (digits(a), digits(b));
    if !a.is_empty() && a == b {
        return true;
    }
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    !short.is_empty() && (short == long || (short.len() >= 7 && long.ends_with(short)))
}

/// Whether a card made of `changes` names someone: a contact needs a name,
/// a company, a phone number or an email address. `changes` are those of a
/// new card, so none sets a field to empty (which removes it).
pub fn names_someone(changes: &[Change]) -> bool {
    changes.iter().any(|c| {
        matches!(
            c,
            Change::Set(
                Field::First | Field::Middle | Field::Last | Field::Nickname | Field::Company,
                _
            ) | Change::Add(Multi::Phone | Multi::Email, _)
        )
    })
}

pub fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// Labels iCloud stores in capitals, as Contacts shows them.
pub fn label_display(label: &str) -> String {
    match label {
        "" => "other".into(),
        "IPHONE" => "iPhone".into(),
        l if l.chars().any(char::is_lowercase) => l.to_owned(),
        l => l.to_lowercase(),
    }
}

/// A typed label as iCloud stores it: the standard ones in capitals,
/// anything else as typed.
pub fn label_stored(label: &str) -> String {
    const STANDARD: &[&str] = &[
        "MOBILE", "IPHONE", "HOME", "WORK", "MAIN", "OTHER", "PAGER", "HOME FAX", "WORK FAX", "HOMEPAGE", "SCHOOL",
    ];
    let upper = label.trim().to_uppercase();
    if STANDARD.contains(&upper.as_str()) {
        upper
    } else {
        label.trim().to_owned()
    }
}

/// `label=value` or `value` (with `default` as the label). A label is a
/// word or two before the first `=`, so a URL's query is never one.
pub fn parse_labeled(s: &str, default: &str) -> Labeled {
    if let Some((label, value)) = s.split_once('=')
        && !label.trim().is_empty()
        && label
            .chars()
            .all(|c| c.is_alphanumeric() || c == ' ' || c == '-' || c == '_')
    {
        return Labeled {
            label: label_stored(label),
            value: value.trim().to_owned(),
        };
    }
    Labeled {
        label: default.to_owned(),
        value: s.trim().to_owned(),
    }
}

/// `YYYY-MM-DD`, or `--MM-DD` / `MM-DD` for a birthday without a year
/// (stored with Apple's placeholder year 1604, as vCard does). Empty stays
/// empty: no birthday, which removes the field.
pub fn parse_birthday(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    let bad = || format!("birthday \"{s}\": use YYYY-MM-DD, or MM-DD without a year");
    let rest = s.strip_prefix("--").unwrap_or(s);
    let parts: Vec<&str> = rest.split('-').collect();
    let (y, m, d) = match parts.as_slice() {
        [y, m, d] if !s.starts_with("--") && y.len() == 4 => (y.parse::<u32>().map_err(|_| bad())?, *m, *d),
        [m, d] => (1604, *m, *d),
        _ => return Err(bad()),
    };
    if y == 0 {
        return Err(bad());
    }
    let m: u32 = m.parse().map_err(|_| bad())?;
    let d: u32 = d.parse().map_err(|_| bad())?;
    let feb = if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
        29
    } else {
        28
    };
    let days = [31, feb, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&m) || d == 0 || d > days[m as usize - 1] {
        return Err(bad());
    }
    Ok(format!("{y:04}-{m:02}-{d:02}"))
}

/// A stored birthday as people write it: `1990-05-01`, or `05-01` without a year.
pub fn birthday_display(b: &str) -> String {
    b.strip_prefix("1604-").unwrap_or(b).to_owned()
}

/// One `{label, field}` entry of a multi-valued field.
fn labeled(e: &Value) -> Option<Labeled> {
    Some(Labeled {
        label: e["label"].as_str().unwrap_or("").to_owned(),
        value: e["field"].as_str()?.to_owned(),
    })
}

fn str_of<'a>(m: &'a Map<String, Value>, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

/// One `streetAddresses` entry.
fn address_of(e: &Value) -> Option<Address> {
    let f = e["field"].as_object()?;
    Some(Address {
        label: e["label"].as_str().unwrap_or("").to_owned(),
        street: str_of(f, "street").to_owned(),
        city: str_of(f, "city").to_owned(),
        state: str_of(f, "state").to_owned(),
        postal_code: str_of(f, "postalCode").to_owned(),
        country: str_of(f, "country").to_owned(),
        country_code: str_of(f, "countryCode").to_owned(),
    })
}

/// A `streetAddresses` entry for `a`: only the parts it has.
fn address_entry(a: &Address) -> Value {
    let mut f = Map::new();
    for (k, v) in [
        ("street", &a.street),
        ("city", &a.city),
        ("state", &a.state),
        ("postalCode", &a.postal_code),
        ("country", &a.country),
        ("countryCode", &a.country_code),
    ] {
        if !v.is_empty() {
            f.insert(k.into(), json!(v));
        }
    }
    let mut e = Map::new();
    if !a.label.is_empty() {
        e.insert("label".into(), json!(a.label));
    }
    e.insert("field".into(), Value::Object(f));
    Value::Object(e)
}

impl Contact {
    /// A new card with a fresh `contactId` (an uppercase UUID, as Apple's).
    /// `is_company` shows it by its company name.
    pub fn new(is_company: bool) -> Contact {
        let mut m = Map::new();
        m.insert(
            "contactId".into(),
            json!(icloud_session::uuid::Uuid::new_v4().to_string().to_uppercase()),
        );
        m.insert("isCompany".into(), json!(is_company));
        Contact(m)
    }

    pub fn get(&self, k: &str) -> &str {
        str_of(&self.0, k)
    }

    pub fn id(&self) -> &str {
        self.get("contactId")
    }

    pub fn etag(&self) -> &str {
        self.get("etag")
    }

    pub fn field(&self, f: Field) -> &str {
        self.get(f.key())
    }

    pub fn is_company(&self) -> bool {
        self.0.get("isCompany").and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn has_photo(&self) -> bool {
        self.0.get("photo").is_some_and(|p| p["url"].is_string())
    }

    /// The person's name (prefix, first, middle, last, suffix).
    pub fn person_name(&self) -> String {
        ["prefix", "firstName", "middleName", "lastName", "suffix"]
            .iter()
            .map(|k| self.get(k).trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What Contacts shows in the list: the company for a company card,
    /// else the name, else whatever there is.
    pub fn display_name(&self) -> String {
        let company = self.field(Field::Company).trim();
        if self.is_company() && !company.is_empty() {
            return company.to_owned();
        }
        let name = self.person_name();
        if !name.is_empty() {
            return name;
        }
        let nick = self.field(Field::Nickname).trim();
        let first_of = |m: Multi| self.values(m).into_iter().next().map(|l| l.value);
        [nick, company]
            .into_iter()
            .find(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| first_of(Multi::Email))
            .or_else(|| first_of(Multi::Phone))
            .unwrap_or_else(|| "No Name".into())
    }

    /// Sorted as Contacts' "last, first": by last name, else the shown name; as in Apple's
    /// Contacts, a name that does not start with a letter ("#1 Plumber", "(514) 555", "+1 555")
    /// comes after every name that does.
    pub fn sort_key(&self) -> (bool, String, String) {
        let last = self.field(Field::Last).trim();
        let primary = if last.is_empty() || self.is_company() {
            self.display_name()
        } else {
            last.to_owned()
        };
        let primary = fold(&primary);
        let not_letter = !primary.chars().next().is_some_and(char::is_alphabetic);
        (not_letter, primary, fold(self.field(Field::First)))
    }

    /// Job title, department and (for a person) company, joined by `sep`.
    pub fn work(&self, sep: &str) -> String {
        let company = if self.is_company() {
            ""
        } else {
            self.field(Field::Company)
        };
        [self.field(Field::JobTitle), self.field(Field::Department), company]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(sep)
    }

    pub fn values(&self, m: Multi) -> Vec<Labeled> {
        self.0
            .get(m.key())
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(labeled)
            .collect()
    }

    /// Borrowed `(label, value)` pairs for `m` without allocating a `Vec<Labeled>`.
    pub(crate) fn labeled_iter(&self, m: Multi) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .get(m.key())
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let value = e.get("field").and_then(Value::as_str)?;
                let label = e.get("label").and_then(Value::as_str).unwrap_or("");
                Some((label, value))
            })
    }

    pub fn addresses(&self) -> Vec<Address> {
        self.0
            .get("streetAddresses")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(address_of)
            .collect()
    }

    /// Whether `query` (folded) names this contact: in its name, nickname,
    /// company or an email, or, with three digits or more and no letters,
    /// in a phone number's digits.
    pub fn matches(&self, query: &str) -> bool {
        ContactQuery::new(query).matches(self)
    }
}

/// Pre-folded search query so filtering a whole address book does not re-fold
/// the query string for every contact.
pub struct ContactQuery {
    folded: String,
    folded_ascii: bool,
    has_space: bool,
    phone_digits: Option<String>,
}

fn contains_ascii_icase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let Some((&first, rest)) = needle_lower.split_first() else {
        return true;
    };
    let Some(end) = haystack.len().checked_sub(rest.len()) else {
        return false;
    };
    let mask = if first.is_ascii_lowercase() { 0x20 } else { 0 };
    (0..end).any(|i| {
        (haystack[i] | mask) == first
            && haystack[i + 1..i + 1 + rest.len()]
                .iter()
                .zip(rest)
                .all(|(&a, &b)| a.to_ascii_lowercase() == b)
    })
}

fn contains_folded_str(haystack: &str, needle_folded: &str, needle_ascii: bool) -> bool {
    if needle_folded.is_empty() {
        return true;
    }
    if haystack.is_empty() {
        return false;
    }
    if needle_ascii && haystack.is_ascii() {
        contains_ascii_icase(haystack.as_bytes(), needle_folded.as_bytes())
    } else {
        fold(haystack).contains(needle_folded)
    }
}

fn digits_contain(haystack: &str, needle: &str) -> bool {
    let mut buf = [0u8; 48];
    let mut len = 0usize;
    for b in haystack.bytes() {
        if b.is_ascii_digit() {
            if len < buf.len() {
                buf[len] = b;
                len += 1;
            } else {
                return digits(haystack).contains(needle);
            }
        }
    }
    buf[..len].windows(needle.len()).any(|w| w == needle.as_bytes())
}

impl ContactQuery {
    pub fn new(query: &str) -> Self {
        let folded = fold(query.trim());
        let folded_ascii = folded.is_ascii();
        let has_space = folded.contains(' ');
        let d = digits(&folded);
        let phone_digits = (d.len() >= 3 && !folded.chars().any(char::is_alphabetic)).then_some(d);
        ContactQuery {
            folded,
            folded_ascii,
            has_space,
            phone_digits,
        }
    }

    pub fn matches(&self, contact: &Contact) -> bool {
        let q = self.folded.as_str();
        if q.is_empty() {
            return true;
        }
        let hit = |s: &str| contains_folded_str(s, q, self.folded_ascii);
        let parts = [
            contact.get("prefix").trim(),
            contact.get("firstName").trim(),
            contact.get("middleName").trim(),
            contact.get("lastName").trim(),
            contact.get("suffix").trim(),
        ];
        let has_person_name = parts.iter().any(|p| !p.is_empty());
        if has_person_name {
            if !self.has_space {
                if parts.iter().any(|p| hit(p)) {
                    return true;
                }
            } else if hit(&contact.person_name()) {
                return true;
            }
        }
        let nick = contact.field(Field::Nickname);
        let company = contact.field(Field::Company);
        if hit(nick) || hit(company) {
            return true;
        }
        let mut any_email = false;
        for (_, email) in contact.labeled_iter(Multi::Email) {
            any_email = true;
            if hit(email) {
                return true;
            }
        }
        // Only a card with no person name, nickname, company or email can get its
        // display_name() from its first phone number or "No Name".
        if !has_person_name
            && nick.trim().is_empty()
            && company.trim().is_empty()
            && !any_email
            && hit(&contact.display_name())
        {
            return true;
        }
        self.phone_digits
            .as_deref()
            .is_some_and(|d| contact.labeled_iter(Multi::Phone).any(|(_, p)| digits_contain(p, d)))
    }
}

impl Contact {
    /// Applies `changes` to this card; an error names a value to remove
    /// that is not there. That is judged on the card as it was: two
    /// removals may name the same value (one number written two ways).
    pub fn apply(&mut self, changes: &[Change]) -> Result<(), String> {
        for c in changes {
            if let Change::Remove(m, v) | Change::RemoveExact(m, Labeled { value: v, .. }, _) = c
                && self.has(c)
            {
                return Err(format!("{} has no {} {v}", self.display_name(), m.noun()));
            }
        }
        for c in changes {
            match c {
                Change::Set(f, v) => {
                    if v.is_empty() {
                        self.0.remove(f.key());
                    } else {
                        self.0.insert(f.key().into(), json!(v));
                    }
                }
                Change::Add(..) | Change::Remove(..) | Change::RemoveExact(..) | Change::Addresses(..)
                    if self.has(c) => {}
                Change::Company(is) => _ = self.0.insert("isCompany".into(), json!(is)),
                Change::Addresses(list) => {
                    let old: Vec<Value> = self
                        .0
                        .get("streetAddresses")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut unused: Vec<(Address, Value)> =
                        old.into_iter().filter_map(|e| Some((address_of(&e)?, e))).collect();
                    let entries: Vec<Value> = list
                        .iter()
                        .map(|a| match unused.iter().position(|(o, _)| o == a) {
                            Some(i) => unused.remove(i).1,
                            None => address_entry(a),
                        })
                        .collect();
                    if entries.is_empty() {
                        self.0.remove("streetAddresses");
                    } else {
                        self.0.insert("streetAddresses".into(), Value::Array(entries));
                    }
                }
                Change::Add(m, l) => {
                    let list = self.0.entry(m.key()).or_insert(Value::Null);
                    if !list.is_array() {
                        *list = json!([]);
                    }
                    let arr = list.as_array_mut().expect("just made an array");
                    // A value with no label is stored with none, as iCloud
                    // sent it.
                    let mut e = Map::new();
                    if !l.label.is_empty() {
                        e.insert("label".into(), json!(l.label));
                    }
                    e.insert("field".into(), json!(l.value));
                    arr.push(Value::Object(e));
                }
                Change::Remove(m, _) | Change::RemoveExact(m, ..) => {
                    let arr = self.0.get_mut(m.key()).and_then(Value::as_array_mut);
                    let arr = arr.expect("has() found the value in an array");
                    if let Change::RemoveExact(_, _, nth) = c {
                        let at: Vec<usize> = (0..arr.len())
                            .filter(|&i| labeled(&arr[i]).is_some_and(|l| c.removes(&l)))
                            .collect();
                        arr.remove(*at.get(*nth).unwrap_or(&at[at.len() - 1]));
                    } else {
                        arr.retain(|e| !labeled(e).is_some_and(|l| c.removes(&l)));
                    }
                    if arr.is_empty() {
                        self.0.remove(m.key());
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether the card already is as `change` would make it.
    pub fn has(&self, change: &Change) -> bool {
        match change {
            Change::Set(f, v) => self.field(*f) == v,
            Change::Add(m, l) => self
                .values(*m)
                .iter()
                .any(|e| m.matches(&e.value, &l.value) && e.label == l.label),
            Change::Remove(m, _) | Change::RemoveExact(m, ..) => !self.values(*m).iter().any(|e| change.removes(e)),
            Change::Addresses(list) => self.addresses() == *list,
            Change::Company(is) => self.is_company() == *is,
        }
    }
}

/// Lowercase, with typographic apostrophes as plain ones.
pub use icloud_app::cli::fold;

#[cfg(test)]
mod tests {
    use super::*;

    fn card(v: Value) -> Contact {
        Contact(v.as_object().unwrap().clone())
    }

    #[test]
    fn names_fall_back_like_contacts() {
        assert_eq!(
            card(json!({"firstName": "Ann", "lastName": "Lee"})).display_name(),
            "Ann Lee"
        );
        assert_eq!(
            card(json!({"companyName": "Acme", "isCompany": true, "firstName": "Bo"})).display_name(),
            "Acme"
        );
        assert_eq!(
            card(json!({"phones": [{"label": "MOBILE", "field": "+1 555"}]})).display_name(),
            "+1 555"
        );
        assert_eq!(card(json!({})).display_name(), "No Name");
    }

    #[test]
    fn names_without_a_letter_first_sort_last() {
        let mut cards = [
            json!({"firstName": "Maude", "lastName": "(Neighbor)"}),
            json!({"phones": [{"label": "MOBILE", "field": "+1 555"}]}),
            json!({"firstName": "Bob", "lastName": "berg"}),
            json!({"firstName": "Ann", "lastName": "Lee"}),
            json!({"companyName": "#1 Plumber", "isCompany": true}),
        ]
        .map(card);
        cards.sort_by_cached_key(Contact::sort_key);
        let names: Vec<_> = cards.iter().map(Contact::display_name).collect();
        assert_eq!(
            names,
            ["Bob berg", "Ann Lee", "#1 Plumber", "Maude (Neighbor)", "+1 555"]
        );
    }

    #[test]
    fn an_edit_keeps_what_it_does_not_touch() {
        let mut c = card(json!({
            "contactId": "A", "etag": "e", "firstName": "Ann",
            "photo": {"url": "https://p", "crop": {"x": 0}},
            "profiles": [{"field": "x", "user": "ann"}],
            "phones": [{"label": "MOBILE", "field": "+1 (555) 010-0100"}],
        }));
        c.apply(&[
            Change::Set(Field::Last, "Lee".into()),
            Change::Set(Field::First, String::new()),
            Change::Add(Multi::Email, parse_labeled("work=ann@acme.com", "HOME")),
            Change::Remove(Multi::Phone, "15550100100".into()),
        ])
        .unwrap();
        assert_eq!(c.0["lastName"], "Lee");
        assert!(!c.0.contains_key("firstName") && !c.0.contains_key("phones"));
        assert_eq!(c.0["photo"]["url"], "https://p");
        assert_eq!(c.0["profiles"][0]["user"], "ann");
        assert_eq!(
            c.values(Multi::Email),
            [Labeled {
                label: "WORK".into(),
                value: "ann@acme.com".into()
            }]
        );
        assert!(c.apply(&[Change::Remove(Multi::Phone, "999".into())]).is_err());
    }

    /// Two removals that name one stored number (written two ways, or the
    /// same twice) are one removal, not an error for the second.
    #[test]
    fn two_removals_of_one_number_both_succeed() {
        let mut c = card(
            json!({ "phones": [{"label": "HOME", "field": "555-010-0199"}, {"label": "WORK", "field": "+1 555 010 0199"}] }),
        );
        c.apply(&[
            Change::Remove(Multi::Phone, "555-010-0199".into()),
            Change::Remove(Multi::Phone, "+1 555 010 0199".into()),
        ])
        .unwrap();
        assert!(c.values(Multi::Phone).is_empty());
        assert!(c.apply(&[Change::Remove(Multi::Phone, "555-010-0199".into())]).is_err());
    }

    /// A phone iCloud holds with no digits in it (typed on another device)
    /// can still be named, and so removed, by what it says.
    #[test]
    fn a_phone_with_no_digits_is_matched_as_written() {
        let mut c = card(
            json!({ "phones": [{"label": "WORK", "field": "ext. office"}, {"label": "HOME", "field": "+1 555"}] }),
        );
        c.apply(&[Change::Remove(Multi::Phone, " ext. office".into())]).unwrap();
        assert_eq!(c.values(Multi::Phone).len(), 1);
        assert!(!Multi::Phone.matches("ext. office", "ext. home"));
    }

    #[test]
    fn labels_and_birthdays() {
        assert_eq!(parse_labeled("https://x.org/?a=b", "HOMEPAGE").label, "HOMEPAGE");
        assert_eq!(
            parse_labeled("WhatsApp=+62 812", "MOBILE"),
            Labeled {
                label: "WhatsApp".into(),
                value: "+62 812".into()
            }
        );
        assert_eq!(label_display("IPHONE"), "iPhone");
        assert_eq!(label_display("Ponsel"), "Ponsel");
        assert_eq!(parse_birthday("1990-5-1").unwrap(), "1990-05-01");
        assert_eq!(parse_birthday("--02-29").unwrap(), "1604-02-29");
        assert_eq!(birthday_display("1604-02-29"), "02-29");
        assert!(parse_birthday("1990-13-01").is_err());
        assert_eq!(parse_birthday(" ").unwrap(), "");
        assert!(parse_birthday("--").is_err());
    }

    #[test]
    fn matches_names_emails_and_phone_digits() {
        let c = card(
            json!({"firstName": "Zoë", "lastName": "O’Brien", "phones": [{"label": "MOBILE", "field": "+358 46 882"}], "emailAddresses": [{"label": "HOME", "field": "Zoe@Example.com"}]}),
        );
        assert!(c.matches("o'brien"));
        assert!(c.matches("zoë o'brien"));
        assert!(c.matches("zoe@example"));
        assert!(c.matches("46882"));
        assert!(!c.matches("12"));

        // Nameless card falls back to display_name() ("No Name" or first phone).
        let empty = card(json!({"contactId": "E"}));
        assert!(empty.matches("no name"));
        let phone_only = card(json!({"contactId": "P", "phones": [{"label": "HOME", "field": "+1 (555) 123"}]}));
        assert!(phone_only.matches("+1 (555)"));
        assert!(phone_only.matches("555123"));
    }
}
