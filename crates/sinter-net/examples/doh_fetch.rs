//! Fetches a URL through the sinter network session and prints what
//! happened on the wire.
//!
//! ```text
//! cargo run -p sinter-net --example doh_fetch -- https://example.com/ [--proxy socks5://127.0.0.1:9050] [--fragment]
//! ```

use sinter_net::session::{Destination, FragmentPolicy};
use sinter_net::{Config, Session};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mut url = "https://example.com/".to_owned();
    let mut config = Config::default();
    let mut show_body = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--proxy" => config.proxy = args.next().map(|p| p.parse().expect("proxy URL")),
            "--fragment" => config.fragment = FragmentPolicy::Always,
            "--no-ech" => config.ech = false,
            "--dot" => {
                config.dns = vec![
                    sinter_net::dns::Server::CLOUDFLARE_DOT,
                    sinter_net::dns::Server::QUAD9_DOT,
                ]
            }
            "--body" => show_body = true,
            _ => url = a,
        }
    }
    let session = Session::new(config);
    match session.fetch(&url, Destination::Document).await {
        Ok(r) => {
            let d = &r.diag;
            println!("GET {} -> {} ({} bytes)", r.url, r.status, r.body.len());
            println!("  dns:     {}", d.dns.unwrap_or("-"));
            println!(
                "  method:  {}",
                d.method.map_or("-".into(), |m| m.to_string())
            );
            println!(
                "  remote:  {}",
                d.remote.map_or("-".into(), |a| a.to_string())
            );
            println!(
                "  tls:     {} alpn={} ech_accepted={}",
                d.tls_version.unwrap_or("-"),
                d.alpn.as_deref().unwrap_or("-"),
                d.ech_accepted
            );
            for (m, k) in &d.failed {
                println!("  bypassed {m}: {}", k.label());
            }
            let text = r.text();
            if show_body {
                println!("{text}");
            }
            if let Some(t) = text
                .split("<title>")
                .nth(1)
                .and_then(|s| s.split("</title>").next())
            {
                println!("  <title>: {t}");
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
