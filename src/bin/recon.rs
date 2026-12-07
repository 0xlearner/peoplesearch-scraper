//! Browser recon: drive a real Chrome (chromint's driver) through a US proxy,
//! visit a sequence of URLs and dump what an HTTP-only scraper needs to know:
//! final URL, HTML, cookies, screenshot and every document/XHR/fetch request
//! with headers and bodies.
//!
//! ```text
//! xvfb-run -a cargo run --bin recon -- --name truepeoplesearch \
//!     --url https://www.truepeoplesearch.com/ \
//!     --url 'https://www.truepeoplesearch.com/results?name=John%20Smith&citystatezip=Dallas,%20TX'
//! ```

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use chromint::browser::{Browser, StealthConfig};
use chromint::{CaptureOptions, RequestCapture};
use clap::Parser;
use peoplesearch_scraper::mint::forwarder;
use peoplesearch_scraper::proxy::ProxyPool;
use serde_json::json;

#[derive(Parser, Debug)]
struct Args {
    /// Output folder name under --out.
    #[arg(long)]
    name: String,
    /// URLs to visit in order, in one browser session.
    #[arg(long = "url", required = true)]
    urls: Vec<String>,
    /// After the last URL, click the first link matching this CSS selector.
    #[arg(long)]
    follow: Option<String>,
    #[arg(long, default_value = "iproyal-proxy.txt")]
    proxies: PathBuf,
    #[arg(long, default_value = "us")]
    country: String,
    #[arg(long, default_value = "recon")]
    out: PathBuf,
    /// Seconds to wait on each page (challenges, lazy XHR).
    #[arg(long, default_value_t = 12)]
    settle: u64,
    #[arg(long)]
    headless: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("warn").init();
    let args = Args::parse();
    let dir = args.out.join(&args.name);
    std::fs::create_dir_all(&dir)?;

    let pool = ProxyPool::load(&args.proxies, Some(&args.country))?;
    let proxy = pool.pick().context("empty proxy list")?.clone().with_scheme("http");

    // Chrome talks to a local unauthenticated forwarder that adds the
    // upstream credentials (see mint/forwarder.rs for why).
    let forwarder = forwarder::spawn(forwarder::Upstream::from_proxy(&proxy)).await?;

    let mut config = StealthConfig {
        headless: args.headless,
        native_identity: true,
        proxy: Some(format!("http://{}", forwarder.addr)),
        cdp_timeout: 90,
        ..Default::default()
    };
    // Give Chrome the exit IP's timezone so the page clock matches the IP.
    config.timezone = chromint::geo::exit_timezone(Some(&proxy.url())).await;
    eprintln!("timezone: {:?}", config.timezone);

    let browser = Browser::launch_with_config(config).await?;
    let page = browser.new_page("about:blank").await?;
    let capture = RequestCapture::start(
        &page,
        CaptureOptions {
            resource_types: vec!["Document".into(), "XHR".into(), "Fetch".into()],
            max_body: 4 << 20,
            ..Default::default()
        },
    )
    .await?;

    let mut steps = Vec::new();
    for (i, url) in args.urls.iter().enumerate() {
        eprintln!("[{i}] goto {url}");
        if let Err(e) = page.goto(url).await {
            eprintln!("    goto error: {e}");
        }
        let _ = page.wait_for_network_idle(1500, args.settle * 1000).await;
        tokio::time::sleep(Duration::from_secs(args.settle / 2)).await;
        steps.push(dump(&page, &dir, &format!("step{i}")).await?);
    }

    if let Some(selector) = &args.follow {
        let href: Option<String> = page
            .evaluate(&format!(
                "(() => {{ const a = document.querySelector({}); return a ? a.href : null; }})()",
                serde_json::to_string(selector)?
            ))
            .await?;
        if let Some(href) = href {
            eprintln!("[follow] {href}");
            let _ = page.goto(&href).await;
            let _ = page.wait_for_network_idle(1500, args.settle * 1000).await;
            tokio::time::sleep(Duration::from_secs(args.settle / 2)).await;
            steps.push(dump(&page, &dir, "follow").await?);
        } else {
            eprintln!("[follow] no element matches {selector}");
        }
    }

    let exchanges = capture.stop().await;
    let exchanges: Vec<_> = exchanges
        .iter()
        .map(|x| {
            let body = x.body.as_deref().map(String::from_utf8_lossy);
            json!({
                "method": x.method, "url": x.url, "type": x.resource_type,
                "status": x.status, "mime": x.mime_type,
                "request_headers": x.request_headers, "request_body": x.request_body,
                "response_headers": x.response_headers,
                "body_len": x.body.as_ref().map(Vec::len),
                "body_head": body.map(|b| b.chars().take(600).collect::<String>()),
                "error": x.error,
            })
        })
        .collect();
    std::fs::write(dir.join("exchanges.json"), serde_json::to_string_pretty(&exchanges)?)?;
    std::fs::write(dir.join("steps.json"), serde_json::to_string_pretty(&steps)?)?;
    eprintln!("wrote {}", dir.display());
    browser.close().await?;
    Ok(())
}

async fn dump(page: &chromint::browser::Page, dir: &std::path::Path, tag: &str) -> anyhow::Result<serde_json::Value> {
    let url = page.url().await.unwrap_or_default();
    let title = page.title().await.unwrap_or_default();
    let html = page.content().await.unwrap_or_default();
    let cookies = page.cookies().await.unwrap_or_default();
    std::fs::write(dir.join(format!("{tag}.html")), &html)?;
    if let Ok(png) = page.screenshot().await {
        std::fs::write(dir.join(format!("{tag}.png")), png)?;
    }
    let ua: String = page.evaluate("navigator.userAgent").await.unwrap_or_default();
    eprintln!(
        "    -> {url} | {title} | {} bytes | {} cookies",
        html.len(),
        cookies.len()
    );
    Ok(json!({
        "tag": tag, "url": url, "title": title, "html_len": html.len(), "user_agent": ua,
        "cookies": cookies.iter().map(|c| json!({
            "name": c.name, "domain": c.domain, "value_len": c.value.len(),
            "http_only": c.http_only, "expires": c.expires,
        })).collect::<Vec<_>>(),
    }))
}
