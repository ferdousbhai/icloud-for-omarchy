//! `POST setup.icloud.com/setup/ws/1/validate`, made exactly as icloud-md's
//! `checkAuthentication` (`cloudkit/setupClient.js`) makes it. (Find My
//! signs in through the sign-in window; see `cli/src/signin_bin.rs`.)

use std::collections::BTreeMap;
use std::io::Read;
use std::time::Duration;

use serde_json::Value;

use crate::files::{CLIENT_BUILD_NUMBER, CLIENT_ID, CLIENT_MASTERING_NUMBER};

/// Apple's setup host, where `/setup/ws/1/validate` lives.
const SETUP_URL: &str = "https://setup.icloud.com";
/// China mainland Apple setup host (`icloud.com.cn`).
pub const SETUP_URL_CN: &str = "https://setup.icloud.com.cn";

fn is_test_secret_file_mode() -> bool {
    std::env::var_os("ICLOUD_SESSION_TEST_SECRET_FILE")
        .filter(|v| !v.is_empty())
        .is_some()
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

fn url_allowed(url: &url::Url, allow_http_loopback: bool) -> bool {
    let scheme = url.scheme();
    scheme.eq_ignore_ascii_case("https")
        || (allow_http_loopback
            && scheme.eq_ignore_ascii_case("http")
            && url
                .host_str()
                .is_some_and(|h| is_loopback_host(&h.to_ascii_lowercase())))
}

pub fn setup_url() -> String {
    // Only allow a custom setup URL when isolated from the real Secret Service
    // keyring (`ICLOUD_SESSION_TEST_SECRET_FILE` set by the daemon test suite).
    if is_test_secret_file_mode()
        && let Some(url) = std::env::var("ICLOUD_SESSION_SETUP_URL").ok().filter(|v| !v.is_empty())
    {
        return url;
    }
    if crate::signin::use_cn_region() {
        return SETUP_URL_CN.to_string();
    }
    SETUP_URL.to_string()
}

#[derive(Debug)]
pub struct Validated {
    pub dsid: String,
    pub apple_id: String,
    /// `dsInfo.fullName`, else `firstName lastName`; empty when neither.
    pub full_name: String,
    pub webservices: BTreeMap<String, String>,
    pub set_cookies: Vec<String>,
}

#[derive(Debug)]
pub enum ValidateError {
    /// 421/401, or a 200 that still wants a 2FA challenge, with why (no secrets).
    SignedOut(String),
    /// The name did not resolve or nothing answered the connect: no network.
    Offline(String),
    /// Anything else: a slow answer, another status, an unexpected body.
    Failed(String),
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        // Well inside a D-Bus caller's own timeout (QtDBus waits 25 s), so a
        // `Session()` while Apple is unreachable still answers in time.
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(concat!("icloud-sessiond/", env!("CARGO_PKG_VERSION")))
        .tls_config(icloud_session::tls())
        // Never follow redirects from /validate with session cookies attached.
        .max_redirects(0)
        // An error status is answered below, and no proxy is taken from the environment.
        .http_status_as_error(false)
        .proxy(None)
        .build()
        .into()
}

/// A `/validate` body that still wants a 2FA challenge, at the top or in
/// its `dsInfo`: such a sign-in also answers 200, and is not signed in.
pub fn hsa_challenge_pending(body: &Value) -> bool {
    let challenge = |v: &Value| v.get("hsaChallengeRequired") == Some(&Value::Bool(true));
    challenge(body) || challenge(&body["dsInfo"])
}

/// `/validate` with `cookie`: the client params (and `dsid`) go in the query.
pub fn validate(
    agent: &ureq::Agent,
    setup_url: &str,
    cookie: &str,
    params: &BTreeMap<String, String>,
    dsid: Option<&str>,
) -> Result<Validated, ValidateError> {
    let allow_http_loopback = is_test_secret_file_mode();
    let failed = |m: String| ValidateError::Failed(m);
    let mut url = url::Url::parse(&format!("{setup_url}/setup/ws/1/validate"))
        .map_err(|e| failed(format!("bad setup URL: {e}")))?;
    if !url_allowed(&url, allow_http_loopback) {
        return Err(failed("refusing non-HTTPS setup URL".into()));
    }
    {
        let param = |k: &str| params.get(k).map(String::as_str).unwrap_or_default();
        let mut query = url.query_pairs_mut();
        query
            .append_pair(CLIENT_BUILD_NUMBER, param(CLIENT_BUILD_NUMBER))
            .append_pair(CLIENT_MASTERING_NUMBER, param(CLIENT_MASTERING_NUMBER))
            .append_pair(CLIENT_ID, param(CLIENT_ID))
            .append_pair("requestId", &uuid::Uuid::new_v4().to_string());
        if let Some(dsid) = dsid.filter(|d| !d.is_empty()) {
            query.append_pair("dsid", dsid);
        }
    }
    let is_cn = url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("icloud.com.cn") || h.to_ascii_lowercase().ends_with(".icloud.com.cn"));
    let (origin, referer) = if is_cn {
        ("https://www.icloud.com.cn", "https://www.icloud.com.cn/")
    } else {
        ("https://www.icloud.com", "https://www.icloud.com/")
    };
    let result = agent
        .post(url.as_str())
        .header("Cookie", cookie)
        .header("Origin", origin)
        .header("Referer", referer)
        .header("Accept", "application/json")
        .send_empty();
    let response = match result {
        Ok(response) if matches!(response.status().as_u16(), 401 | 421) => {
            return Err(ValidateError::SignedOut(format!("HTTP {}", response.status().as_u16())));
        }
        Ok(response) if !(200..300).contains(&response.status().as_u16()) => {
            return Err(failed(format!(
                "/validate answered HTTP {}",
                response.status().as_u16()
            )));
        }
        Ok(response) => response,
        // The name did not resolve or nothing answered the connect: no
        // network, rather than a slow or broken Apple.
        Err(e) if icloud_session::is_offline(&e) => {
            return Err(ValidateError::Offline(format!(
                "Apple unreachable, offline? /validate: {e}"
            )));
        }
        Err(e) => return Err(failed(format!("/validate: {e}"))),
    };
    let set_cookies: Vec<String> = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(str::to_string)
        .collect();
    let mut body = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(8 << 20)
        .read_to_end(&mut body)
        .map_err(|e| failed(format!("reading /validate: {e}")))?;
    let body: Value = serde_json::from_slice(&body).map_err(|e| failed(format!("bad /validate JSON: {e}")))?;
    let Some(ds_info) = body.get("dsInfo").filter(|v| v.is_object()) else {
        return Err(failed("unexpected /validate response (missing dsInfo)".into()));
    };
    if hsa_challenge_pending(&body) {
        return Err(ValidateError::SignedOut("HTTP 200 (hsaChallengeRequired)".into()));
    }
    let text = |k: &str| ds_info.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let (Some(dsid), Some(apple_id)) = (text("dsid"), text("appleId")) else {
        return Err(failed("/validate response lacks dsid or appleId".into()));
    };
    let full_name = text("fullName").map(str::to_string).unwrap_or_else(|| {
        [text("firstName"), text("lastName")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    });
    let webservices = body
        .get("webservices")
        .and_then(Value::as_object)
        .map(|services| {
            services
                .iter()
                .filter_map(|(key, service)| {
                    let raw = service.get("url")?.as_str()?;
                    let parsed = url::Url::parse(raw).ok()?;
                    url_allowed(&parsed, allow_http_loopback).then(|| (key.clone(), raw.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Validated {
        dsid: dsid.to_string(),
        apple_id: apple_id.to_string(),
        full_name,
        webservices,
        set_cookies,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_allowed_requires_https_outside_loopback_fixtures() {
        let parse = |s: &str| url::Url::parse(s).unwrap();
        assert!(url_allowed(&parse("https://setup.icloud.com/x"), false));
        assert!(!url_allowed(&parse("http://setup.icloud.com/x"), false));
        assert!(!url_allowed(&parse("http://127.0.0.1:8765/x"), false));
        assert!(url_allowed(&parse("http://127.0.0.1:8765/x"), true));
        assert!(url_allowed(&parse("http://localhost:8765/x"), true));
        assert!(!url_allowed(&parse("http://setup.icloud.com/x"), true));
    }

    #[test]
    fn validate_refuses_non_https_without_connecting() {
        let agent = agent();
        let err = validate(&agent, "http://setup.icloud.com", "a=1", &BTreeMap::new(), None).unwrap_err();
        assert!(
            matches!(err, ValidateError::Failed(ref m) if m.contains("non-HTTPS")),
            "{err:?}"
        );
    }
}
