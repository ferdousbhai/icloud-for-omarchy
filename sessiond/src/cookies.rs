//! The cookie jar: icloud.com cookies with their expiry, merged by name.
//! Header parsing is ported from icloud-md's `session.js`
//! (`parseCookieHeader`, `parseSetCookieName`, `mergeSetCookiesIntoSession`).

use serde::{Deserialize, Deserializer, Serialize};

/// The persistent sign-in cookie; its expiry is the session's `ExpiresAt`.
pub const TOKEN: &str = "X-APPLE-WEBAUTH-TOKEN";
/// Find My's authorization, a session cookie set once the password has
/// been entered on www.icloud.com/find; without it `findme` answers 450.
pub const FIND_MY: &str = "X-APPLE-WEBAUTH-FMIP";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Missing or null reads as `.icloud.com`.
    #[serde(default = "default_domain", deserialize_with = "domain_or_default")]
    pub domain: String,
    /// Missing or null reads as `/`.
    #[serde(default = "default_path", deserialize_with = "path_or_default")]
    pub path: String,
    /// Unix seconds; `None` for a session cookie.
    #[serde(default)]
    pub expires: Option<u64>,
}

fn default_domain() -> String {
    ".icloud.com".into()
}

fn default_path() -> String {
    "/".into()
}

fn domain_or_default<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_else(default_domain))
}

fn path_or_default<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_else(default_path))
}

impl Cookie {
    pub fn new(name: &str, value: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: value.into(),
            domain: default_domain(),
            path: default_path(),
            expires: None,
        }
    }
}

/// True when `domain` (with or without a leading dot) is `base` or a subdomain
/// of it, compared ASCII case-insensitively.
pub(crate) fn domain_within(domain: &str, base: &str) -> bool {
    let host = domain.trim_start_matches('.');
    host.eq_ignore_ascii_case(base)
        || (host.len() > base.len()
            && host.is_char_boundary(host.len() - base.len() - 1)
            && host.as_bytes()[host.len() - base.len() - 1] == b'.'
            && host[host.len() - base.len()..].eq_ignore_ascii_case(base))
}

/// True for icloud.com / icloud.com.cn and any subdomain, with or without a leading dot.
pub fn is_icloud_domain(domain: &str) -> bool {
    domain_within(domain, "icloud.com") || domain_within(domain, "icloud.com.cn")
}

/// True for apple.com / apple.com.cn and any subdomain (idmsa.apple.com,
/// Apple's sign-in frame), with or without a leading dot.
pub fn is_apple_domain(domain: &str) -> bool {
    domain_within(domain, "apple.com") || domain_within(domain, "apple.com.cn")
}

/// icloud.com's mark of a browser trusted after 2FA.
pub const HSA_TRUST: &str = "X-APPLE-WEBAUTH-HSA-TRUST";

/// Whether a cookie is device trust: what "Trust this browser" leaves for
/// the next sign-in to skip 2FA, and none of the session itself. That is
/// icloud.com's [`HSA_TRUST`] and the sign-in frame's `DES…` cookies (one
/// per trusted Apple ID, holding its trust token).
pub fn is_trust_cookie(name: &str, domain: &str) -> bool {
    (name == HSA_TRUST && is_icloud_domain(domain)) || (name.starts_with("DES") && is_apple_domain(domain))
}

/// The device-trust cookies among `cookies` (see [`is_trust_cookie`]):
/// none empty or expired at `now`, the last of each name, domain and path.
pub fn trust_cookies(cookies: impl IntoIterator<Item = Cookie>, now: u64) -> Vec<Cookie> {
    let mut trust: Vec<Cookie> = Vec::new();
    for cookie in cookies {
        if !is_trust_cookie(&cookie.name, &cookie.domain)
            || cookie.value.is_empty()
            || cookie.expires.is_some_and(|e| e <= now)
        {
            continue;
        }
        let same = |c: &Cookie| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path;
        match trust.iter_mut().find(|c| same(c)) {
            Some(existing) => *existing = cookie,
            None => trust.push(cookie),
        }
    }
    trust
}

