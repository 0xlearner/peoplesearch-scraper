//! Mint once in a real Chrome, replay many times over HTTP.
//!
//! For sites whose data pages are behind a browser challenge (Cloudflare
//! managed challenge / Turnstile, DataDome, a site's own JS gate), a session
//! is minted with chromint's [`Minter`]: Chrome opens the page through a
//! **sticky** residential proxy and runs the challenge itself; once the page
//! is real content, the cookies and Chrome's exact identity are exported.
//!
//! The replay ([`MintedSite::http_session`]) then uses chromint's HTTP client
//! with that identity, those cookies and **the same proxy credentials** —
//! the same exit IP. Clearance cookies are bound to IP + User-Agent + TLS
//! fingerprint, and all three match, so plain HTTP requests pass until the
//! clearance or the sticky IP expires.
//!
//! In `interactive` mode Chrome is shown on the desktop and the minter waits
//! for a person to complete a challenge that needs one (a slider or a
//! checkbox); nothing here answers CAPTCHAs.

pub mod forwarder;
mod store;

use std::time::{Duration, SystemTime};

use chromint::browser::StealthConfig;
use chromint::{MintedSession, Minter, MinterOptions};
use serde::{Deserialize, Serialize};

pub use store::SessionStore;

use crate::error::{Error, Result};
use crate::http::{detect_document, HttpSession, Protection, SessionOptions};
use crate::proxy::ProxyConfig;
use crate::sites::Site;

/// How sessions are minted.
#[derive(Debug, Clone)]
pub struct MintOptions {
    /// Run Chrome headless. Challenges pass more often headful (under Xvfb
    /// on a server); interactive minting needs a visible window.
    pub headless: bool,
    /// Wait for a person to finish challenges in the visible window.
    pub interactive: bool,
    /// How long to wait for the page to become real content.
    pub timeout: Duration,
    /// Sticky-IP lifetime requested from the proxy (`30m`, `2h`); the
    /// minted session is reused at most this long.
    pub sticky_lifetime: String,
    /// Save a screenshot of the page here when a mint fails.
    pub debug_dir: Option<std::path::PathBuf>,
}

impl Default for MintOptions {
    fn default() -> Self {
        Self {
            headless: false,
            interactive: false,
            timeout: Duration::from_secs(60),
            sticky_lifetime: "30m".into(),
            debug_dir: None,
        }
    }
}

/// A minted session together with the sticky proxy it is bound to.
#[derive(Clone, Serialize, Deserialize)]
pub struct MintedSite {
    pub site: String,
    /// chromint's portable session: identity, cookies, minted_at.
    pub session: MintedSession,
    /// The exact proxy (credentials include the sticky session id). Every
    /// replay must use it unchanged.
    pub proxy: ProxyConfig,
    /// When the sticky IP expires (minted_at + proxy lifetime).
    pub valid_until: SystemTime,
}

impl std::fmt::Debug for MintedSite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MintedSite")
            .field("site", &self.site)
            .field("url", &self.session.url)
            .field("cookies", &self.session.cookies.len())
            .field("proxy", &self.proxy)
            .field("valid_until", &self.valid_until)
            .finish()
    }
}

impl MintedSite {
    /// Still usable: the sticky IP is alive and no vendor token expired.
    pub fn is_fresh(&self) -> bool {
        SystemTime::now() < self.valid_until && !self.session.expired()
    }

    /// An HTTP session that continues this browser session: same identity,
    /// cookies and exit IP (overriding those in `options`).
    pub fn http_session(&self, options: SessionOptions) -> Result<HttpSession> {
        let mut http = HttpSession::new(SessionOptions {
            identity: Some(self.session.identity.clone()),
            proxy: Some(self.proxy.clone()),
            ..options
        })?;
        for c in &self.session.cookies {
            http.cookies_mut().insert(&c.name, &c.value, &c.domain, &c.path);
        }
        Ok(http)
    }
}

/// Mint a session for `site` by opening `url` in Chrome through `proxy`
/// (made sticky for `options.sticky_lifetime`), then close Chrome.
pub async fn mint(site: &dyn Site, url: &str, proxy: ProxyConfig, options: &MintOptions) -> Result<MintedSite> {
    let live = LiveMinter::launch(proxy, options.clone()).await?;
    let minted = live.mint(site, url).await;
    live.close().await;
    minted
}

/// Chrome kept open on one sticky IP, so a pass a site stops honouring can
/// be renewed in seconds (same IP, same browser history) instead of
/// starting over on a new IP.
pub struct LiveMinter {
    minter: Minter,
    proxy: ProxyConfig,
    options: MintOptions,
    /// When the sticky IP was first used; it rotates `lifetime` after this.
    started: SystemTime,
    _forwarder: forwarder::Forwarder,
}

