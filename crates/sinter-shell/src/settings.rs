//! User settings, favorites and the built-in `sinter://start` and
//! `sinter://settings` pages (platform independent, unit tested).
//!
//! Settings live in a small `key=value` text file. Built-in pages change them
//! through `sinter://settings/...` links; the shell only honours those links
//! when the page that contains them is itself a `sinter://` page, so web
//! content cannot change settings.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sinter_net::Url;
use sinter_net::session::FragmentPolicy;

/// Start page with the favorites grid.
pub const START_PAGE: &str = "sinter://start";
/// Start page with its customize panel open.
pub const START_CUSTOMIZE: &str = "sinter://start/customize";
/// Settings page.
pub const SETTINGS_PAGE: &str = "sinter://settings";

const START_TEMPLATE: &str = include_str!("../pages/start.html");
const SETTINGS_TEMPLATE: &str = include_str!("../pages/settings.html");

/// Most favorites kept (older ones are dropped when adding beyond this).
const MAX_FAVORITES: usize = 48;

/// Search engines offered in settings and on the start page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchEngine {
    DuckDuckGo,
    Google,
    Bing,
    Yandex,
    Brave,
    Startpage,
    Ecosia,
    Mojeek,
    Wikipedia,
}

impl SearchEngine {
    const ALL: [SearchEngine; 9] = [
        Self::DuckDuckGo,
        Self::Google,
        Self::Bing,
        Self::Yandex,
        Self::Brave,
        Self::Startpage,
        Self::Ecosia,
        Self::Mojeek,
        Self::Wikipedia,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Google => "google",
            Self::Bing => "bing",
            Self::Yandex => "yandex",
            Self::Brave => "brave",
            Self::Startpage => "startpage",
            Self::Ecosia => "ecosia",
            Self::Mojeek => "mojeek",
            Self::Wikipedia => "wikipedia",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::Yandex => "Yandex",
            Self::Brave => "Brave Search",
            Self::Startpage => "Startpage",
            Self::Ecosia => "Ecosia",
            Self::Mojeek => "Mojeek",
            Self::Wikipedia => "Wikipedia",
        }
    }

    /// Result pages that rely on JavaScript (or bot checks that do), which
    /// Sinter's script support may not get through.
    fn needs_javascript(self) -> bool {
        matches!(self, Self::Google | Self::Yandex | Self::Ecosia)
    }

    /// URL prefix the percent-encoded query is appended to.
    pub fn query_prefix(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "https://html.duckduckgo.com/html/?q=",
            Self::Google => "https://www.google.com/search?q=",
            Self::Bing => "https://www.bing.com/search?q=",
            Self::Yandex => "https://yandex.com/search/?text=",
            Self::Brave => "https://search.brave.com/search?q=",
            Self::Startpage => "https://www.startpage.com/do/search?q=",
            Self::Ecosia => "https://www.ecosia.org/search?q=",
            Self::Mojeek => "https://www.mojeek.com/search?q=",
            Self::Wikipedia => "https://en.wikipedia.org/w/index.php?search=",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.key() == s)
    }
}

/// Built-in start page wallpapers: key, accessible label, SVG source.
const WALLPAPERS: [(&str, &str, &str); 6] = [
    (
        "dunes",
        "Dunes",
        include_str!("../pages/wallpapers/dunes.svg"),
    ),
    ("tide", "Tide", include_str!("../pages/wallpapers/tide.svg")),
    (
        "meadow",
        "Meadow",
        include_str!("../pages/wallpapers/meadow.svg"),
    ),
    ("dawn", "Dawn", include_str!("../pages/wallpapers/dawn.svg")),
    ("dusk", "Dusk", include_str!("../pages/wallpapers/dusk.svg")),
    (
        "aurora",
        "Aurora",
        include_str!("../pages/wallpapers/aurora.svg"),
    ),
];

/// Wallpaper setting value that picks a different wallpaper on each visit.
const RANDOM: &str = "random";