/// `Name1=Value1; Name2=Value2` of the cookies not yet expired at `now`.
pub fn header(cookies: &[Cookie], now: u64) -> String {
    cookies
        .iter()
        .filter(|c| c.expires.is_none_or(|e| e > now))
        .map(|c| format!("{}={}", c.name, c.value))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The token cookie's expiry, 0 when it is a session cookie or missing.
pub fn token_expiry(cookies: &[Cookie]) -> u64 {
    cookies
        .iter()
        .find(|c| c.name == TOKEN)
        .and_then(|c| c.expires)
        .unwrap_or(0)
}

/// The jar holds an unexpired Find My cookie.
pub fn find_my_cookie(cookies: &[Cookie], now: u64) -> bool {
    cookies
        .iter()
        .any(|c| c.name == FIND_MY && c.expires.is_none_or(|e| e > now))
}

/// The dsid in X-APPLE-WEBAUTH-USER (`"v=1:s=0:d=12345"`), if any.
pub fn user_dsid(cookies: &[Cookie]) -> Option<String> {
    let user = cookies.iter().find(|c| c.name == "X-APPLE-WEBAUTH-USER")?;
    user.value
        .trim_matches('"')
        .split(':')
        .find_map(|part| part.strip_prefix("d="))
        .filter(|d| !d.is_empty())
        .map(str::to_string)
}

/// One parsed `Set-Cookie` header.
#[derive(Debug, PartialEq, Eq)]
struct SetCookie {
    pub name: String,
    pub value: String,
    pub domain: Option<String>,
    pub path: Option<String>,
    /// Unix seconds from `Max-Age` (preferred) or `Expires`.
    pub expires: Option<u64>,
}

fn parse_set_cookie(header: &str, now: u64) -> Option<SetCookie> {
    let mut parts = header.split(';');
    let first = parts.next()?.trim();
    let eq = first.find('=')?;
    let name = first[..eq].trim();
    if name.is_empty() {
        return None;
    }
    let mut cookie = SetCookie {
        name: name.to_string(),
        value: first[eq + 1..].to_string(),
        domain: None,
        path: None,
        expires: None,
    };
    let mut max_age = None;
    for attr in parts {
        let (key, value) = match attr.find('=') {
            Some(i) => (attr[..i].trim(), attr[i + 1..].trim()),
            None => (attr.trim(), ""),
        };
        match key.to_ascii_lowercase().as_str() {
            "domain" if !value.is_empty() => cookie.domain = Some(value.to_string()),
            "path" if !value.is_empty() => cookie.path = Some(value.to_string()),
            "expires" => {
                cookie.expires = parse_cookie_date(value);
            }
            "max-age" => {
                if let Ok(secs) = value.parse::<i64>() {
                    max_age = Some(if secs <= 0 { 0 } else { now.saturating_add(secs as u64) });
                }
            }
            _ => {}
        }
    }
    if max_age.is_some() {
        cookie.expires = max_age;
    }
    Some(cookie)
}

/// A cookie `Expires` date as unix seconds, parsed leniently as RFC 6265
/// §5.1.1 says to: servers send more than the strict HTTP-date forms (Apple
/// sends `Wed, 28-Oct-2026 11:47:33 GMT`), and a date that fails to parse
/// would turn a 30-day cookie into a session one.
fn parse_cookie_date(value: &str) -> Option<u64> {
    let is_delimiter = |c: char| {
        let c = c as u32;
        c == 0x09
            || (0x20..=0x2F).contains(&c)
            || (0x3B..=0x40).contains(&c)
            || (0x5B..=0x60).contains(&c)
            || (0x7B..=0x7E).contains(&c)
    };
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let leading_digits = |t: &str, min: usize, max: usize| -> Option<u64> {
        let n = t.chars().take_while(char::is_ascii_digit).count();
        (min..=max).contains(&n).then(|| t[..n].parse().ok()).flatten()
    };
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for token in value.split(is_delimiter).filter(|t| !t.is_empty()) {
        if time.is_none() {
            let mut parts = token.splitn(3, ':');
            if let (Some(h), Some(m), Some(s)) = (parts.next(), parts.next(), parts.next())
                && let (Some(h), Some(m), Some(s)) = (
                    leading_digits(h, 1, 2),
                    leading_digits(m, 1, 2),
                    leading_digits(s, 1, 2),
                )
            {
                time = Some((h, m, s));
                continue;
            }
        }
        if day.is_none()
            && let Some(d) = leading_digits(token, 1, 2)
        {
            day = Some(d);
            continue;
        }
        if month.is_none()
            && let Some(prefix) = token.get(..3)
            && let Some(i) = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(prefix))
        {
            month = Some(i as u64 + 1);
            continue;
        }
        if year.is_none()
            && let Some(y) = leading_digits(token, 2, 4)
        {
            year = Some(match y {
                70..=99 => y + 1900,
                0..=69 => y + 2000,
                _ => y,
            });
        }
    }
    let ((h, m, s), day, month, year) = (time?, day?, month?, year?);
    if !(1..=31).contains(&day) || year < 1601 || h > 23 || m > 59 || s > 59 {
        return None;
    }
    let days = icloud_session::time::days_from_civil(year as i64, month as u32, day as u32);
    let secs = days * 86_400 + (h * 3600 + m * 60 + s) as i64;
    // Any valid pre-1970 date is already expired (0), never a session cookie (`None`).
    Some(u64::try_from(secs).unwrap_or(0))
}