impl LiveMinter {
    pub async fn launch(proxy: ProxyConfig, options: MintOptions) -> Result<Self> {
        // Chrome can only authenticate to HTTP proxies, and only from the
        // main frame; a local forwarder adds the credentials for every
        // connection. The replay uses the very same credentials, hence the
        // same exit IP.
        let proxy = proxy.with_scheme("http").with_lifetime(&options.sticky_lifetime);
        let forwarder = forwarder::spawn(forwarder::Upstream::from_proxy(&proxy))
            .await
            .map_err(|e| Error::Mint(format!("proxy forwarder: {e:#}")))?;
        let browser = StealthConfig {
            headless: options.headless && !options.interactive,
            native_identity: true,
            proxy: Some(format!("http://{}", forwarder.addr)),
            cdp_timeout: 90,
            ..Default::default()
        };
        let minter = Minter::launch(MinterOptions {
            browser,
            ..Default::default()
        })
        .await
        .map_err(mint_err)?;
        Ok(Self {
            minter,
            proxy,
            options,
            started: SystemTime::now(),
            _forwarder: forwarder,
        })
    }

    /// When this sticky IP stops being safe to use (90% of its lifetime,
    /// so a replay never starts on an IP about to rotate).
    pub fn valid_until(&self) -> SystemTime {
        let lifetime = self.proxy.lifetime().unwrap_or(Duration::from_secs(5 * 60));
        self.started + lifetime.mul_f32(0.9)
    }

    /// Open `url` in a new tab, wait until it is real content and export
    /// the browser's session (all its cookies so far).
    pub async fn mint(&self, site: &dyn Site, url: &str) -> Result<MintedSite> {
        Ok(self.read(site, url).await?.1)
    }

    /// Like [`mint`](Self::mint), also returning the page Chrome loaded:
    /// `(final url, html)`. For sites that only serve pages to the browser
    /// that passed their check ([`Site::browser_pages`]).
    pub async fn read(&self, site: &dyn Site, url: &str) -> Result<((String, String), MintedSite)> {
        let options = &self.options;
        let run = self.minter.open(url, &[]).await.map_err(mint_err)?;
        let waited = wait_until_clean(site, options, || async {
            let snapshot = run.snapshot().await.map_err(mint_err)?;
            Ok((snapshot.url, snapshot.html))
        })
        .await;
        if waited.is_err() {
            save_screenshot(run.page(), site, options).await;
        }
        let page = waited?;
        let session = run.finish(site.id()).await.map_err(mint_err)?;
        let minted = MintedSite {
            site: site.id().to_string(),
            session,
            proxy: self.proxy.clone(),
            valid_until: self.valid_until(),
        };
        Ok((page, minted))
    }

    pub async fn close(self) {
        let _ = self.minter.close().await;
    }
}

/// Poll the page until it is real content; returns its URL and HTML.
async fn wait_until_clean<F, Fut>(site: &dyn Site, options: &MintOptions, mut read: F) -> Result<(String, String)>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(String, String)>>,
{
    let deadline = tokio::time::Instant::now() + options.timeout;
    let mut last = None;
    // Size of the previous clean-looking snapshot: a page counts as loaded
    // once it has a body and two polls in a row agree.
    let mut settling = None;
    loop {
        // A page mid-navigation (a challenge reloading itself) can't be read.
        let (url, html) = read().await.unwrap_or_default();
        let protection = detect_document(&html).or_else(|| site.gate(&html));
        match protection {
            None if html.len() > 1000 && html.contains("<body") => {
                if settling == Some(html.len()) {
                    tracing::info!(site = site.id(), %url, "page is clean");
                    return Ok((url, html));
                }
                settling = Some(html.len());
            }
            // A WAF block is final for this IP; waiting won't change it.
            Some(Protection::CloudflareBlock) => {
                return Err(Error::Blocked {
                    protection: Protection::CloudflareBlock,
                    url,
                })
            }
            other => {
                if other.is_some() && other != last {
                    tracing::info!(
                        site = site.id(),
                        "waiting for the page to pass {:?}{}",
                        other,
                        if options.interactive {
                            " (complete it in the Chrome window)"
                        } else {
                            ""
                        }
                    );
                    last = other;
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(Error::Blocked {
                protection: last.unwrap_or(Protection::CloudflareChallenge),
                url,
            });
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// What the page looked like when a mint gave up, for diagnosis.
async fn save_screenshot(page: &chromint::browser::Page, site: &dyn Site, options: &MintOptions) {
    let Some(dir) = &options.debug_dir else { return };
    if let Ok(png) = page.screenshot().await {
        let path = dir.join(format!("{}-mint-failed.png", site.id()));
        if std::fs::create_dir_all(dir)
            .and_then(|_| std::fs::write(&path, png))
            .is_ok()
        {
            tracing::info!(site = site.id(), "screenshot of the failed mint: {}", path.display());
        }
    }
}

fn mint_err(e: chromint::MintError) -> Error {
    Error::Mint(e.to_string())
}
