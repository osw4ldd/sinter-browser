//! Cross-Origin Resource Sharing (Fetch standard §3.2–3.3, §4.8–4.9): which
//! script requests need a preflight, the CORS check on responses, the
//! preflight cache and the headers a cross-origin response exposes.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Default and largest preflight cache lifetimes (Chromium caps at two hours).
const DEFAULT_MAX_AGE: Duration = Duration::from_secs(5);
const MAX_MAX_AGE: Duration = Duration::from_secs(7200);
/// Preflight cache entries kept before old ones are dropped.
const CACHE_LIMIT: usize = 512;

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
}

/// Comma-separated header list values, trimmed (empty items dropped).
fn list(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `GET`, `HEAD` and `POST` never need a preflight.
pub fn simple_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "POST")
}

/// Bytes that make a safelisted request header unsafe.
fn unsafe_byte(b: u8) -> bool {
    (b < 0x20 && b != b'\t')
        || b == 0x7f
        || matches!(
            b,
            b'"' | b'('
                | b')'
                | b':'
                | b'<'
                | b'>'
                | b'?'
                | b'@'
                | b'['
                | b'\\'
                | b']'
                | b'{'
                | b'}'
        )
}

/// A CORS-safelisted request header (sent cross-origin without a preflight).
pub fn safelisted_request_header(name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    match name.to_ascii_lowercase().as_str() {
        "accept" => !value.bytes().any(unsafe_byte),
        "accept-language" | "content-language" => value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" *,-.;=".contains(&b)),
        "content-type" => {
            if value.bytes().any(unsafe_byte) {
                return false;
            }
            let essence = value.split(';').next().unwrap_or("").trim();
            matches!(
                essence.to_ascii_lowercase().as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            )
        }
        _ => false,
    }
}

/// Sorted, lower-case names of the headers that need a preflight.
pub fn unsafe_header_names(headers: &[(String, String)]) -> Vec<String> {
    let mut names: Vec<String> = headers
        .iter()
        .filter(|(k, v)| !safelisted_request_header(k, v))
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The CORS check: may `origin` read this response?
pub fn check(headers: &[(String, String)], origin: &str, credentials: bool) -> Result<(), String> {
    let Some(allow) = header(headers, "access-control-allow-origin") else {
        return Err(format!(
            "CORS: no 'Access-Control-Allow-Origin' header (request from {origin})"
        ));
    };
    if allow == "*" && !credentials {
        return Ok(());
    }
    if allow != origin {
        return Err(if allow == "*" {
            "CORS: 'Access-Control-Allow-Origin: *' is not allowed with credentials".to_owned()
        } else {
            format!("CORS: 'Access-Control-Allow-Origin' is '{allow}', not '{origin}'")
        });
    }
    if credentials && header(headers, "access-control-allow-credentials") != Some("true") {
        return Err("CORS: credentials need 'Access-Control-Allow-Credentials: true'".to_owned());
    }
    Ok(())
}

/// What a successful preflight allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// Upper-case methods, or `*`.
    methods: Vec<String>,
    /// Lower-case header names, or `*`.
    headers: Vec<String>,
    max_age: Duration,
}

impl Grant {
    /// Reads `Access-Control-Allow-Methods`/`-Headers`/`Max-Age` of a preflight response.
    pub fn from_response(headers: &[(String, String)]) -> Grant {
        let max_age = header(headers, "access-control-max-age")
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(DEFAULT_MAX_AGE, |s| Duration::from_secs(s).min(MAX_MAX_AGE));
        Grant {
            // Methods compare case-sensitively; only the standard ones are normalized.
            methods: list(header(headers, "access-control-allow-methods"))
                .into_iter()
                .map(|m| {
                    let up = m.to_ascii_uppercase();
                    if matches!(
                        up.as_str(),
                        "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT"
                    ) {
                        up
                    } else {
                        m
                    }
                })
                .collect(),
            headers: list(header(headers, "access-control-allow-headers"))
                .into_iter()
                .map(|h| h.to_ascii_lowercase())
                .collect(),
            max_age,
        }
    }

    /// Whether `method` with the `unsafe_headers` may be sent.
    pub fn allows(
        &self,
        method: &str,
        unsafe_headers: &[String],
        credentials: bool,
    ) -> Result<(), String> {
        let star = |v: &[String]| !credentials && v.iter().any(|x| x == "*");
        if !simple_method(method)
            && !star(&self.methods)
            && !self.methods.iter().any(|m| m == method)
        {
            return Err(format!(
                "CORS: method {method} is not in 'Access-Control-Allow-Methods'"
            ));
        }
        for h in unsafe_headers {
            // `Authorization` is never covered by the wildcard.
            let by_star = star(&self.headers) && h != "authorization";
            if !by_star && !self.headers.iter().any(|x| x == h) {
                return Err(format!(
                    "CORS: header '{h}' is not in 'Access-Control-Allow-Headers'"
                ));
            }
        }
        Ok(())
    }
}

/// Successful preflights by `(origin, URL, credentials)`, until their max-age.
#[derive(Debug, Default)]
pub struct PreflightCache {
    entries: HashMap<(String, String, bool), (Grant, Instant)>,
}

impl PreflightCache {
    /// Whether a cached preflight already allows this request.
    pub fn allows(
        &self,
        key: &(String, String, bool),
        method: &str,
        unsafe_headers: &[String],
        now: Instant,
    ) -> bool {
        self.entries.get(key).is_some_and(|(g, until)| {
            now < *until && g.allows(method, unsafe_headers, key.2).is_ok()
        })
    }

