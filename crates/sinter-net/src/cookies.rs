//! Cookie jar (RFC 6265 storage and retrieval model). Persistent cookies can
//! be saved and restored as text ([`CookieJar::export`], [`CookieJar::import`]);
//! session cookies (no expiry) live only in memory.
//!
//! Limits: no public-suffix list yet — a `Domain` attribute without a dot
//! (`com`) is rejected, but registrable-domain checks like `co.uk` are not;
//! `SameSite` is parsed but not enforced (every request is top-level for now).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    /// Set without a `Domain` attribute: matches only the exact host.
    pub host_only: bool,
    pub path: String,
    pub expires: Option<SystemTime>,
    pub secure: bool,
    pub http_only: bool,
}

const MAX_COOKIES: usize = 3000;
/// Longest lifetime a cookie may ask for (RFC 6265bis §5.5: 400 days).
const MAX_LIFETIME: Duration = Duration::from_secs(400 * 24 * 60 * 60);
/// First line of the saved format.
const EXPORT_HEADER: &str = "# Sinter cookies v1";

#[derive(Debug, Default)]
pub struct CookieJar {
    cookies: Vec<Cookie>,
    /// Persistent cookies changed since the last [`CookieJar::export`].
    changed: bool,
}

fn domain_match(host: &str, domain: &str) -> bool {
    host == domain || (host.ends_with(domain) && host[..host.len() - domain.len()].ends_with('.'))
}

fn path_match(request: &str, cookie: &str) -> bool {
    request == cookie
        || (request.starts_with(cookie)
            && (cookie.ends_with('/') || request[cookie.len()..].starts_with('/')))
}

fn default_path(url: &Url) -> String {
    let p = url.path();
    match p.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(i) => p[..i].to_owned(),
    }
}