/// Applies `Set-Cookie` headers to the jar by name: existing cookies update
/// in place, new names are appended, an already-expired one (Apple's way of
/// deleting) is removed. Returns whether anything changed.
pub fn merge_set_cookies<S: AsRef<str>>(jar: &mut Vec<Cookie>, headers: &[S], now: u64) -> bool {
    let mut changed = false;
    for header in headers {
        let Some(set) = parse_set_cookie(header.as_ref(), now) else {
            continue;
        };
        let pos = jar.iter().position(|c| c.name == set.name);
        if set.expires.is_some_and(|e| e <= now) {
            if let Some(i) = pos {
                jar.remove(i);
                changed = true;
            }
            continue;
        }
        let cookie = match pos {
            Some(i) => &mut jar[i],
            None => {
                jar.push(Cookie::new(&set.name, ""));
                changed = true;
                jar.last_mut().expect("just pushed")
            }
        };
        if cookie.value != set.value || cookie.expires != set.expires {
            changed = true;
        }
        cookie.value = set.value;
        cookie.expires = set.expires;
        if let Some(domain) = set.domain {
            cookie.domain = domain;
        }
        if let Some(path) = set.path {
            cookie.path = path;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_790_000_000;

    fn jar(pairs: &[(&str, &str)]) -> Vec<Cookie> {
        pairs.iter().map(|(n, v)| Cookie::new(n, v)).collect()
    }

    #[test]
    fn missing_or_null_domain_and_path_read_as_the_defaults() {
        let parsed: Vec<Cookie> = serde_json::from_str(
            r#"[{"name":"a","value":"1"},{"name":"b","value":"2","domain":null,"path":null,"expires":null}]"#,
        )
        .unwrap();
        assert_eq!(parsed, vec![Cookie::new("a", "1"), Cookie::new("b", "2")]);
    }

    #[test]
    fn rotation_updates_in_place_and_appends_new_names() {
        let mut j = jar(&[("A", "1"), (TOKEN, "old"), ("B", "2")]);
        let changed = merge_set_cookies(
            &mut j,
            &[
                "X-APPLE-WEBAUTH-TOKEN=new; Domain=.icloud.com; Path=/; Max-Age=2592000; Secure; HttpOnly",
                "C=3; Path=/",
            ],
            NOW,
        );
        assert!(changed);
        assert_eq!(header(&j, NOW), "A=1; X-APPLE-WEBAUTH-TOKEN=new; B=2; C=3");
        assert_eq!(token_expiry(&j), NOW + 2_592_000);
    }

    #[test]
    fn cookie_dates_parse_leniently() {
        // 2026-10-28T11:47:33Z
        let want = Some(1_793_188_053);
        assert_eq!(parse_cookie_date("Wed, 28-Oct-2026 11:47:33 GMT"), want);
        assert_eq!(parse_cookie_date("Wed, 28 Oct 2026 11:47:33 GMT"), want);
        assert_eq!(parse_cookie_date("Wednesday, 28-Oct-26 11:47:33 GMT"), want);
        assert_eq!(parse_cookie_date("Wed Oct 28 11:47:33 2026"), want);
        assert_eq!(parse_cookie_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(parse_cookie_date("Wed, 31-Dec-1969 23:59:59 GMT"), Some(0));
        assert_eq!(parse_cookie_date("Mon, 01-Jan-1900 00:00:00 GMT"), Some(0));
        assert_eq!(parse_cookie_date("Sat, 29 Feb 2020 12:00:00 GMT"), Some(1_582_977_600));
        assert_eq!(parse_cookie_date("not a date"), None);
        assert_eq!(parse_cookie_date("Wed, 28-Oct-2026 GMT"), None);
        let set = parse_set_cookie(
            "X-APPLE-WEBAUTH-TOKEN=v; Domain=.icloud.com; Path=/; Expires=Wed, 28-Oct-2026 11:47:33 GMT; Secure",
            NOW,
        )
        .unwrap();
        assert_eq!(set.expires, want);
    }

    #[test]
    fn expires_attribute_and_deletion() {
        let mut j = jar(&[("A", "1"), ("B", "2")]);
        assert!(merge_set_cookies(
            &mut j,
            &[
                "A=x; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
                "B=3; expires=Wed, 21 Oct 2037 07:28:00 GMT"
            ],
            NOW
        ));
        assert_eq!(j.len(), 1);
        assert_eq!(j[0].value, "3");
        assert_eq!(j[0].expires, Some(2_139_722_880));
    }

    #[test]
    fn unchanged_rotation_is_not_a_change() {
        let mut j = jar(&[("A", "1"), ("B", "2")]);
        assert!(!merge_set_cookies(&mut j, &["B=2; Path=/"], NOW));
        assert!(!merge_set_cookies::<&str>(&mut j, &[], NOW));
        assert!(!merge_set_cookies(&mut j, &["garbage", "", "=x"], NOW));
        assert!(!merge_set_cookies(&mut j, &["Gone=1; Max-Age=0"], NOW));
    }

    #[test]
    fn values_may_contain_equals_and_quotes() {
        let mut j = jar(&[("T", "\"v=1:a==\"")]);
        merge_set_cookies(&mut j, &["T=\"v=1:b==\"; Secure"], NOW);
        assert_eq!(header(&j, NOW), "T=\"v=1:b==\"");
    }

    #[test]
    fn expired_cookies_are_not_sent() {
        let mut j = jar(&[("A", "1"), ("B", "2")]);
        j[0].expires = Some(NOW - 1);
        assert_eq!(header(&j, NOW), "B=2");
    }

    #[test]
    fn find_my_cookie_and_removal() {
        let mut j = jar(&[("A", "1"), (FIND_MY, "f")]);
        assert!(find_my_cookie(&j, NOW));
        j[1].expires = Some(NOW);
        assert!(!find_my_cookie(&j, NOW));
        assert_eq!(user_dsid(&j), None);
        j.push(Cookie::new("X-APPLE-WEBAUTH-USER", "\"v=1:s=0:d=12345\""));
        assert_eq!(user_dsid(&j).as_deref(), Some("12345"));
    }

    #[test]
    fn icloud_domains() {
        assert!(is_icloud_domain(".icloud.com"));
        assert!(is_icloud_domain("setup.icloud.com"));
        assert!(is_icloud_domain(".icloud.com.cn"));
        assert!(is_icloud_domain("setup.icloud.com.cn"));
        assert!(!is_icloud_domain("icloud.com.evil"));
        assert!(!is_icloud_domain("icloud.com.cn.evil"));
        assert!(!is_icloud_domain("apple.com"));
        assert!(is_apple_domain("idmsa.apple.com"));
        assert!(is_apple_domain(".apple.com"));
        assert!(is_apple_domain("apple.com.cn"));
        assert!(is_apple_domain(".apple.com.cn"));
        assert!(!is_apple_domain("apple.com.cn.evil"));
        assert!(!is_apple_domain("notapple.com"));
        assert!(!is_apple_domain("apple.com.evil"));
    }

    #[test]
    fn only_device_trust_is_trust() {
        let c = |name: &str, value: &str, domain: &str, expires: Option<u64>| Cookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: "/".into(),
            expires,
        };
        let captured = vec![
            c(TOKEN, "session", ".icloud.com", Some(NOW + 1000)),
            c("X-APPLE-WEBAUTH-USER", "\"v=1:s=0:d=1\"", ".icloud.com", None),
            c(HSA_TRUST, "old", ".icloud.com", Some(NOW + 1000)),
            c("DESabc", "HSARMTKN", "idmsa.apple.com", Some(NOW + 86400)),
            c("DESdef", "gone", "idmsa.apple.com", Some(NOW - 1)),
            c("DESghi", "", "idmsa.apple.com", None),
            c("DESevil", "x", "apple.com.evil", None),
            c(HSA_TRUST, "elsewhere", "example.com", None),
            c("myacinfo", "apple-session", ".apple.com", None),
            c("aasp", "x", "idmsa.apple.com", None),
            c(HSA_TRUST, "new", ".icloud.com", Some(NOW + 2000)),
        ];
        let trust = trust_cookies(captured, NOW);
        assert_eq!(
            trust,
            vec![
                c(HSA_TRUST, "new", ".icloud.com", Some(NOW + 2000)),
                c("DESabc", "HSARMTKN", "idmsa.apple.com", Some(NOW + 86400)),
            ]
        );
        // Stored as the jar's cookies are, and read back the same.
        let text = serde_json::to_string(&trust).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Cookie>>(&text).unwrap(), trust);
    }

    #[test]
    fn non_ascii_dates_do_not_panic_and_domains_ignore_ascii_case() {
        assert!(parse_cookie_date("éé, 28-Oct-2026 11:47:33 GMT").is_some());
        assert!(parse_cookie_date("日本語 28-Oct-2026 11:47:33 GMT").is_some());
        assert!(is_icloud_domain(".ICLOUD.COM"));
        assert!(is_icloud_domain("P65-CALDAV.ICLOUD.COM"));
        assert!(is_apple_domain("IDMSA.APPLE.COM"));
        assert!(!is_apple_domain("notapple.com"));
    }
}
