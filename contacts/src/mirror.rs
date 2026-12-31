//! One-way Markdown mirror of iCloud Contacts (`icloud contacts sync`).
//!
//! Layout under `--dir` (default `~/Contacts/iCloud`, dirs `0700`, files `0600`):
//! - `<slug>-<shortid>.md`: per-contact Markdown with YAML frontmatter and structured sections
//!   (name, company, emails, phones, addresses, URLs, birthday, notes, ID).
//! - `_status.json`: last sync timestamp and counts.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use icloud_app::store::{ensure_private_dir, write_private_if_changed};
use serde::Serialize;

use crate::model::{self, Contact, Field, Multi};
use crate::store::Cache;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorReport {
    pub dir: PathBuf,
    pub written: usize,
    pub removed: usize,
}

#[derive(Debug, Serialize)]
struct StatusFile {
    synced_at: String,
    contacts: usize,
    written: usize,
    removed: usize,
}

/// Default mirror directory: `~/Contacts/iCloud` when `$HOME` is set.
pub fn default_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join("Contacts").join("iCloud"))
}

/// Deterministic 10-hex-char ID hash so similarly prefixed IDs (e.g. `BULK-0001`, `BULK-0002`) never collide.
fn short_id(id: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in id.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    format!("{:010x}", h & 0x00ff_ffff_ffff)
}

