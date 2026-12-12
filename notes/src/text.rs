//! The Qt app's string rules, where its behaviour shows them: lengths and
//! cuts count UTF-16 units, comparing "ignoring case" folds each character,
//! and a digit is any decimal digit of the Basic Multilingual Plane.

pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The first `n` UTF-16 units of `s`. A cut through a character outside the
/// Basic Multilingual Plane leaves half of it, which prints as U+FFFD.
pub fn left_utf16(s: &str, n: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for c in s.chars() {
        if units + c.len_utf16() > n {
            if units < n {
                out.push(char::REPLACEMENT_CHARACTER);
            }
            break;
        }
        units += c.len_utf16();
        out.push(c);
    }
    out
}

/// `c` with its case folded away, one character for one (Unicode's simple
/// case folding, from the standard library's mappings: through upper case,
/// so that "ſ" meets "s" and "ς" meets "σ").
fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    // The dotless i has an upper case but folds only in Turkic languages.
    if c == 'ı' {
        return c;
    }
    let single = |mut mapped: std::char::ToUppercase| match (mapped.next(), mapped.next()) {
        (Some(one), None) => Some(one),
        _ => None,
    };
    let upper = single(c.to_uppercase()).unwrap_or(c);
    let mut lower = upper.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => upper,
    }
}

pub fn folded(s: &str) -> Vec<char> {
    s.chars().map(fold).collect()
}

pub fn eq_ignoring_case(a: &str, b: &str) -> bool {
    a.chars().map(fold).eq(b.chars().map(fold))
}

/// Whether `haystack` (already [`folded`]) holds `needle` (also folded).
#[cfg_attr(not(test), allow(dead_code))]
pub fn folded_contains(haystack: &[char], needle: &[char]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle)
}

/// Streaming, allocation-free [`folded_contains`] directly over raw `haystack`
/// and a pre-[`folded`] `needle`.
pub fn contains_folded(haystack: &str, needle: &[char]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    if haystack.is_ascii() {
        if !needle.iter().all(|c| c.is_ascii()) {
            return false;
        }
        let h = haystack.as_bytes();
        let n_len = needle.len();
        if h.len() < n_len {
            return false;
        }
        let first_b = first as u8;
        let last = h.len() - n_len;
        let mask = if first_b.is_ascii_lowercase() { 0x20 } else { 0 };
        return (0..=last).any(|i| {
            (h[i] | mask) == first_b
                && rest
                    .iter()
                    .enumerate()
                    .all(|(j, &want)| h[i + 1 + j].to_ascii_lowercase() == want as u8)
        });
    }
    for (idx, c) in haystack.char_indices() {
        if fold(c) == first {
            let mut tail = haystack[idx + c.len_utf8()..].chars();
            if rest.iter().all(|&want| tail.next().is_some_and(|hc| fold(hc) == want)) {
                return true;
            }
        }
    }
    false
}

/// A decimal digit, in any script of the Basic Multilingual Plane (Unicode `Nd`).
pub fn is_digit(c: char) -> bool {
    matches!(
        c,
        '\u{0030}'..='\u{0039}'
            | '\u{0660}'..='\u{0669}'
            | '\u{06f0}'..='\u{06f9}'
            | '\u{07c0}'..='\u{07c9}'
            | '\u{0966}'..='\u{096f}'
            | '\u{09e6}'..='\u{09ef}'
            | '\u{0a66}'..='\u{0a6f}'
            | '\u{0ae6}'..='\u{0aef}'
            | '\u{0b66}'..='\u{0b6f}'
            | '\u{0be6}'..='\u{0bef}'
            | '\u{0c66}'..='\u{0c6f}'
            | '\u{0ce6}'..='\u{0cef}'
            | '\u{0d66}'..='\u{0d6f}'
            | '\u{0de6}'..='\u{0def}'
            | '\u{0e50}'..='\u{0e59}'
            | '\u{0ed0}'..='\u{0ed9}'
            | '\u{0f20}'..='\u{0f29}'
            | '\u{1040}'..='\u{1049}'
            | '\u{1090}'..='\u{1099}'
            | '\u{17e0}'..='\u{17e9}'
            | '\u{1810}'..='\u{1819}'
            | '\u{1946}'..='\u{194f}'
            | '\u{19d0}'..='\u{19d9}'
            | '\u{1a80}'..='\u{1a89}'
            | '\u{1a90}'..='\u{1a99}'
            | '\u{1b50}'..='\u{1b59}'
            | '\u{1bb0}'..='\u{1bb9}'
            | '\u{1c40}'..='\u{1c49}'
            | '\u{1c50}'..='\u{1c59}'
            | '\u{a620}'..='\u{a629}'
            | '\u{a8d0}'..='\u{a8d9}'
            | '\u{a900}'..='\u{a909}'
            | '\u{a9d0}'..='\u{a9d9}'
            | '\u{a9f0}'..='\u{a9f9}'
            | '\u{aa50}'..='\u{aa59}'
            | '\u{abf0}'..='\u{abf9}'
            | '\u{ff10}'..='\u{ff19}'
    )
}