/// `data:` URL of an SVG wallpaper, resized to `width` x `height` (thumbnails
/// rasterize small instead of at full size).
fn wallpaper_url(svg: &str, size: Option<(u32, u32)>) -> String {
    let svg = match size {
        Some((w, h)) => svg.replacen(
            "width=\"1440\" height=\"900\"",
            &format!("width=\"{w}\" height=\"{h}\""),
            1,
        ),
        None => svg.to_owned(),
    };
    format!("data:image/svg+xml,{}", percent_encode(svg.trim()))
}

/// A favorite site shown on the start page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Favorite {
    pub url: String,
    pub title: String,
}

/// Window and built-in page appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    /// Follow the Windows setting.
    System,
    Light,
    Dark,
}

impl Appearance {
    const ALL: [(Appearance, &'static str, &'static str); 3] = [
        (Self::System, "system", "System"),
        (Self::Light, "light", "Light"),
        (Self::Dark, "dark", "Dark"),
    ];

    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.1 == s).map(|a| a.0)
    }
}

/// Persistent user settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub favorites: Vec<Favorite>,
    pub appearance: Appearance,
    pub search: SearchEngine,
    /// ClientHello fragmentation (applies from the next launch).
    pub fragment: FragmentPolicy,
    /// Encrypted Client Hello (applies from the next launch).
    pub ech: bool,
    /// Start page sections.
    pub show_favorites: bool,
    pub show_privacy: bool,
    /// Start page background image on or off, and which one ([`RANDOM`] or a key).
    pub background: bool,
    pub wallpaper: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            favorites: vec![
                Favorite {
                    url: "https://en.wikipedia.org/".into(),
                    title: "Wikipedia".into(),
                },
                Favorite {
                    url: "https://www.rust-lang.org/".into(),
                    title: "Rust".into(),
                },
                Favorite {
                    url: "https://crypto.cloudflare.com/cdn-cgi/trace".into(),
                    title: "ECH check".into(),
                },
            ],
            appearance: Appearance::System,
            search: SearchEngine::DuckDuckGo,
            fragment: FragmentPolicy::Auto,
            ech: true,
            show_favorites: true,
            show_privacy: true,
            background: true,
            wallpaper: RANDOM.into(),
        }
    }
}

/// What a `sinter://settings/...` link asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Settings changed: save them and reload the page that sent the link.
    Changed,
    /// Not a settings action.
    None,
}

fn fragment_key(f: FragmentPolicy) -> &'static str {
    match f {
        FragmentPolicy::Auto => "auto",
        FragmentPolicy::Always => "always",
        FragmentPolicy::Never => "never",
    }
}

fn fragment_from_key(s: &str) -> Option<FragmentPolicy> {
    match s {
        "auto" => Some(FragmentPolicy::Auto),
        "always" => Some(FragmentPolicy::Always),
        "never" => Some(FragmentPolicy::Never),
        _ => None,
    }
}

impl Settings {
    /// Default settings file: `%APPDATA%\Sinter\settings.txt`.
    pub fn default_path() -> Option<PathBuf> {
        std::env::var_os("APPDATA").map(|d| Path::new(&d).join("Sinter").join("settings.txt"))
    }

    /// Folder with saved site logos, next to the settings file.
    pub fn icons_dir(settings_file: &Path) -> Option<PathBuf> {
        settings_file.parent().map(|d| d.join("icons"))
    }

