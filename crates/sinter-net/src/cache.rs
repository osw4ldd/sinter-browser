//! In-memory HTTP cache (RFC 9111 subset) for GET responses.
//!
//! Stores 200 responses unless `no-store` or a `Vary` other than
//! `Accept-Encoding` forbids it. Freshness: `max-age`, else `Expires − Date`,
//! else 10% of `Date − Last-Modified` (capped at one day). Stale entries with
//! an `ETag` or `Last-Modified` are revalidated with a conditional request.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime};

const MAX_HEURISTIC: Duration = Duration::from_secs(24 * 3600);

#[derive(Debug, Clone)]
pub struct Entry {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    stored: Instant,
    fresh_for: Duration,
}

impl Entry {
    fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }

    pub fn etag(&self) -> Option<&str> {
        self.header("etag")
    }

    pub fn last_modified(&self) -> Option<&str> {
        self.header("last-modified")
    }
}

pub fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn directives(headers: &[(String, String)]) -> Vec<(String, Option<String>)> {
    headers
        .iter()
        .filter(|(k, _)| k == "cache-control")
        .flat_map(|(_, v)| v.split(','))
        .map(|d| match d.split_once('=') {
            Some((k, v)) => (
                k.trim().to_ascii_lowercase(),
                Some(v.trim().trim_matches('"').to_owned()),
            ),
            None => (d.trim().to_ascii_lowercase(), None),
        })
        .collect()
}

/// `None` = must not be stored; `Some(d)` = fresh for `d` (zero: revalidate first).
pub fn freshness(status: u16, headers: &[(String, String)]) -> Option<Duration> {
    if status != 200 {
        return None;
    }
    let cc = directives(headers);
    let has = |n: &str| cc.iter().any(|(k, _)| k == n);
    if has("no-store") {
        return None;
    }
    if let Some(vary) = header(headers, "vary")
        && vary
            .split(',')
            .any(|v| !v.trim().eq_ignore_ascii_case("accept-encoding"))
    {
        return None;
    }
    let validators =
        header(headers, "etag").is_some() || header(headers, "last-modified").is_some();
    if has("no-cache") {
        return validators.then_some(Duration::ZERO);
    }
    if let Some(secs) = cc
        .iter()
        .find(|(k, _)| k == "max-age")
        .and_then(|(_, v)| v.as_ref()?.parse::<u64>().ok())
    {
        return Some(Duration::from_secs(secs));
    }
    let date = header(headers, "date")
        .and_then(crate::httpdate::parse)
        .unwrap_or_else(SystemTime::now);
    if let Some(exp) = header(headers, "expires") {
        return Some(
            crate::httpdate::parse(exp)
                .and_then(|e| e.duration_since(date).ok())
                .unwrap_or(Duration::ZERO),
        );
    }
    if let Some(lm) = header(headers, "last-modified").and_then(crate::httpdate::parse)
        && let Ok(age) = date.duration_since(lm)
    {
        return Some((age / 10).min(MAX_HEURISTIC));
    }
    validators.then_some(Duration::ZERO)
}

#[derive(Debug)]
pub enum Lookup {
    Fresh(Entry),
    /// Stale but revalidatable: send these validators.
    Stale {
        etag: Option<String>,
        last_modified: Option<String>,
    },
    Miss,
}

#[derive(Debug)]
pub struct HttpCache {
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
    bytes: usize,
    capacity: usize,
}

impl Default for HttpCache {
    fn default() -> Self {
        Self::new(64 * 1024 * 1024)
    }
}

impl HttpCache {
    pub fn new(capacity: usize) -> Self {
        HttpCache {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            capacity,
        }
    }

    pub fn lookup(&self, key: &str, now: Instant) -> Lookup {
        match self.entries.get(key) {
            Some(e) if now.duration_since(e.stored) < e.fresh_for => Lookup::Fresh(e.clone()),
            Some(e) if e.etag().is_some() || e.last_modified().is_some() => Lookup::Stale {
                etag: e.etag().map(str::to_owned),
                last_modified: e.last_modified().map(str::to_owned),
            },
            _ => Lookup::Miss,
        }
    }