/// A whole number as the app reads one from an argument: spaces around it
/// and a sign are fine, anything else is not a number.
pub fn to_int(s: &str) -> Option<i32> {
    s.trim().parse().ok()
}

/// The path's last component and what is before it ("" for a bare name).
pub fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(slash) => (&path[..slash], &path[slash + 1..]),
        None => ("", path),
    }
}

/// The entry for Notes' default folder, "Notes": the notes outside any folder,
/// which are at the top of the vault (`""` is All Notes, every note). No
/// folder's directory can be called `.`, so the id is never a folder's.
pub const UNFILED: &str = ".";

/// `folder/name`, or `name` in the vault root (or in [`UNFILED`]).
pub fn join_path(folder: &str, name: &str) -> String {
    if folder.is_empty() || folder == UNFILED {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_counts_utf16_units() {
        assert_eq!(left_utf16("abc", 2), "ab");
        assert_eq!(left_utf16("abc", 9), "abc");
        assert_eq!(left_utf16("a😀b", 3), "a😀");
        assert_eq!(left_utf16("a😀b", 2), "a\u{fffd}");
        assert_eq!(utf16_len("a😀"), 3);
    }

    #[test]
    fn case_is_folded_a_character_at_a_time() {
        assert!(eq_ignoring_case("Straße", "STRAßE"));
        assert!(!eq_ignoring_case("Straße", "STRASSE"));
        assert!(eq_ignoring_case("ſ", "S"));
        assert!(eq_ignoring_case("ὈΔΥΣΣΕΎΣ", "ὀδυσσεύς"));
        assert!(!eq_ignoring_case("ı", "I"));
        assert!(eq_ignoring_case("İ", "İ"));
        assert!(folded_contains(&folded("Hello Wörld"), &folded("WÖR")));
        assert!(!folded_contains(&folded("Hello"), &folded("xyz")));
        for (hay, needle) in [
            ("Hello World", "world"),
            ("Hello World", "WORLD"),
            ("Hello World", ""),
            ("Hi", "longer"),
            ("Hello Wörld", "WÖR"),
            ("Straße", "STRAßE"),
            ("Straße", "STRASSE"),
            ("long ſ text", "S TEXT"),
            ("ὈΔΥΣΣΕΎΣ", "δυσσεύς"),
            ("ı", "I"),
            ("123-ABC", "3-ab"),
        ] {
            let fneedle = folded(needle);
            assert_eq!(
                contains_folded(hay, &fneedle),
                folded_contains(&folded(hay), &fneedle),
                "hay={hay:?} needle={needle:?}"
            );
        }
    }

    #[test]
    fn digits_and_whole_numbers() {
        assert!(is_digit('7') && is_digit('٣') && !is_digit('x') && !is_digit('½'));
        assert_eq!(to_int(" +12 "), Some(12));
        assert_eq!(to_int("-3"), Some(-3));
        assert_eq!(to_int("1.5"), None);
        assert_eq!(to_int(""), None);
    }

    #[test]
    fn paths_split_at_the_last_slash() {
        assert_eq!(split_path("a/b/c.md"), ("a/b", "c.md"));
        assert_eq!(split_path("c.md"), ("", "c.md"));
        assert_eq!(join_path("", "c.md"), "c.md");
        assert_eq!(join_path("a", "c.md"), "a/c.md");
    }
}
