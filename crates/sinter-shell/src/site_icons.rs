//! Site logos for the start page's favorites.
//!
//! The default favorites ship with their logos. Any other favorite gets its
//! icon from the site itself, only while the user is visiting it, and keeps it
//! in a folder next to the settings file: opening the start page never
//! contacts a site.

use std::path::{Path, PathBuf};

use sinter_dom::Document;
use sinter_net::Url;

use crate::settings::Favorite;

/// Largest icon file kept on disk and embedded in the start page.
const MAX_ICON_BYTES: usize = 256 * 1024;

/// Logos of the default favorites, by host.
const BUNDLED: [(&str, &[u8]); 3] = [
    (
        "en.wikipedia.org",
        include_bytes!("../pages/icons/wikipedia.ico"),
    ),
    (
        "www.rust-lang.org",
        include_bytes!("../pages/icons/rust.svg"),
    ),
    (
        "crypto.cloudflare.com",
        include_bytes!("../pages/icons/cloudflare.png"),
    ),
];

fn host(url: &str) -> Option<String> {
    Url::parse(url).ok()?.host_str().map(str::to_owned)
}

fn bundled(host: &str) -> Option<&'static [u8]> {
    BUNDLED.iter().find(|b| b.0 == host).map(|b| b.1)
}

/// File name for a host's icon; only characters that are safe in a path.
fn file_name(host: &str) -> String {
    let safe: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("site-{safe}.icon")
}

/// `data:` URL of the logo for a favorite, if one is bundled or saved in `dir`.
pub fn data_url(url: &str, dir: Option<&Path>) -> Option<String> {
    let host = host(url)?;
    if let Some(bytes) = bundled(&host) {
        return Some(encode(bytes));
    }
    let bytes = std::fs::read(dir?.join(file_name(&host))).ok()?;
    (bytes.len() <= MAX_ICON_BYTES).then(|| encode(&bytes))
}

/// Where to save the icon of the page at `url`: `Some` when its site is a
/// favorite that has no logo yet.
pub fn missing(url: &str, favorites: &[Favorite], dir: &Path) -> Option<PathBuf> {
    let page = host(url)?;
    if bundled(&page).is_some()
        || !favorites
            .iter()
            .any(|f| host(&f.url).as_ref() == Some(&page))
    {
        return None;
    }
    let path = dir.join(file_name(&page));
    (!path.exists()).then_some(path)
}

/// Icon addresses to try for a page, best first: the touch icon (large), the
/// declared icons, then the conventional `/favicon.ico`.
pub fn candidates(doc: &Document, base: &str) -> Vec<String> {
    let mut touch = Vec::new();
    let mut icons = Vec::new();
    for id in doc.elements() {
        if doc.local_name(id) != Some("link") {
            continue;
        }
        let (Some(rel), Some(href)) = (doc.attr(id, "rel"), doc.attr(id, "href")) else {
            continue;
        };
        for token in rel.split_ascii_whitespace() {
            if token.eq_ignore_ascii_case("apple-touch-icon") {
                touch.push(href);
            } else if token.eq_ignore_ascii_case("icon") {
                icons.push(href);
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for href in touch.into_iter().chain(icons).chain(["/favicon.ico"]) {
        // HTTPS only: a page must not point the browser at local files.
        if let Some(u) = crate::browser::resolve_link(base, href)
            && u.starts_with("https:")
            && !out.contains(&u)
        {
            out.push(u);
        }
    }
    out.truncate(4);
    out
}

/// Downloads the first usable icon and saves it (blocking; off the UI thread).
pub fn download(candidates: &[String], path: &Path) {
    for url in candidates {
        let Ok(bytes) = crate::loader::fetch_icon(url) else {
            continue;
        };
        if bytes.len() > MAX_ICON_BYTES || sinter_image::decode(&bytes).is_err() {
            continue;
        }
        if let Some(dir) = path.parent()
            && let Err(e) = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(path, &bytes))
        {
            eprintln!("[icon] could not save {}: {e}", path.display());
        }
        return;
    }
}

/// Deletes saved icons of sites that are no longer favorites.
pub fn prune(favorites: &[Favorite], dir: &Path) {
    let keep: Vec<String> = favorites
        .iter()
        .filter_map(|f| host(&f.url))
        .map(|h| file_name(&h))
        .collect();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("site-") && name.ends_with(".icon") && !keep.contains(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Base64 `data:` URL; the image type is sniffed from the bytes.
fn encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::from("data:image/x-icon;base64,");
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                char::from(ALPHABET[(n >> (18 - 6 * i)) as usize & 63])
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn favorite(url: &str) -> Favorite {
        Favorite {
            url: url.into(),
            title: String::new(),
        }
    }

    #[test]
    fn bundled_logos_decode() {
        for (host, bytes) in BUNDLED {
            let image = sinter_image::decode(bytes).unwrap_or_else(|e| panic!("{host}: {e}"));
            assert!(image.width >= 32, "{host}");
        }
        for f in crate::settings::Settings::default().favorites {
            assert!(data_url(&f.url, None).is_some(), "{}", f.url);
        }
    }

    #[test]
    fn encodes_base64() {
        assert!(encode(b"M").ends_with(",TQ=="));
        assert!(encode(b"Ma").ends_with(",TWE="));
        assert!(encode(b"Man").ends_with(",TWFu"));
    }

    #[test]
    fn candidates_prefer_large_icons_and_https() {
        let doc = Document::parse_html(
            "<link rel='shortcut icon' href='/s.png'><link rel=mask-icon href=/m.svg>\
             <link rel=icon href='file:///C:/x.png'><link rel=apple-touch-icon href=t.png>",
        );
        assert_eq!(
            candidates(&doc, "https://a.example/b/"),
            [
                "https://a.example/b/t.png",
                "https://a.example/s.png",
                "https://a.example/favicon.ico"
            ]
        );
    }

    #[test]
    #[ignore = "uses the network"]
    fn downloads_a_real_icon() {
        let path = std::env::temp_dir().join(format!("sinter-icon-{}.icon", std::process::id()));
        let doc = crate::loader::load("https://docs.rs/", None).page;
        let urls = candidates(doc.document(), "https://docs.rs/");
        download(&urls, &path);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(sinter_image::decode(&bytes).is_ok());
    }

    #[test]
    fn saved_icons_follow_the_favorites() {
        let dir = std::env::temp_dir().join(format!("sinter-icons-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let favorites = [favorite("https://a.example/start")];
        assert!(missing("https://b.example/", &favorites, &dir).is_none());
        assert!(missing("https://en.wikipedia.org/", &favorites, &dir).is_none());
        let path = missing("https://a.example/other", &favorites, &dir).unwrap();
        std::fs::write(&path, b"x").unwrap();
        assert!(missing("https://a.example/", &favorites, &dir).is_none());
        assert!(data_url("https://a.example/", Some(&dir)).is_some());
        prune(&favorites, &dir);
        assert!(path.exists());
        prune(&[], &dir);
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
