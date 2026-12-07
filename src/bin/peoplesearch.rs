//! Command-line front end.
//!
//! ```text
//! peoplesearch sites
//! peoplesearch search usphonebook John Smith --state TX --city Dallas --profiles 2
//! peoplesearch search all John Smith --state TX
//! peoplesearch profile searchpeoplefree https://www.searchpeoplefree.com/find/john-smith/abc
//! peoplesearch parse usphonebook results saved.html
//! ```

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand, ValueEnum};
use peoplesearch_scraper::mint::{MintOptions, SessionStore};
use peoplesearch_scraper::model::SearchQuery;
use peoplesearch_scraper::proxy::ProxyPool;
use peoplesearch_scraper::runner::{Runner, RunnerOptions};
use peoplesearch_scraper::sites::{self, Site};
use serde_json::json;

#[derive(Parser, Clone)]
#[command(about = "People-search scrapers over chromint's Chrome-accurate HTTP client")]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Proxy list: `scheme://host:port:user:pass` or `scheme://user:pass@host:port` per line.
    #[arg(long, global = true, default_value = "iproyal-proxy.txt")]
    proxies: PathBuf,
    /// Country for the exit IP (IPRoyal `_country-xx`).
    #[arg(long, global = true, default_value = "us")]
    country: String,
    /// Attempts per request, each on a fresh exit IP.
    #[arg(long, global = true, default_value_t = 4)]
    attempts: usize,
    /// Per-request timeout in seconds.
    #[arg(long, global = true, default_value_t = 45)]
    timeout: u64,
    /// Mint sessions in chromint's Chrome for sites behind browser
    /// challenges, and replay them over HTTP on the same sticky IP.
    #[arg(long, global = true)]
    mint: bool,
    /// Show Chrome and wait for a person to finish challenges that need one.
    #[arg(long, global = true)]
    interactive: bool,
    /// Run the minting Chrome headless (default: headful; use xvfb-run on servers).
    #[arg(long, global = true)]
    headless: bool,
    /// Sticky-IP lifetime for minted sessions (IPRoyal `_lifetime-`).
    #[arg(long, global = true, default_value = "30m")]
    sticky: String,
    /// Seconds to wait for a challenge to pass while minting.
    #[arg(long, global = true, default_value_t = 60)]
    mint_timeout: u64,
    /// Save a screenshot here when a mint fails.
    #[arg(long, global = true)]
    mint_debug: Option<PathBuf>,
    /// Where minted sessions are kept (contains proxy credentials and cookies).
    #[arg(long, global = true, default_value = "sessions")]
    sessions: PathBuf,
}

#[derive(Subcommand, Clone)]
enum Command {
    /// List supported sites.
    Sites,
    /// Search a name on one site, or `all`.
    Search {
        site: String,
        first: String,
        last: String,
        #[arg(long)]
        city: Option<String>,
        /// Two-letter state code.
        #[arg(long)]
        state: Option<String>,
        #[arg(long, default_value_t = 1)]
        page: u32,
        /// Also open this many profiles from the results (same session).
        #[arg(long, default_value_t = 0)]
        profiles: usize,
    },
    /// Fetch and parse a profile URL.
    Profile { site: String, url: String },
    /// Fetch one page as the site would (minted session if needed) and save it.
    Fetch {
        site: String,
        url: String,
        #[arg(long)]
        save: PathBuf,
    },
    /// Mint a session in Chrome now (implies --mint) and store it for reuse.
    Mint {
        site: String,
        /// Page to open; defaults to a sample search on the site.
        url: Option<String>,
    },
    /// Parse a saved HTML file offline (no network).
    Parse { site: String, kind: Kind, file: PathBuf },
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Results,
    Profile,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "peoplesearch_scraper=info,chromint=error".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();

