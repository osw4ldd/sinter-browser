//! sinter browser shell.
//!
//! The web content is produced by the engine (`sinter-render` display list);
//! everything around it (toolbar, tabs, sidebar) is native chrome drawn by the shell.
//! `browser`, `chrome`, `textfield` and `loader` are platform-independent;
//! `windows_shell` is the Win32 front end.
//!
//! ```text
//! sinter [URL] [--proxy socks5://host:port | http://host:port] [--fragment auto|always|never] [--no-ech]
//! ```
//! The proxy can also come from the `SINTER_PROXY` environment variable.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod browser;
mod chrome;
mod cors;
mod loader;
mod media;
mod media_controls;
mod media_source;
mod scroll;
mod settings;
mod site_icons;
mod tab_strip;
mod textfield;
#[cfg(windows)]
mod web_fonts;
#[cfg(windows)]
mod windows_shell;

use sinter_net::Config;
use sinter_net::session::FragmentPolicy;

/// Network config from saved settings (command-line options override it).
fn base_config(s: &settings::Settings) -> Config {
    Config {
        fragment: s.fragment,
        ech: s.ech,
        ..Config::default()
    }
}

/// Parses command-line options over `config` into the start URL and network config.
fn parse_args(
    args: impl IntoIterator<Item = String>,
    env_proxy: Option<String>,
    mut config: Config,
) -> Result<(String, Config), String> {
    let mut start = None;
    let mut proxy = env_proxy;
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--proxy" => proxy = Some(args.next().ok_or("--proxy needs a URL")?),
            "--fragment" => {
                config.fragment = match args.next().as_deref() {
                    Some("auto") => FragmentPolicy::Auto,
                    Some("always") => FragmentPolicy::Always,
                    Some("never") => FragmentPolicy::Never,
                    _ => return Err("--fragment takes auto, always or never".into()),
                }
            }
            "--no-ech" => config.ech = false,
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            // A path to an existing file (also relative ones) opens that file.
            _ => {
                let path = std::path::Path::new(&a);
                let input = match std::path::absolute(path) {
                    Ok(abs) if path.is_file() => abs.to_string_lossy().into_owned(),
                    _ => a,
                };
                start = Some(browser::interpret_input(&input));
            }
        }
    }
    if let Some(p) = proxy.filter(|p| !p.trim().is_empty()) {
        config.proxy = Some(
            p.trim()
                .parse()
                .map_err(|e: sinter_net::NetError| e.to_string())?,
        );
    }
    Ok((
        start.unwrap_or_else(|| browser::START_URL.to_owned()),
        config,
    ))
}

/// One-line description of options this run overrides (settings page note).
fn overrides_note(saved: &Config, effective: &Config) -> String {
    let mut parts = Vec::new();
    if effective.proxy.is_some() {
        parts.push("a proxy (--proxy or SINTER_PROXY)");
    }
    if effective.fragment != saved.fragment {
        parts.push("--fragment");
    }
    if effective.ech != saved.ech {
        parts.push("--no-ech");
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("This session also uses {}.", parts.join(", "))
    }
}

/// Removes `flag` and its value from `args`.
fn take_flag(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    let v = args.get(i + 1).cloned();
    args.drain(i..(i + 2).min(args.len()));
    v
}

fn main() {
    let path = settings::Settings::default_path();
    let saved = path
        .as_deref()
        .map_or_else(settings::Settings::default, settings::Settings::load);
    let base = base_config(&saved);
    // `--screenshot out.png [--width N]`: render without a window (see `windows_shell::screenshot`).
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--js`: run the page's scripts before the screenshot.
    let js = match args.iter().position(|a| a == "--js") {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    };
    // `--js-profile report.json`: with `--js --screenshot`, write a script profile.
    let js_profile = take_flag(&mut args, "--js-profile");
    // `--js-dom page.html`: with `--js --screenshot`, write the document after scripts ran.
    let js_dom = take_flag(&mut args, "--js-dom");
    let mut take = |flag: &str| take_flag(&mut args, flag);
    let shot = take("--screenshot");
    let width = take("--width").and_then(|w| w.parse::<f32>().ok());
    let find = take("--find");
    let scroll = take("--scroll").and_then(|s| s.parse::<f32>().ok());
    let (start, config) = match parse_args(args, std::env::var("SINTER_PROXY").ok(), base.clone()) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("sinter: {e}");
            std::process::exit(2);
        }
    };
    let note = overrides_note(&base, &config);
    loader::init(config);
    #[cfg(windows)]
    if let Some(out) = shot {
        let width = width.unwrap_or(1024.0).clamp(200.0, 4000.0);
        if let Err(err) = windows_shell::screenshot(
            &start,
            std::path::Path::new(&out),
            width,
            6000.0,
            find.as_deref(),
            scroll,
            js.then_some(windows_shell::JsOptions {
                profile: js_profile.map(std::path::PathBuf::from),
                dom: js_dom.map(std::path::PathBuf::from),
            }),
        ) {
            eprintln!("sinter: {err}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(not(windows))]
    let _ = (shot, width, js, js_profile, js_dom);
    if let Some(dir) = path.as_deref().and_then(std::path::Path::parent) {
        loader::enable_cookie_file(dir.join("cookies.txt"));
    }
    #[cfg(windows)]
    if let Err(err) = windows_shell::run(start, saved, path, note) {
        eprintln!("sinter: {err}");
        std::process::exit(1);
    }
    #[cfg(not(windows))]
    {
        let _ = (start, saved, path, note);
        eprintln!("sinter-shell currently targets Windows; other platform shells are planned.");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn command_line() {
        let (url, c) = parse_args(
            args("example.com --proxy socks5://127.0.0.1:9050 --fragment always --no-ech"),
            None,
            Config::default(),
        )
        .unwrap();
        assert_eq!(url, "https://example.com/");
        assert!(c.proxy.is_some() && !c.ech && c.fragment == FragmentPolicy::Always);
        let (url, c) = parse_args(
            args(""),
            Some("http://10.0.0.1:3128".into()),
            Config::default(),
        )
        .unwrap();
        assert_eq!(url, browser::START_URL);
        assert!(c.proxy.is_some(), "proxy from SINTER_PROXY");
        assert!(parse_args(args("--proxy ftp://x:1"), None, Config::default()).is_err());
        assert!(parse_args(args("--bogus"), None, Config::default()).is_err());
        let (url, _) = parse_args(args("Cargo.toml"), None, Config::default()).unwrap();
        assert!(
            url.starts_with("file:///") && url.ends_with("/Cargo.toml"),
            "{url}"
        );
    }
}
