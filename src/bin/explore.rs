//! Recon over plain HTTP: run a sequence of steps in one `HttpSession`
//! (one Chrome identity, one exit IP, shared cookies) and save each body.
//!
//! Steps: `GET <url>`, `POST <url> <k=v&k=v>`, `FETCH <url>`.
//!
//! ```text
//! cargo run --bin explore -- --name fps \
//!     "GET https://www.fastpeoplesearch.com/" \
//!     "GET /name/john-smith_dallas-tx"
//! ```

use std::path::PathBuf;

use chromint::Os;
use clap::Parser;
use peoplesearch_scraper::http::{HttpSession, SessionOptions};
use peoplesearch_scraper::proxy::ProxyPool;

#[derive(Parser)]
struct Args {
    /// Folder under recon/http for saved bodies.
    #[arg(long)]
    name: String,
    steps: Vec<String>,
    #[arg(long, default_value = "iproyal-proxy.txt")]
    proxies: PathBuf,
    #[arg(long, default_value = "windows")]
    os: String,
    /// Number of independent sessions (fresh IPs) to run the steps in.
    #[arg(long, default_value_t = 1)]
    sessions: usize,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "error".into()))
        .init();
    let args = Args::parse();
    let pool = ProxyPool::load(&args.proxies, Some("us"))?;
    let os = match args.os.as_str() {
        "linux" => Os::Linux,
        "android" => Os::Android,
        "mac" => Os::MacOS,
        _ => Os::Windows,
    };
    let dir = PathBuf::from("recon/http").join(&args.name);
    std::fs::create_dir_all(&dir)?;

    for s in 0..args.sessions {
        let mut session = HttpSession::new(SessionOptions {
            os,
            proxy: pool.fresh(),
            ..Default::default()
        })?;
        for (i, step) in args.steps.iter().enumerate() {
            let mut parts = step.splitn(3, ' ');
            let verb = parts.next().unwrap_or("GET");
            let url = parts.next().unwrap_or_default();
            let result = match verb {
                "POST" => {
                    let fields: Vec<(String, String)> =
                        url::form_urlencoded::parse(parts.next().unwrap_or_default().as_bytes())
                            .into_owned()
                            .collect();
                    let refs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                    session.submit_form(url, &refs).await
                }
                "FETCH" => session.fetch(url, &[]).await,
                _ => session.navigate(url).await,
            };
            match result {
                Ok(page) => {
                    let title = page
                        .body
                        .split_once("<title>")
                        .and_then(|(_, t)| t.split_once("</title>"))
                        .map(|(t, _)| t.trim().chars().take(80).collect::<String>())
                        .unwrap_or_default();
                    println!(
                        "s{s} [{i}] {verb} {} -> {} {:?} len={} cookies={} title={title:?}",
                        url,
                        page.status,
                        page.protection,
                        page.body.len(),
                        session.cookies().len()
                    );
                    if page.url.as_str() != url {
                        println!("         final url: {}", page.url);
                    }
                    std::fs::write(dir.join(format!("s{s}_step{i}.html")), &page.body)?;
                }
                Err(e) => println!("s{s} [{i}] {verb} {url} -> ERROR {e}"),
            }
        }
    }
    Ok(())
}