    /// Reads settings; a missing or unreadable file gives the defaults.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).map_or_else(|_| Self::default(), |s| Self::parse(&s))
    }

    /// Writes settings, creating the folder if needed.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.serialize())
    }

    /// Parses the `key=value` format; unknown keys and bad values are ignored.
    pub fn parse(text: &str) -> Self {
        let mut s = Settings {
            favorites: Vec::new(),
            ..Settings::default()
        };
        let mut saw_favorites = false;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "appearance" => {
                    s.appearance = Appearance::from_key(value.trim()).unwrap_or(s.appearance);
                }
                "search" => s.search = SearchEngine::from_key(value.trim()).unwrap_or(s.search),
                "fragment" => s.fragment = fragment_from_key(value.trim()).unwrap_or(s.fragment),
                "ech" => s.ech = value.trim() != "off",
                "start-favorites" => s.show_favorites = value.trim() != "off",
                "start-privacy" => s.show_privacy = value.trim() != "off",
                "background" => s.background = value.trim() != "off",
                "wallpaper" => {
                    if is_wallpaper(value.trim()) {
                        s.wallpaper = value.trim().to_owned();
                    }
                }
                "favorites" => saw_favorites = true,
                "favorite" => {
                    saw_favorites = true;
                    let (url, title) = value.split_once('\t').unwrap_or((value, ""));
                    if is_web_url(url) && s.favorites.len() < MAX_FAVORITES {
                        s.favorites.push(Favorite {
                            url: url.to_owned(),
                            title: title.trim().to_owned(),
                        });
                    }
                }
                _ => {}
            }
        }
        if !saw_favorites {
            s.favorites = Settings::default().favorites;
        }
        s
    }

    /// The `key=value` form read by [`Settings::parse`].
    pub fn serialize(&self) -> String {
        let mut out = String::from("# Sinter settings\n");
        let _ = writeln!(out, "appearance={}", self.appearance.key());
        let _ = writeln!(out, "search={}", self.search.key());
        let _ = writeln!(out, "fragment={}", fragment_key(self.fragment));
        let on = |b: bool| if b { "on" } else { "off" };
        let _ = writeln!(out, "ech={}", on(self.ech));
        let _ = writeln!(out, "start-favorites={}", on(self.show_favorites));
        let _ = writeln!(out, "start-privacy={}", on(self.show_privacy));
        let _ = writeln!(out, "background={}", on(self.background));
        let _ = writeln!(out, "wallpaper={}", self.wallpaper);
        // Marks an intentionally empty list, so defaults are not restored.
        out.push_str("favorites=\n");
        for f in &self.favorites {
            let title: String = f.title.chars().filter(|c| !c.is_control()).collect();
            let _ = writeln!(out, "favorite={}\t{}", f.url, title);
        }
        out
    }

    #[cfg(test)]
    pub fn is_favorite(&self, url: &str) -> bool {
        self.favorites.iter().any(|f| f.url == url)
    }

    /// Adds `url` to the favorites, or removes it if present. Returns whether
    /// it is now a favorite.
    pub fn toggle_favorite(&mut self, url: &str, title: &str) -> bool {
        if let Some(i) = self.favorites.iter().position(|f| f.url == url) {
            self.favorites.remove(i);
            return false;
        }
        if !is_web_url(url) {
            return false;
        }
        if self.favorites.len() >= MAX_FAVORITES {
            self.favorites.remove(0);
        }
        self.favorites.push(Favorite {
            url: url.to_owned(),
            title: title.to_owned(),
        });
        true
    }

    /// Applies a `sinter://settings/...` link.
    pub fn apply(&mut self, link: &str) -> Action {
        let Ok(u) = Url::parse(link) else {
            return Action::None;
        };
        if u.scheme() != "sinter" || u.host_str() != Some("settings") {
            return Action::None;
        }
        let pairs: Vec<(String, String)> = u
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let mut changed = false;
        match u.path() {
            "/set" => {
                for (k, v) in &pairs {
                    match k.as_str() {
                        "appearance" => {
                            if let Some(a) = Appearance::from_key(v) {
                                self.appearance = a;
                                changed = true;
                            }
                        }
                        "search" => {
                            if let Some(e) = SearchEngine::from_key(v) {
                                self.search = e;
                                changed = true;
                            }
                        }
                        "fragment" => {
                            if let Some(f) = fragment_from_key(v) {
                                self.fragment = f;
                                changed = true;
                            }
                        }
                        "ech" => {
                            self.ech = v != "off";
                            changed = true;
                        }
                        "start-favorites" => {
                            self.show_favorites = v != "off";
                            changed = true;
                        }
                        "start-privacy" => {
                            self.show_privacy = v != "off";
                            changed = true;
                        }
                        "background" => {
                            self.background = v != "off";
                            changed = true;
                        }
                        "wallpaper" if is_wallpaper(v) => {
                            self.wallpaper = v.clone();
                            self.background = true;
                            changed = true;
                        }
                        _ => {}
                    }
                }
            }
            "/remove-favorite" => {
                if let Some((_, url)) = pairs.iter().find(|(k, _)| k == "url") {
                    let before = self.favorites.len();
                    self.favorites.retain(|f| &f.url != url);
                    changed = self.favorites.len() != before;
                }
            }
            _ => {}
        }
        if changed {
            Action::Changed
        } else {
            Action::None
        }
    }

    /// HTML of `sinter://start` (`customize`: with the customize panel open,
    /// `sinter://start/customize`). `seed` picks the wallpaper when it is random;
    /// `icons` is the folder with saved site logos.
    pub fn start_page(&self, customize: bool, seed: u64, icons: Option<&Path>) -> String {
        let mut sections = String::new();
        if self.show_favorites {
            sections.push_str("<section class=\"card favorites-card\"><h1>Favorites</h1>");
            if self.favorites.is_empty() {
                sections.push_str(
                    "<p class=\"empty\">No favorites yet. Press Ctrl+D on any page to add it here.</p>",
                );
            } else {
                sections.push_str("<div class=\"favorites\">");
                for f in &self.favorites {
                    let name = display_name(f);
                    let icon = crate::site_icons::data_url(&f.url, icons).map_or_else(
                        || {
                            let letter = name
                                .chars()
                                .find(|c| c.is_alphanumeric())
                                .map_or('?', |c| c.to_uppercase().next().unwrap_or(c));
                            format!("<span class=\"icon\">{}</span>", esc(&letter.to_string()))
                        },
                        |src| {
                            format!("<span class=\"icon logo\"><img src=\"{src}\" alt=\"\"></span>")
                        },
                    );
                    let _ = write!(
                        sections,
                        "<a class=\"tile\" href=\"{}\">{icon}<span class=\"name\">{}</span></a>",
                        esc(&f.url),
                        esc(&name)
                    );
                }
                sections.push_str("</div>");
            }
            sections.push_str("</section>");
        }
        if self.show_privacy {
            let _ = write!(
                sections,
                "<section class=\"card privacy-card\"><h2>Privacy Report</h2><ul class=\"facts\">{}{}{}</ul></section>",
                fact(
                    "Encrypted DNS",
                    "Lookups go over HTTPS or TLS, never in plain text."
                ),
                fact(
                    "Encrypted Client Hello",
                    if self.ech {
                        "On: the server name is hidden when a site supports it."
                    } else {
                        "Off."
                    }
                ),
                fact(
                    "Search",
                    &format!(
                        "{}{}",
                        self.search.label(),
                        if self.search.needs_javascript() {
                            " (may need JavaScript)."
                        } else {
                            ", without JavaScript."
                        }
                    )
                ),
            );
        }
        let wallpaper = if self.wallpaper == RANDOM {
            Some(WALLPAPERS[(seed % WALLPAPERS.len() as u64) as usize])
        } else {
            WALLPAPERS.into_iter().find(|w| w.0 == self.wallpaper)
        };
        let (class, style) = match wallpaper {
            Some((_, _, svg)) if self.background => (
                "wallpaper",
                format!("background-image: url('{}')", wallpaper_url(svg, None)),
            ),
            _ => ("plain", String::new()),
        };
        let edit = if customize {
            format!("<a class=\"edit\" href=\"{START_PAGE}\">Done</a>")
        } else {
            format!("<a class=\"edit\" href=\"{START_CUSTOMIZE}\">Edit</a>")
        };
        START_TEMPLATE
            .replace("{{BODY_CLASS}}", class)
            .replace("{{BODY_STYLE}}", &esc(&style))
            .replace("{{SECTIONS}}", &sections)
            .replace("{{EDIT}}", &edit)
            .replace(
                "{{CUSTOMIZE}}",
                &if customize {
                    self.customize_panel()
                } else {
                    String::new()
                },
            )
    }

    /// The start page's customize panel: sections, background, search engine.
    fn customize_panel(&self) -> String {
        let set = |q: &str| esc(&format!("{SETTINGS_PAGE}/set?{q}"));
        let check = |on: bool, href: String, label: &str, hint: &str| {
            format!(
                "<a class=\"row\" href=\"{href}\"><span class=\"check{}\">{}</span><span class=\"label\">{}</span>{}</a>",
                if on { " on" } else { "" },
                if on { "\u{2713}" } else { "" },
                esc(label),
                if hint.is_empty() {
                    String::new()
                } else {
                    format!("<span class=\"hint\">{}</span>", esc(hint))
                }
            )
        };
        let toggle = |key: &str, on: bool| set(&format!("{key}={}", if on { "off" } else { "on" }));
        let mut h = String::from("<aside class=\"customize\"><h3>Start Page</h3>");
        h.push_str(&check(
            self.show_favorites,
            toggle("start-favorites", self.show_favorites),
            "Favorites",
            "",
        ));
        h.push_str(&check(
            self.show_privacy,
            toggle("start-privacy", self.show_privacy),
            "Privacy Report",
            "",
        ));
        h.push_str("<h3>Background</h3>");
        h.push_str(&check(
            self.background,
            toggle("background", self.background),
            "Background Image",
            "",
        ));
        h.push_str("<div class=\"wallpapers\">");
        let thumb = |on: bool, key: &str, inner: String| {
            format!(
                "<a class=\"thumb{}\" href=\"{}\">{inner}</a>",
                if on && self.background { " on" } else { "" },
                set(&format!("wallpaper={key}"))
            )
        };
        h.push_str(&thumb(
            self.wallpaper == RANDOM,
            RANDOM,
            "<span class=\"swatch random\" title=\"Random\">\u{2928}</span>".to_owned(),
        ));
        for (key, label, svg) in WALLPAPERS {
            let style = format!(
                "background-image: url('{}')",
                wallpaper_url(svg, Some((240, 150)))
            );
            h.push_str(&thumb(
                self.wallpaper == key,
                key,
                format!(
                    "<span class=\"swatch\" title=\"{}\" style=\"{}\"></span>",
                    esc(label),
                    esc(&style)
                ),
            ));
        }
        h.push_str("</div><h3>Search Engine</h3>");
        for e in SearchEngine::ALL {
            h.push_str(&check(
                e == self.search,
                set(&format!("search={}", e.key())),
                e.label(),
                if e.needs_javascript() {
                    "may need JavaScript"
                } else {
                    ""
                },
            ));
        }
        h.push_str("</aside>");
        h
    }

    /// HTML of `sinter://settings`. `effective` describes options overridden
    /// for this run (command line or environment), shown in the note.
    pub fn settings_page(&self, effective: &str) -> String {
        let seg = |on: bool, href: String, label: &str| {
            format!(
                "<a class=\"seg{}\" href=\"{}\">{}</a>",
                if on { " on" } else { "" },
                esc(&href),
                esc(label)
            )
        };
        let segmented =
            |items: Vec<String>| format!("<span class=\"segmented\">{}</span>", items.concat());
        let on_off = |key: &str, on: bool| {
            segmented(vec![
                seg(on, format!("{SETTINGS_PAGE}/set?{key}=on"), "On"),
                seg(!on, format!("{SETTINGS_PAGE}/set?{key}=off"), "Off"),
            ])
        };
        let appearance = segmented(
            Appearance::ALL
                .into_iter()
                .map(|(a, key, label)| {
                    seg(
                        a == self.appearance,
                        format!("{SETTINGS_PAGE}/set?appearance={key}"),
                        label,
                    )
                })
                .collect(),
        );
        let search: String = SearchEngine::ALL
            .into_iter()
            .map(|e| {
                seg(
                    e == self.search,
                    format!("{SETTINGS_PAGE}/set?search={}", e.key()),
                    e.label(),
                )
            })
            .collect();
        let mut wallpapers = String::new();
        for (key, label, image) in std::iter::once((RANDOM, "Random", None))
            .chain(WALLPAPERS.into_iter().map(|w| (w.0, w.1, Some(w.2))))
        {
            let on = self.background && self.wallpaper == key;
            let style = image.map_or_else(String::new, |svg| {
                format!(
                    "background-image: url('{}')",
                    wallpaper_url(svg, Some((240, 150)))
                )
            });
            let _ = write!(
                wallpapers,
                "<a class=\"thumb{}\" href=\"{SETTINGS_PAGE}/set?wallpaper={key}\"><span class=\"swatch\" style=\"{}\">{}</span><span class=\"caption\">{}</span></a>",
                if on { " on" } else { "" },
                esc(&style),
                if image.is_none() { "\u{2928}" } else { "" },
                esc(label)
            );
        }
        let fragment = segmented(
            [
                (FragmentPolicy::Auto, "Auto"),
                (FragmentPolicy::Always, "Always"),
                (FragmentPolicy::Never, "Never"),
            ]
            .into_iter()
            .map(|(f, label)| {
                seg(
                    f == self.fragment,
                    format!("{SETTINGS_PAGE}/set?fragment={}", fragment_key(f)),
                    label,
                )
            })
            .collect(),
        );
        let mut sections = String::new();
        sections.push_str(&group(
            "Appearance",
            &[row(
                "Theme",
                "Colors of the window, built-in pages and sites that support dark mode.",
                &appearance,
            )],
        ));
        sections.push_str(&group(
            "Search",
            &[stacked_row(
                "Search engine",
                "Used when the address field holds words instead of an address.",
                &format!("<div class=\"choices\">{search}</div>"),
            )],
        ));
        sections.push_str(&group(
            "Start page",
            &[
                row(
                    "Favorites",
                    "Show your favorites when a new tab opens.",
                    &on_off("start-favorites", self.show_favorites),
                ),
                row(
                    "Privacy Report",
                    "Show how Sinter protects your connections.",
                    &on_off("start-privacy", self.show_privacy),
                ),
                row(
                    "Background image",
                    "Show a wallpaper behind the start page.",
                    &on_off("background", self.background),
                ),
                stacked_row(
                    "Wallpaper",
                    "Random picks a different one each time.",
                    &format!("<div class=\"wallpapers\">{wallpapers}</div>"),
                ),
            ],
        ));
        sections.push_str(&group(
            "Connection",
            &[
                row(
                    "Encrypted Client Hello",
                    "Hide the site name in the TLS handshake when the site publishes a key.",
                    &on_off("ech", self.ech),
                ),
                row(
                    "ClientHello fragmentation",
                    "Split the first TLS message: only after a connection looks blocked, always, or never.",
                    &fragment,
                ),
            ],
        ));
        let favorites: Vec<String> = self
            .favorites
            .iter()
            .map(|f| {
                let remove = format!(
                    "<a class=\"action\" href=\"{}\">Remove</a>",
                    esc(&format!(
                        "{SETTINGS_PAGE}/remove-favorite?url={}",
                        percent_encode(&f.url)
                    ))
                );
                row(&display_name(f), &f.url, &remove)
            })
            .collect();
        if !favorites.is_empty() {
            sections.push_str(&group("Favorites", &favorites));
        }
        sections.push_str(&group(
            "About",
            &[
                row("Version", "Sinter for Windows", env!("CARGO_PKG_VERSION")),
                row(
                    "Engine",
                    "Sinter's own HTML, CSS, layout and paint engine.",
                    "Bloomery",
                ),
                row(
                    "Source code",
                    "Sinter is open source under the MIT and Apache 2.0 licenses.",
                    "<a class=\"action\" href=\"https://github.com/osw4ldd/sinter-browser\">GitHub</a>",
                ),
            ],
        ));
        let mut note = String::from("Connection settings apply the next time Sinter starts.");
        if !effective.is_empty() {
            let _ = write!(note, " {effective}");
        }
        SETTINGS_TEMPLATE
            .replace("{{SECTIONS}}", &sections)
            .replace("{{NOTE}}", &esc(&note))
    }
}