    pub fn insert(&mut self, key: (String, String, bool), grant: Grant, now: Instant) {
        if grant.max_age.is_zero() {
            return;
        }
        if self.entries.len() >= CACHE_LIMIT {
            self.entries.retain(|_, (_, until)| *until > now);
            if self.entries.len() >= CACHE_LIMIT {
                self.entries.clear();
            }
        }
        let until = now + grant.max_age;
        self.entries.insert(key, (grant, until));
    }
}

/// Response headers always readable cross-origin.
const SAFELISTED_RESPONSE: &[&str] = &[
    "cache-control",
    "content-language",
    "content-length",
    "content-type",
    "expires",
    "last-modified",
    "pragma",
];

/// The headers of a CORS response that scripts may read.
pub fn exposed_headers(headers: &[(String, String)], credentials: bool) -> Vec<(String, String)> {
    let expose: Vec<String> = list(header(headers, "access-control-expose-headers"))
        .into_iter()
        .map(|h| h.to_ascii_lowercase())
        .collect();
    let all = !credentials && expose.iter().any(|h| h == "*");
    headers
        .iter()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            k != "set-cookie"
                && k != "set-cookie2"
                && (all || SAFELISTED_RESPONSE.contains(&k.as_str()) || expose.contains(&k))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn safelisted_headers_and_preflight_triggers() {
        assert!(safelisted_request_header(
            "Content-Type",
            "text/plain;charset=UTF-8"
        ));
        assert!(!safelisted_request_header(
            "content-type",
            "application/json"
        ));
        assert!(safelisted_request_header(
            "accept-language",
            "en-US,en;q=0.9"
        ));
        assert!(!safelisted_request_header("accept", "a\"b"));
        assert!(!safelisted_request_header("x-token", "1"));
        assert_eq!(
            unsafe_header_names(&h(&[
                ("X-B", "1"),
                ("accept", "*/*"),
                ("content-type", "application/json"),
                ("x-b", "2"),
            ])),
            vec!["content-type", "x-b"]
        );
        assert!(simple_method("POST") && !simple_method("PUT"));
    }

    #[test]
    fn cors_check() {
        let o = "https://a.test";
        assert!(check(&h(&[]), o, false).is_err());
        assert!(check(&h(&[("access-control-allow-origin", "*")]), o, false).is_ok());
        assert!(check(&h(&[("access-control-allow-origin", "*")]), o, true).is_err());
        assert!(
            check(
                &h(&[("access-control-allow-origin", "https://b.test")]),
                o,
                false
            )
            .is_err()
        );
        assert!(
            check(
                &h(&[("Access-Control-Allow-Origin", "https://a.test")]),
                o,
                false
            )
            .is_ok()
        );
        assert!(
            check(
                &h(&[("access-control-allow-origin", "https://a.test")]),
                o,
                true
            )
            .is_err()
        );
        assert!(
            check(
                &h(&[
                    ("access-control-allow-origin", "https://a.test"),
                    ("access-control-allow-credentials", "true"),
                ]),
                o,
                true
            )
            .is_ok()
        );
        // Opaque origins are serialized as "null" and can be allowed explicitly.
        assert!(
            check(
                &h(&[("access-control-allow-origin", "null")]),
                "null",
                false
            )
            .is_ok()
        );
    }

    #[test]
    fn preflight_grants_and_cache() {
        let g = Grant::from_response(&h(&[
            ("access-control-allow-methods", "put, PATCH"),
            ("access-control-allow-headers", "X-Token, Content-Type"),
            ("access-control-max-age", "60"),
        ]));
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(g.allows("PUT", &names(&["x-token"]), false).is_ok());
        assert!(g.allows("PATCH", &names(&["content-type"]), true).is_ok());
        assert!(g.allows("DELETE", &[], false).is_err());
        assert!(g.allows("GET", &names(&["x-other"]), false).is_err());
        let star = Grant::from_response(&h(&[
            ("access-control-allow-methods", "*"),
            ("access-control-allow-headers", "*"),
        ]));
        assert!(star.allows("DELETE", &names(&["x-any"]), false).is_ok());
        assert!(star.allows("DELETE", &[], true).is_err());
        assert!(
            star.allows("GET", &names(&["authorization"]), false)
                .is_err()
        );

        let mut cache = PreflightCache::default();
        let now = Instant::now();
        let key = (
            "https://a.test".to_owned(),
            "https://b.test/x".to_owned(),
            false,
        );
        assert!(!cache.allows(&key, "PUT", &[], now));
        cache.insert(key.clone(), g, now);
        assert!(cache.allows(&key, "PUT", &names(&["x-token"]), now));
        assert!(!cache.allows(&key, "DELETE", &[], now));
        assert!(!cache.allows(&key, "PUT", &[], now + Duration::from_secs(61)));
    }

    #[test]
    fn exposed_response_headers() {
        let resp = h(&[
            ("content-type", "text/plain"),
            ("x-secret", "1"),
            ("x-public", "2"),
            ("set-cookie", "a=b"),
            ("access-control-expose-headers", "X-Public"),
        ]);
        let names = |v: Vec<(String, String)>| v.into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        assert_eq!(
            names(exposed_headers(&resp, false)),
            vec!["content-type", "x-public"]
        );
        let mut star = resp.clone();
        star[4].1 = "*".into();
        assert_eq!(
            names(exposed_headers(&star, false)),
            vec![
                "content-type",
                "x-secret",
                "x-public",
                "access-control-expose-headers"
            ]
        );
        assert_eq!(names(exposed_headers(&star, true)), vec!["content-type"]);
    }
}
