//! Addresses as a header writes them. From cloudmail v0.9.0 `crates/cloudmail-api/src/gmail.rs`
//! (the address helpers its iCloud code used).

use crate::text::split_addresses;
use crate::types::Address;

/// One address from `Name <a@b>`, `"Last, First" <a@b>` or `a@b`.
pub fn address_from(s: &str) -> Address {
    let s = s.trim();
    match (s.rfind('<'), s.rfind('>')) {
        (Some(l), Some(r)) if l < r => {
            let name = s[..l].trim().trim_matches('"').replace("\\\"", "\"").trim().to_string();
            Address {
                name: Some(name).filter(|n| !n.is_empty()),
                email: s[l + 1..r].trim().to_string(),
            }
        }
        _ => Address {
            name: None,
            email: s.trim_matches(|c| c == '<' || c == '>' || c == '"').to_string(),
        },
    }
}

/// Every address in a header such as To or Cc.
pub fn addresses(header: &str) -> Vec<Address> {
    split_addresses(header)
        .iter()
        .map(|a| address_from(a))
        .filter(|a| a.email.contains('@'))
        .collect()
}

/// Header text as RFC 2047 when it isn't plain ASCII; line breaks are dropped either way.
fn encode_words(s: &str) -> String {
    let s: String = s.chars().filter(|c| *c != '\r' && *c != '\n').collect();
    if s.is_ascii() {
        return s;
    }
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in s.chars() {
        if chunk.len() + c.len_utf8() > 45 {
            words.push(format!(
                "=?UTF-8?B?{}?=",
                icloud_session::base64::encode(chunk.as_bytes())
            ));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() {
        words.push(format!(
            "=?UTF-8?B?{}?=",
            icloud_session::base64::encode(chunk.as_bytes())
        ));
    }
    words.join("\r\n ")
}

/// `Name <a@b>` for a header, the name quoted or encoded as needed.
pub fn format_address(a: &Address) -> String {
    let email: String = a
        .email
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '<' | '>' | ',' | '"'))
        .collect();
    match a.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        None => email,
        Some(n) if !n.is_ascii() => format!("{} <{email}>", encode_words(n)),
        Some(n) if n.chars().any(|c| "()<>[]:;@\\,.\"".contains(c)) => {
            format!(
                "\"{}\" <{email}>",
                n.replace(['\r', '\n'], "").replace('\\', "\\\\").replace('"', "\\\"")
            )
        }
        Some(n) => format!("{} <{email}>", n.replace(['\r', '\n'], "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read_from_a_header_and_written_back() {
        let list = addresses("Bob Lee <bob@example.com>, \"Lee, Ann\" <ann@example.com>; carol@example.com, nobody");
        let shown: Vec<(Option<&str>, &str)> = list.iter().map(|a| (a.name.as_deref(), a.email.as_str())).collect();
        assert_eq!(
            shown,
            [
                (Some("Bob Lee"), "bob@example.com"),
                (Some("Lee, Ann"), "ann@example.com"),
                (None, "carol@example.com")
            ]
        );
        assert_eq!(format_address(&list[0]), "Bob Lee <bob@example.com>");
        assert_eq!(format_address(&list[1]), "\"Lee, Ann\" <ann@example.com>");
        assert_eq!(format_address(&list[2]), "carol@example.com");
        // A name that is not ASCII goes as an encoded word, and nothing breaks out of the header.
        let ana = format_address(&address_from("Ana Álvarez <ana@example.net>"));
        assert!(
            ana.starts_with("=?UTF-8?B?") && ana.ends_with(" <ana@example.net>"),
            "{ana}"
        );
        let injected = Address {
            name: Some("Eve\r\nBcc: x@example.com".into()),
            email: "eve@example.com>\r\n".into(),
        };
        assert!(!format_address(&injected).contains(['\r', '\n']));
    }
}