    pub fn store(
        &mut self,
        key: &str,
        status: u16,
        headers: &[(String, String)],
        body: &[u8],
        now: Instant,
    ) {
        let Some(fresh_for) = freshness(status, headers) else {
            self.remove(key);
            return;
        };
        if body.len() > self.capacity / 8 {
            return;
        }
        self.remove(key);
        self.bytes += body.len();
        self.order.push_back(key.to_owned());
        self.entries.insert(
            key.to_owned(),
            Entry {
                status,
                headers: headers.to_vec(),
                body: body.to_vec(),
                stored: now,
                fresh_for,
            },
        );
        while self.bytes > self.capacity
            && let Some(old) = self.order.pop_front()
        {
            if let Some(e) = self.entries.remove(&old) {
                self.bytes -= e.body.len();
            }
        }
    }

    /// Handles `304 Not Modified`: refreshes the entry's freshness from the new
    /// headers and returns it.
    pub fn revalidated(
        &mut self,
        key: &str,
        headers: &[(String, String)],
        now: Instant,
    ) -> Option<Entry> {
        let e = self.entries.get_mut(key)?;
        for (k, v) in headers {
            if matches!(
                k.as_str(),
                "cache-control" | "expires" | "date" | "etag" | "last-modified"
            ) {
                e.headers.retain(|(hk, _)| hk != k);
                e.headers.push((k.clone(), v.clone()));
            }
        }
        e.fresh_for = freshness(e.status, &e.headers).unwrap_or(Duration::ZERO);
        e.stored = now;
        Some(e.clone())
    }

    fn remove(&mut self, key: &str) {
        if let Some(e) = self.entries.remove(key) {
            self.bytes -= e.body.len();
            self.order.retain(|k| k != key);
        }
    }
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
    fn freshness_rules() {
        assert_eq!(
            freshness(200, &h(&[("cache-control", "public, max-age=60")])),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            freshness(200, &h(&[("cache-control", "no-store, max-age=60")])),
            None
        );
        assert_eq!(freshness(404, &h(&[("cache-control", "max-age=60")])), None);
        assert_eq!(freshness(200, &h(&[("vary", "Cookie")])), None);
        assert_eq!(
            freshness(200, &h(&[("cache-control", "no-cache"), ("etag", "\"x\"")])),
            Some(Duration::ZERO)
        );
        assert_eq!(
            freshness(
                200,
                &h(&[
                    ("date", "Sun, 06 Nov 1994 08:49:37 GMT"),
                    ("expires", "Sun, 06 Nov 1994 08:50:37 GMT")
                ])
            ),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            freshness(200, &h(&[])),
            None,
            "no freshness info and no validators"
        );
    }

    #[test]
    fn fresh_stale_and_revalidate() {
        let mut c = HttpCache::default();
        let t0 = Instant::now();
        c.store(
            "k",
            200,
            &h(&[("cache-control", "max-age=10"), ("etag", "\"v1\"")]),
            b"body",
            t0,
        );
        assert!(
            matches!(c.lookup("k", t0 + Duration::from_secs(5)), Lookup::Fresh(e) if e.body == b"body")
        );
        let later = t0 + Duration::from_secs(11);
        assert!(
            matches!(c.lookup("k", later), Lookup::Stale { etag: Some(ref e), .. } if e == "\"v1\"")
        );
        let e = c
            .revalidated("k", &h(&[("cache-control", "max-age=100")]), later)
            .unwrap();
        assert_eq!(e.body, b"body");
        assert!(matches!(
            c.lookup("k", later + Duration::from_secs(50)),
            Lookup::Fresh(_)
        ));
    }

    #[test]
    fn evicts_oldest_over_capacity() {
        let mut c = HttpCache::new(80);
        let t = Instant::now();
        let hdr = h(&[("cache-control", "max-age=60")]);
        c.store("a", 200, &hdr, &[0; 10], t);
        c.store("b", 200, &hdr, &[0; 10], t);
        for i in 0..8 {
            c.store(&format!("x{i}"), 200, &hdr, &[0; 10], t);
        }
        assert!(matches!(c.lookup("a", t), Lookup::Miss));
        assert!(matches!(c.lookup("x7", t), Lookup::Fresh(_)));
    }
}