    match &cli.command {
        Command::Sites => {
            for site in sites::all() {
                println!("{:<18} {}", site.id(), site.base_url());
            }
        }
        Command::Parse { site, kind, file } => {
            let site = site_by_id(site)?;
            let html = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
            let out = match kind {
                Kind::Results => serde_json::to_value(site.parse_results(&html)?)?,
                Kind::Profile => serde_json::to_value(site.parse_profile(&html, &file.display().to_string())?)?,
            };
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Command::Search {
            site,
            first,
            last,
            city,
            state,
            page,
            profiles,
        } => {
            let runner = runner(&cli)?;
            let mut query = SearchQuery::new(first, last).page(*page);
            query.city = city.clone();
            query.state = state.as_ref().map(|s| s.to_ascii_uppercase());
            let targets = if site == "all" {
                sites::all()
            } else {
                vec![site_by_id(site)?]
            };

            // Sites are independent: run them concurrently.
            let tasks = targets.iter().map(|site| {
                let (runner, query) = (&runner, &query);
                async move {
                    let outcome = runner.search_with_profiles(site.as_ref(), query, *profiles).await;
                    (site.id(), outcome)
                }
            });
            let mut report = serde_json::Map::new();
            let outcomes = futures::future::join_all(tasks).await;
            runner.close().await;
            for (id, outcome) in outcomes {
                let value = match outcome {
                    Ok((results, profiles)) => json!({
                        "results": results,
                        "profiles": profiles.into_iter().map(|p| match p {
                            Ok(p) => serde_json::to_value(p).unwrap_or_default(),
                            Err(e) => json!({ "error": e.to_string() }),
                        }).collect::<Vec<_>>(),
                    }),
                    Err(e) => json!({ "error": e.to_string() }),
                };
                report.insert(id.to_string(), value);
            }
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Command::Fetch { site, url, save } => {
            let site = site_by_id(site)?;
            let runner = runner(&cli)?;
            let page = runner.fetch(site.as_ref(), url).await;
            runner.close().await;
            let page = page?;
            std::fs::write(save, &page.body)?;
            eprintln!(
                "{} {} -> {} ({} bytes)",
                page.status,
                url,
                save.display(),
                page.body.len()
            );
        }
        Command::Mint { site, url } => {
            let site = site_by_id(site)?;
            let url = match url {
                Some(u) => u.clone(),
                None => site.search_url(&SearchQuery::new("John", "Smith").city("Dallas").state("TX"))?,
            };
            let runner = runner(&Cli {
                mint: true,
                ..cli.clone()
            })?;
            let minted = runner.mint(site.as_ref(), &url).await;
            runner.close().await;
            let minted = minted?;
            let names: Vec<_> = minted.session.cookies.iter().map(|c| c.name.as_str()).collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "site": minted.site,
                    "url": minted.session.url,
                    "user_agent": minted.session.identity.user_agent(),
                    "cookies": names,
                    "valid_until": humantime_secs(minted.valid_until),
                }))?
            );
        }
        Command::Profile { site, url } => {
            let runner = runner(&cli)?;
            let profile = runner.profile(site_by_id(site)?.as_ref(), url).await;
            runner.close().await;
            let profile = profile?;
            println!("{}", serde_json::to_string_pretty(&profile)?);
        }
    }
    Ok(())
}

fn runner(cli: &Cli) -> anyhow::Result<Runner> {
    let pool = ProxyPool::load(&cli.proxies, Some(&cli.country))?;
    anyhow::ensure!(!pool.is_empty(), "no proxies in {}", cli.proxies.display());
    let runner = Runner::new(
        pool,
        RunnerOptions {
            attempts: cli.attempts,
            timeout: Duration::from_secs(cli.timeout),
            ..Default::default()
        },
    );
    if !cli.mint {
        return Ok(runner);
    }
    let options = MintOptions {
        headless: cli.headless,
        interactive: cli.interactive,
        timeout: Duration::from_secs(cli.mint_timeout),
        sticky_lifetime: cli.sticky.clone(),
        debug_dir: cli.mint_debug.clone(),
    };
    Ok(runner.with_minting(options, SessionStore::new(&cli.sessions)))
}

/// Seconds from now until `t` (negative if past).
fn humantime_secs(t: std::time::SystemTime) -> String {
    match t.duration_since(std::time::SystemTime::now()) {
        Ok(d) => format!("in {}s", d.as_secs()),
        Err(e) => format!("{}s ago", e.duration().as_secs()),
    }
}

fn site_by_id(id: &str) -> anyhow::Result<Box<dyn Site>> {
    sites::by_id(id).with_context(|| {
        let ids: Vec<_> = sites::all().iter().map(|s| s.id()).collect();
        format!("unknown site {id:?}; one of: {}", ids.join(", "))
    })
}