impl CookieJar {
    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    /// Processes one `Set-Cookie` header received for `url`.
    pub fn store(&mut self, url: &Url, header: &str, now: SystemTime) {
        let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
            return;
        };
        let mut parts = header.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else {
            return;
        };
        let (name, value) = (name.trim(), value.trim().trim_matches('"'));
        if name.is_empty() {
            return;
        }
        let mut cookie = Cookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: host.clone(),
            host_only: true,
            path: default_path(url),
            expires: None,
            secure: false,
            http_only: false,
        };
        let mut max_age = None;
        for attr in parts {
            let (k, v) = attr
                .split_once('=')
                .map_or((attr.trim(), ""), |(k, v)| (k.trim(), v.trim()));
            match k.to_ascii_lowercase().as_str() {
                "domain" if !v.is_empty() => {
                    let d = v.trim_start_matches('.').to_ascii_lowercase();
                    if !d.contains('.')
                        || !domain_match(&host, &d)
                        || host.parse::<std::net::IpAddr>().is_ok()
                    {
                        return; // foreign domain or bare TLD: reject the cookie
                    }
                    cookie.domain = d;
                    cookie.host_only = false;
                }
                "path" if v.starts_with('/') => cookie.path = v.to_owned(),
                "max-age" => max_age = v.parse::<i64>().ok(),
                "expires" if max_age.is_none() => cookie.expires = crate::httpdate::parse(v),
                "secure" => cookie.secure = true,
                "httponly" => cookie.http_only = true,
                _ => {}
            }
        }
        if let Some(secs) = max_age {
            cookie.expires = Some(if secs <= 0 {
                UNIX_EPOCH
            } else {
                now + Duration::from_secs(secs.unsigned_abs()).min(MAX_LIFETIME)
            });
        }
        let limit = now + MAX_LIFETIME;
        cookie.expires = cookie.expires.map(|e| e.min(limit));
        if cookie.secure && url.scheme() != "https" {
            return;
        }
        let before = self.cookies.len();
        self.cookies.retain(|c| {
            !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        });
        // Any replacement or deletion may touch a saved cookie.
        self.changed |= self.cookies.len() != before || cookie.expires.is_some();
        if cookie.expires.is_some_and(|e| e <= now) {
            return; // deletion
        }
        if self.cookies.len() >= MAX_COOKIES {
            self.cookies.remove(0);
        }
        self.cookies.push(cookie);
    }

    /// Persistent cookies as text, or `None` when nothing changed since the
    /// last export. One cookie per line, tab-separated:
    /// `domain host_only path secure http_only expires(unix s) name value`.
    pub fn export(&mut self, now: SystemTime) -> Option<String> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let mut out = String::from(EXPORT_HEADER);
        out.push('\n');
        for c in &self.cookies {
            let Some(exp) = c.expires.filter(|e| *e > now) else {
                continue;
            };
            let fields = [&c.domain, &c.path, &c.name, &c.value];
            if fields.iter().any(|f| f.contains(['\t', '\n', '\r'])) {
                continue;
            }
            let secs = exp.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{secs}\t{}\t{}\n",
                c.domain,
                u8::from(c.host_only),
                c.path,
                u8::from(c.secure),
                u8::from(c.http_only),
                c.name,
                c.value
            ));
        }
        Some(out)
    }

    /// Restores cookies saved by [`CookieJar::export`]. Expired and malformed
    /// lines are skipped; cookies already in the jar win over saved ones.
    pub fn import(&mut self, text: &str, now: SystemTime) {
        let mut lines = text.lines();
        if lines.next() != Some(EXPORT_HEADER) {
            return;
        }
        for line in lines {
            let f: Vec<&str> = line.split('\t').collect();
            let [
                domain,
                host_only,
                path,
                secure,
                http_only,
                expires,
                name,
                value,
            ] = f[..]
            else {
                continue;
            };
            let Ok(secs) = expires.parse::<u64>() else {
                continue;
            };
            let Some(exp) = UNIX_EPOCH.checked_add(Duration::from_secs(secs)) else {
                continue;
            };
            if exp <= now
                || name.is_empty()
                || domain.is_empty()
                || !path.starts_with('/')
                || self.cookies.len() >= MAX_COOKIES
                || self
                    .cookies
                    .iter()
                    .any(|c| c.name == name && c.domain == domain && c.path == path)
            {
                continue;
            }
            self.cookies.push(Cookie {
                name: name.to_owned(),
                value: value.to_owned(),
                domain: domain.to_ascii_lowercase(),
                host_only: host_only == "1",
                path: path.to_owned(),
                expires: Some(exp.min(now + MAX_LIFETIME)),
                secure: secure == "1",
                http_only: http_only == "1",
            });
        }
    }

    /// The `Cookie` header value for a request to `url`, if any cookie applies.
    pub fn header_for(&mut self, url: &Url, now: SystemTime) -> Option<String> {
        self.cookies.retain(|c| c.expires.is_none_or(|e| e > now));
        let host = url.host_str()?.to_ascii_lowercase();
        let secure = url.scheme() == "https";
        let mut matching: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| {
                if c.host_only {
                    c.domain == host
                } else {
                    domain_match(&host, &c.domain)
                }
            })
            .filter(|c| path_match(url.path(), &c.path))
            .filter(|c| secure || !c.secure)
            .collect();
        if matching.is_empty() {
            return None;
        }
        // Longer paths first (RFC 6265 §5.4); stable sort keeps creation order.
        matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        Some(
            matching
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn host_only_and_domain_cookies() {
        let now = SystemTime::now();
        let mut jar = CookieJar::default();
        jar.store(&url("https://www.example.com/a/b"), "sid=1", now);
        jar.store(
            &url("https://www.example.com/"),
            "lang=tr; Domain=.example.com; Path=/",
            now,
        );
        assert_eq!(
            jar.header_for(&url("https://www.example.com/a/c"), now)
                .as_deref(),
            Some("sid=1; lang=tr")
        );
        assert_eq!(
            jar.header_for(&url("https://example.com/"), now).as_deref(),
            Some("lang=tr")
        );
        assert_eq!(
            jar.header_for(&url("https://www.example.com/x"), now)
                .as_deref(),
            Some("lang=tr"),
            "path /a only"
        );
        assert_eq!(jar.header_for(&url("https://notexample.com/"), now), None);
    }

    #[test]
    fn rejects_foreign_and_tld_domains() {
        let now = SystemTime::now();
        let mut jar = CookieJar::default();
        jar.store(&url("https://example.com/"), "a=1; Domain=evil.com", now);
        jar.store(&url("https://example.com/"), "b=1; Domain=com", now);
        assert!(jar.is_empty());
    }

    #[test]
    fn export_and_import_round_trip() {
        let now = SystemTime::now();
        let mut jar = CookieJar::default();
        let u = url("https://www.example.com/");
        jar.store(&u, "sid=abc; Max-Age=3600; Secure; HttpOnly", now);
        jar.store(&u, "pref=dark; Domain=example.com; Path=/; Max-Age=60", now);
        jar.store(&u, "session=only", now);
        jar.store(&u, "huge=1; Max-Age=9223372036854775807", now);
        let text = jar.export(now).expect("changed");
        assert_eq!(jar.export(now), None, "nothing new");
        assert!(!text.contains("session=only") && !text.contains("\tsession\t"));

        let mut restored = CookieJar::default();
        restored.import(&text, now);
        restored.import("garbage\nx\ty", now);
        assert_eq!(restored.len(), 3);
        assert_eq!(
            restored.header_for(&u, now).as_deref(),
            Some("sid=abc; pref=dark; huge=1")
        );
        let c = restored.cookies.iter().find(|c| c.name == "sid").unwrap();
        assert!(c.secure && c.http_only && c.host_only);
        let huge = restored.cookies.iter().find(|c| c.name == "huge").unwrap();
        assert!(huge.expires.unwrap() <= now + MAX_LIFETIME);
        assert_eq!(
            restored
                .header_for(&u, now + Duration::from_secs(61))
                .as_deref(),
            Some("sid=abc; huge=1")
        );
    }

    #[test]
    fn expiry_and_deletion() {
        let now = SystemTime::now();
        let mut jar = CookieJar::default();
        let u = url("https://example.com/");
        jar.store(&u, "a=1; Max-Age=60", now);
        jar.store(&u, "b=2; Expires=Wed, 21 Oct 2015 07:28:00 GMT", now);
        assert_eq!(jar.header_for(&u, now).as_deref(), Some("a=1"));
        assert_eq!(jar.header_for(&u, now + Duration::from_secs(61)), None);
        jar.store(&u, "a=1; Max-Age=60", now);
        jar.store(&u, "a=gone; Max-Age=0", now);
        assert_eq!(jar.header_for(&u, now), None);
    }
}