fn slugify(s: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(48);
    let mut prev_dash = true;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn yaml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn clean_inline(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else if c.is_control() {
                '?'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn clean_block(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// Formats Unix seconds as RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`) using Howard Hinnant's civil-from-days algorithm.
fn format_utc_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn now_utc_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc_rfc3339(secs)
}

/// Filename for a mirrored contact: `<slug>-<shortid>.md`.
pub fn contact_filename(c: &Contact) -> String {
    let slug = slugify(&c.display_name(), "contact");
    let sid = short_id(c.id());
    format!("{slug}-{sid}.md")
}

/// Renders one contact as read-only Markdown with YAML frontmatter and structured sections.
pub fn render_contact(c: &Contact, is_me: bool) -> String {
    let name = clean_inline(&c.display_name());
    let company = clean_inline(c.field(Field::Company));
    let job_title = clean_inline(c.field(Field::JobTitle));
    let department = clean_inline(c.field(Field::Department));
    let nickname = clean_inline(c.field(Field::Nickname));
    let birthday = clean_inline(&model::birthday_display(c.field(Field::Birthday)));
    let emails = c.values(Multi::Email);
    let phones = c.values(Multi::Phone);
    let urls = c.values(Multi::Url);
    let addresses = c.addresses();
    let notes = clean_block(c.field(Field::Notes).trim());

    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("id: {}\n", yaml_quote(c.id())));
    out.push_str(&format!("name: {}\n", yaml_quote(&name)));
    if !company.is_empty() {
        out.push_str(&format!("company: {}\n", yaml_quote(&company)));
    }
    if !job_title.is_empty() {
        out.push_str(&format!("job_title: {}\n", yaml_quote(&job_title)));
    }
    if !department.is_empty() {
        out.push_str(&format!("department: {}\n", yaml_quote(&department)));
    }
    if !nickname.is_empty() {
        out.push_str(&format!("nickname: {}\n", yaml_quote(&nickname)));
    }
    if c.is_company() {
        out.push_str("is_company: true\n");
    }
    if is_me {
        out.push_str("me: true\n");
    }
    if !emails.is_empty() {
        out.push_str("emails:\n");
        for e in &emails {
            out.push_str(&format!("  - {}\n", yaml_quote(&clean_inline(&e.value))));
        }
    }
    if !phones.is_empty() {
        out.push_str("phones:\n");
        for p in &phones {
            out.push_str(&format!("  - {}\n", yaml_quote(&clean_inline(&p.value))));
        }
    }
    if !birthday.is_empty() {
        out.push_str(&format!("birthday: {}\n", yaml_quote(&birthday)));
    }
    out.push_str("source: icloud-contacts\n");
    out.push_str("read_only: true\n");
    out.push_str("---\n\n");

    out.push_str(&format!("# {name}{}\n\n", if is_me { " (me)" } else { "" }));
    out.push_str(&format!("- **ID:** `{}`\n", clean_inline(c.id())));
    if !nickname.is_empty() {
        out.push_str(&format!("- **Nickname:** {nickname}\n"));
    }
    if !company.is_empty() && !c.is_company() {
        out.push_str(&format!("- **Company:** {company}\n"));
    }
    if !job_title.is_empty() {
        out.push_str(&format!("- **Job Title:** {job_title}\n"));
    }
    if !department.is_empty() {
        out.push_str(&format!("- **Department:** {department}\n"));
    }
    if !birthday.is_empty() {
        out.push_str(&format!("- **Birthday:** {birthday}\n"));
    }

    if !emails.is_empty() {
        out.push_str("\n## Emails\n\n");
        for e in &emails {
            out.push_str(&format!(
                "- **{}:** {}\n",
                clean_inline(&model::label_display(&e.label)),
                clean_inline(&e.value)
            ));
        }
    }
    if !phones.is_empty() {
        out.push_str("\n## Phones\n\n");
        for p in &phones {
            out.push_str(&format!(
                "- **{}:** {}\n",
                clean_inline(&model::label_display(&p.label)),
                clean_inline(&p.value)
            ));
        }
    }
    if !addresses.is_empty() {
        out.push_str("\n## Addresses\n\n");
        for a in &addresses {
            let place = [
                a.street.replace('\n', ", "),
                a.city.clone(),
                a.state.clone(),
                a.postal_code.clone(),
                a.country.clone(),
            ]
            .into_iter()
            .map(|s| clean_inline(&s))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
            if !place.is_empty() {
                out.push_str(&format!(
                    "- **{}:** {place}\n",
                    clean_inline(&model::label_display(&a.label))
                ));
            }
        }
    }
    if !urls.is_empty() {
        out.push_str("\n## URLs\n\n");
        for u in &urls {
            out.push_str(&format!(
                "- **{}:** {}\n",
                clean_inline(&model::label_display(&u.label)),
                clean_inline(&u.value)
            ));
        }
    }
    if !notes.is_empty() {
        out.push_str(&format!("\n## Notes\n\n{notes}\n"));
    }
    out
}

/// Writes per-contact Markdown files and `_status.json` into `dir`, pruning deleted/renamed contacts.
/// A cache no sync filled is refused: it would read as every contact deleted.
pub fn sync_dir(dir: &Path, cache: &Cache) -> io::Result<MirrorReport> {
    if cache.tokens.is_none() {
        return Err(io::Error::other(
            "the contacts have not been fetched yet (run `icloud contacts sync`)",
        ));
    }
    ensure_private_dir(dir)?;
    let mut kept = HashSet::with_capacity(cache.contacts.len());
    let mut written = 0usize;

    let mut jsonl = String::new();
    for c in &cache.contacts {
        let filename = contact_filename(c);
        let path = dir.join(&filename);
        let md = render_contact(c, cache.is_me(c));
        if write_private_if_changed(&path, md.as_bytes())? {
            written += 1;
        }
        kept.insert(OsString::from(filename));
        let phones: Vec<String> = c.values(Multi::Phone).into_iter().map(|p| p.value).collect();
        let emails: Vec<String> = c.values(Multi::Email).into_iter().map(|e| e.value).collect();
        if let Ok(line) = serde_json::to_string(&serde_json::json!({
            "id": c.id(),
            "name": c.display_name(),
            "first": c.field(Field::First),
            "last": c.field(Field::Last),
            "company": c.field(Field::Company),
            "phones": phones,
            "emails": emails,
            "birthday": c.field(Field::Birthday),
            "notes": c.field(Field::Notes),
        })) {
            jsonl.push_str(&line);
            jsonl.push('\n');
        }
    }
    write_private_if_changed(&dir.join("contacts.jsonl"), jsonl.as_bytes())?;

    let mut removed = 0usize;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if s.starts_with('.') || !s.ends_with(".md") {
            continue;
        }
        if !kept.contains(&name)
            && entry.file_type().is_ok_and(|ft| ft.is_file())
            && fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }

    let status = StatusFile {
        synced_at: now_utc_rfc3339(),
        contacts: cache.contacts.len(),
        written,
        removed,
    };
    icloud_app::store::write_json(&dir.join("_status.json"), &status)?;

    Ok(MirrorReport {
        dir: dir.to_path_buf(),
        written,
        removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn utc_rfc3339_formatting_matches_known_timestamps() {
        assert_eq!(format_utc_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
        // Leap day: 2024-02-29T12:34:56Z = 1709210096
        assert_eq!(format_utc_rfc3339(1_709_210_096), "2024-02-29T12:34:56Z");
    }

    #[test]
    fn a_cache_no_sync_filled_deletes_nothing() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let kept = dir.path().join("ann.md");
        fs::write(&kept, "Ann").unwrap();
        assert!(sync_dir(dir.path(), &Cache::default()).is_err());
        assert!(kept.is_file());
    }

    #[test]
    fn renders_contact_and_generates_unique_filenames() {
        let c = Contact(
            json!({
                "contactId": "ANN-LEE",
                "firstName": "Ann",
                "lastName": "Lee",
                "companyName": "Acme",
                "jobTitle": "Engineer",
                "phones": [{"label": "MOBILE", "field": "+1 555 0100"}],
                "emailAddresses": [{"label": "WORK", "field": "ann@acme.example"}],
                "streetAddresses": [{"label": "HOME", "field": {"street": "1 Main St", "city": "Springfield"}}],
                "birthday": "1990-05-01",
                "notes": "Key note"
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        let md = render_contact(&c, false);
        assert!(md.starts_with("---\nid: \"ANN-LEE\"\nname: \"Ann Lee\"\n"));
        assert!(md.contains("company: \"Acme\"\n"));
        assert!(md.contains("birthday: \"1990-05-01\"\n"));
        assert!(md.contains("## Emails\n\n- **work:** ann@acme.example\n"));
        assert!(md.contains("## Phones\n\n- **mobile:** +1 555 0100\n"));
        assert!(md.contains("## Addresses\n\n- **home:** 1 Main St, Springfield\n"));
        assert!(md.contains("## Notes\n\nKey note\n"));

        let b1 = Contact(
            json!({"contactId": "BULK-0001", "firstName": "Person"})
                .as_object()
                .unwrap()
                .clone(),
        );
        let b2 = Contact(
            json!({"contactId": "BULK-0002", "firstName": "Person"})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_ne!(contact_filename(&b1), contact_filename(&b2));
    }
}