fn is_wallpaper(key: &str) -> bool {
    key == RANDOM || WALLPAPERS.iter().any(|w| w.0 == key)
}

/// Only web pages can be favorites.
fn is_web_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

/// Title, or the host without `www.` when the page had none.
fn display_name(f: &Favorite) -> String {
    if !f.title.trim().is_empty() {
        return f.title.trim().to_owned();
    }
    Url::parse(&f.url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.trim_start_matches("www.").to_owned())
        })
        .unwrap_or_else(|| f.url.clone())
}

fn fact(title: &str, text: &str) -> String {
    format!("<li><b>{}</b><span>{}</span></li>", esc(title), esc(text))
}

fn row(title: &str, hint: &str, control: &str) -> String {
    format!(
        "<div class=\"row\"><div class=\"label\"><span class=\"title\">{}</span><span class=\"hint\">{}</span></div><div class=\"control\">{control}</div></div>",
        esc(title),
        esc(hint)
    )
}

/// A row whose control sits below its label, for wide controls.
fn stacked_row(title: &str, hint: &str, control: &str) -> String {
    row(title, hint, control).replacen("class=\"row\"", "class=\"row stacked\"", 1)
}

fn group(title: &str, rows: &[String]) -> String {
    format!(
        "<section class=\"group\"><h2>{}</h2>{}</section>",
        esc(title),
        rows.concat()
    )
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encodes everything outside the URL-safe unreserved set.
fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_the_file_format() {
        let mut s = Settings {
            search: SearchEngine::Mojeek,
            fragment: FragmentPolicy::Never,
            ech: false,
            ..Settings::default()
        };
        s.toggle_favorite("https://example.com/", "Example\tsite\n");
        assert_eq!(
            Settings::parse(&s.serialize())
                .favorites
                .last()
                .map(|f| f.title.as_str()),
            Some("Examplesite")
        );
        let mut expected = s.clone();
        if let Some(f) = expected.favorites.last_mut() {
            f.title = "Examplesite".into();
        }
        assert_eq!(Settings::parse(&s.serialize()), expected);
    }

    #[test]
    fn empty_favorites_stay_empty_and_garbage_is_ignored() {
        let mut s = Settings::default();
        s.favorites.clear();
        assert!(Settings::parse(&s.serialize()).favorites.is_empty());
        let g = Settings::parse(
            "nonsense\nsearch=altavista\nfragment=sometimes\nfavorite=javascript:alert(1)\tx\n",
        );
        assert_eq!(g.search, SearchEngine::DuckDuckGo);
        assert_eq!(g.fragment, FragmentPolicy::Auto);
        assert!(g.favorites.is_empty(), "non-web URLs are not favorites");
        assert_eq!(Settings::parse("").favorites, Settings::default().favorites);
    }

    #[test]
    fn favorites_toggle_and_only_accept_web_pages() {
        let mut s = Settings::default();
        assert!(s.toggle_favorite("https://example.com/", "Example"));
        assert!(s.is_favorite("https://example.com/"));
        assert!(!s.toggle_favorite("https://example.com/", "Example"));
        assert!(!s.toggle_favorite("sinter://settings", "Settings"));
        assert!(!s.toggle_favorite("file:///C:/x.html", "x"));
    }

    #[test]
    fn settings_links_change_settings() {
        let mut s = Settings::default();
        assert_eq!(
            s.apply("sinter://settings/set?search=wikipedia"),
            Action::Changed
        );
        assert_eq!(s.search, SearchEngine::Wikipedia);
        assert_eq!(
            s.apply("sinter://settings/set?ech=off&fragment=always"),
            Action::Changed
        );
        assert!(!s.ech);
        assert_eq!(s.fragment, FragmentPolicy::Always);
        let url = "https://en.wikipedia.org/";
        let link = format!(
            "sinter://settings/remove-favorite?url={}",
            percent_encode(url)
        );
        assert_eq!(s.apply(&link), Action::Changed);
        assert!(!s.is_favorite(url));
        assert_eq!(s.apply(&link), Action::None);
        assert_eq!(s.apply("https://settings/set?ech=off"), Action::None);
        assert_eq!(
            s.apply("sinter://settings/set?search=altavista"),
            Action::None
        );
    }

    #[test]
    fn pages_escape_and_link_actions() {
        let mut s = Settings::default();
        s.favorites.clear();
        assert!(s.start_page(false, 0, None).contains("class=\"empty\""));
        s.toggle_favorite("https://example.com/?a=1&b=<2>", "<script>x</script>");
        let start = s.start_page(false, 0, None);
        assert!(start.contains("&lt;script&gt;x&lt;/script&gt;"));
        assert!(!start.contains("<script>"));
        let logos = Settings::default().start_page(false, 0, None);
        assert_eq!(logos.matches("class=\"icon logo\"").count(), 3);
        assert!(start.contains("<span class=\"icon\">S</span>"));
        assert!(!start.contains("{{"));
        let settings = s.settings_page("Proxy from --proxy.");
        assert!(settings.contains("seg on\" href=\"sinter://settings/set?search=duckduckgo\""));
        assert!(
            settings
                .contains("remove-favorite?url=https%3A%2F%2Fexample.com%2F%3Fa%3D1%26b%3D%3C2%3E")
        );
        assert!(settings.contains("Proxy from --proxy."));
        assert!(!settings.contains("{{"));
    }

    #[test]
    fn start_page_customizing_and_wallpapers() {
        let mut s = Settings::default();
        // Random: the seed picks the wallpaper; the page always has one.
        let a = s.start_page(false, 0, None);
        let b = s.start_page(false, 1, None);
        assert!(a.contains("class=\"wallpaper\""));
        assert_ne!(a, b);
        assert!(!a.contains("class=\"customize\""));
        let c = s.start_page(true, 0, None);
        assert!(c.contains("<aside class=\"customize\">"));
        assert!(c.contains(">Done</a>"));
        assert!(c.contains("set?wallpaper=random"));
        assert!(c.contains("may need JavaScript"));
        assert_eq!(
            s.apply("sinter://settings/set?wallpaper=tide"),
            Action::Changed
        );
        assert_eq!(s.wallpaper, "tide");
        assert_eq!(s.start_page(false, 0, None), s.start_page(false, 5, None));
        assert_eq!(
            s.apply("sinter://settings/set?wallpaper=nope"),
            Action::None
        );
        assert_eq!(
            s.apply("sinter://settings/set?background=off"),
            Action::Changed
        );
        assert!(s.start_page(false, 0, None).contains("class=\"plain\""));
        assert_eq!(
            s.apply("sinter://settings/set?start-privacy=off"),
            Action::Changed
        );
        assert!(!s.start_page(false, 0, None).contains("privacy-card"));
        assert_eq!(
            s.apply("sinter://settings/set?search=yandex"),
            Action::Changed
        );
        let back = Settings::parse(&s.serialize());
        assert_eq!(back, s);
        assert_eq!(
            SearchEngine::Yandex.query_prefix(),
            "https://yandex.com/search/?text="
        );
    }

    #[test]
    fn settings_page_covers_appearance_and_start_page() {
        let mut s = Settings::default();
        assert_eq!(
            s.apply("sinter://settings/set?appearance=dark"),
            Action::Changed
        );
        assert_eq!(s.apply("sinter://settings/set?appearance=x"), Action::None);
        assert_eq!(s.appearance, Appearance::Dark);
        assert_eq!(Settings::parse(&s.serialize()), s);
        s.apply("sinter://settings/set?wallpaper=tide");
        let page = s.settings_page("");
        for on in [
            "seg on\" href=\"sinter://settings/set?appearance=dark\"",
            "seg on\" href=\"sinter://settings/set?start-favorites=on\"",
            "seg on\" href=\"sinter://settings/set?ech=on\"",
            "thumb on\" href=\"sinter://settings/set?wallpaper=tide\"",
        ] {
            assert!(page.contains(on), "{on}");
        }
        assert!(page.contains(env!("CARGO_PKG_VERSION")));
    }
}
