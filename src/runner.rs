//! Runs a site operation in an [`HttpSession`], retrying on a new exit IP
//! when the failure is the kind another IP can fix (WAF block, challenge,
//! dead proxy, timeout).
//!
//! Plain sites get a fresh session per attempt. Sites that
//! [need a mint](crate::sites::Site::needs_mint) replay a session minted in
//! Chrome on its sticky IP — loaded from the [`SessionStore`] while fresh,
//! otherwise minted — and a blocked replay discards it and mints anew.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::error::{Error, Result};
use crate::http::{HttpSession, Page, SessionOptions};
use crate::mint::{LiveMinter, MintOptions, MintedSite, SessionStore};
use crate::model::{PersonProfile, PersonSummary, SearchQuery};
use crate::proxy::ProxyPool;
use crate::sites::Site;

#[derive(Debug, Clone)]
pub struct RunnerOptions {
    /// Attempts per operation, each on a fresh session/IP.
    pub attempts: usize,
    pub timeout: Duration,
    /// Pause between attempts.
    pub backoff: Duration,
}

impl Default for RunnerOptions {
    fn default() -> Self {
        Self {
            attempts: 4,
            timeout: Duration::from_secs(45),
            backoff: Duration::from_millis(500),
        }
    }
}

pub struct Runner {
    pool: ProxyPool,
    options: RunnerOptions,
    minting: Option<Minting>,
}

struct Minting {
    options: MintOptions,
    store: SessionStore,
    /// One Chrome at a time per site: concurrent operations on a site wait
    /// for its mint instead of starting their own.
    locks: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Per site, the Chrome that minted the current session, kept open on
    /// its sticky IP to renew the pass.
    live: tokio::sync::Mutex<HashMap<String, LiveMinter>>,
}

impl Runner {
    pub fn new(pool: ProxyPool, options: RunnerOptions) -> Self {
        Self {
            pool,
            options,
            minting: None,
        }
    }

    /// Enable minting for sites that need it, keeping sessions in `store`.
    pub fn with_minting(mut self, options: MintOptions, store: SessionStore) -> Self {
        self.minting = Some(Minting {
            options,
            store,
            locks: Default::default(),
            live: Default::default(),
        });
        self
    }

    pub async fn search(&self, site: &dyn Site, query: &SearchQuery) -> Result<Vec<PersonSummary>> {
        let url = site.search_url(query)?;
        if site.browser_pages() {
            return site.parse_results(&self.browse(site, &url).await?.body);
        }
        self.retry(site, &url, |mut session| async move {
            site.search(&mut session, query).await
        })
        .await
    }

    pub async fn profile(&self, site: &dyn Site, url: &str) -> Result<PersonProfile> {
        if site.browser_pages() {
            let page = self.browse(site, url).await?;
            return site.parse_profile(&page.body, page.url.as_str());
        }
        self.retry(
            site,
            url,
            |mut session| async move { site.profile(&mut session, url).await },
        )
        .await
    }

    /// Open `url` the way `site` would (gates and all) and return the page.
    pub async fn fetch(&self, site: &dyn Site, url: &str) -> Result<Page> {
        if site.browser_pages() {
            return self.browse(site, url).await;
        }
        self.retry(
            site,
            url,
            |mut session| async move { site.open(&mut session, url).await },
        )
        .await
    }

    /// Mint (or re-mint) a session for `site` now, by opening `url`;
    /// retried on a fresh sticky IP when the IP is the problem.
    pub async fn mint(&self, site: &dyn Site, url: &str) -> Result<MintedSite> {
        let minting = self.minting(site)?;
        let lock = minting.lock(site.id());
        let _guard = lock.lock().await;
        let attempts = self.options.attempts.max(1);
        for attempt in 1..=attempts {
            match self.mint_and_store(site, url, minting).await {
                Err(e) if e.is_retryable() && attempt < attempts => {
                    tracing::warn!(site = site.id(), attempt, "{e}; minting again on a new IP");
                }
                other => return other,
            }
        }
        unreachable!("the last attempt always returns")
    }

    /// Search, then open up to `limit` profiles from the results in the same
    /// session (same IP and cookies, as a person clicking through would).
    pub async fn search_with_profiles(
        &self,
        site: &dyn Site,
        query: &SearchQuery,
        limit: usize,
    ) -> Result<(Vec<PersonSummary>, Vec<Result<PersonProfile>>)> {
        if site.browser_pages() {
            let results = self.search(site, query).await?;
            let mut profiles = Vec::new();
            for r in results.iter().take(limit) {
                profiles.push(self.profile(site, &r.profile_url).await);
            }
            return Ok((results, profiles));
        }
        let url = site.search_url(query)?;
        let (results, mut profiles) = self
            .retry(site, &url, |mut session| async move {
                let results = site.search(&mut session, query).await?;
                let mut profiles = Vec::new();
                for r in results.iter().take(limit) {
                    profiles.push(site.profile(&mut session, &r.profile_url).await);
                }
                Ok((results, profiles))
            })
            .await?;
        // A profile the session lost access to (a gate, a revoked pass) gets
        // the full treatment on its own: new IP, or a new mint.
        for (profile, r) in profiles.iter_mut().zip(&results) {
            if matches!(profile, Err(e) if e.is_retryable()) {
                *profile = self.profile(site, &r.profile_url).await;
            }
        }
        Ok((results, profiles))
    }

    /// Run `op` in a session; on a retryable error, again on a new IP.
    /// `url` is the first page `op` opens (where a mint starts).
    async fn retry<T, F, Fut>(&self, site: &dyn Site, url: &str, mut op: F) -> Result<T>
    where
        F: FnMut(HttpSession) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let attempts = self.options.attempts.max(1);
        for attempt in 1..=attempts {
            let session = self.session(site, url).await;
            let outcome = match session {
                Ok(session) => op(session).await,
                Err(e) => Err(e),
            };
            match outcome {
                Err(e) if e.is_retryable() && attempt < attempts => {
                    tracing::warn!(site = site.id(), attempt, "{e}; retrying");
                    if let Some(minting) = self.minting.as_ref().filter(|_| site.needs_mint()) {
                        minting.store.remove(site.id());
                    }
                    tokio::time::sleep(self.options.backoff).await;
                }
                other => return other,
            }
        }
        unreachable!("the last attempt always returns")
    }

    /// A session for one attempt: fresh for plain sites, the stored or a
    /// newly minted one for sites that need minting.
    async fn session(&self, site: &dyn Site, url: &str) -> Result<HttpSession> {
        let options = SessionOptions {
            os: site.os(),
            proxy: self.pool.fresh(),
            timeout: self.options.timeout,
            page_interval: site.page_interval(),
            ..Default::default()
        };
        if !site.needs_mint() {
            return HttpSession::new(options);
        }
        let minting = self.minting(site)?;
        let lock = minting.lock(site.id());
        let _guard = lock.lock().await;
        let minted = match minting.store.load(site.id()) {
            Some(minted) => {
                tracing::info!(site = site.id(), "reusing minted session on its sticky IP");
                minted
            }
            None => self.mint_and_store(site, url, minting).await?,
        };
        minted.http_session(options)
    }

    /// Mint a session and store it. The site's live Chrome renews first
    /// (same sticky IP, seconds); if there is none, its IP is about to
    /// rotate, or the renewal fails, Chrome starts over on a new IP.
    async fn mint_and_store(&self, site: &dyn Site, url: &str, minting: &Minting) -> Result<MintedSite> {
        let mut live = minting.live.lock().await;
        if let Some(chrome) = live.remove(site.id()) {
            if chrome.valid_until() > SystemTime::now() + Duration::from_secs(60) {
                tracing::info!(site = site.id(), "renewing the pass in the live Chrome (same IP)");
                match chrome.mint(site, url).await {
                    Ok(minted) => {
                        minting.store.save(&minted)?;
                        live.insert(site.id().to_string(), chrome);
                        return Ok(minted);
                    }
                    Err(e) => tracing::warn!(site = site.id(), "{e}; renewal failed, moving to a new IP"),
                }
            }
            chrome.close().await;
        }

        let proxy = self
            .pool
            .fresh()
            .ok_or_else(|| Error::Mint("minting needs a proxy".into()))?;
        tracing::info!(site = site.id(), "minting a session in Chrome on a new IP");
        let chrome = LiveMinter::launch(proxy, minting.options.clone()).await?;
        match chrome.mint(site, url).await {
            Ok(minted) => {
                minting.store.save(&minted)?;
                live.insert(site.id().to_string(), chrome);
                Ok(minted)
            }
            Err(e) => {
                chrome.close().await;
                // A challenge Chrome could not pass is about this IP (the
                // escalation differs per IP): always worth a new sticky IP.
                Err(match e {
                    Error::Mint(_) => e,
                    other => Error::Mint(other.to_string()),
                })
            }
        }
    }

    /// Read `url` in the site's live Chrome (see [`Site::browser_pages`]).
    /// Chrome stays on its sticky IP while it keeps passing the site's
    /// check; a page it can't get past moves it to a new IP.
    async fn browse(&self, site: &dyn Site, url: &str) -> Result<Page> {
        let minting = self.minting(site)?;
        let lock = minting.lock(site.id());
        let _guard = lock.lock().await;
        let attempts = self.options.attempts.max(1);
        for attempt in 1..=attempts {
            let mut live = minting.live.lock().await;
            let chrome = match live.remove(site.id()) {
                Some(chrome) if chrome.valid_until() > SystemTime::now() + Duration::from_secs(60) => Ok(chrome),
                other => {
                    if let Some(old) = other {
                        old.close().await;
                    }
                    let proxy = self
                        .pool
                        .fresh()
                        .ok_or_else(|| Error::Mint("minting needs a proxy".into()))?;
                    tracing::info!(site = site.id(), "starting Chrome on a new IP");
                    LiveMinter::launch(proxy, minting.options.clone()).await
                }
            };
            let outcome = match chrome {
                Ok(chrome) => match chrome.read(site, url).await {
                    Ok(((final_url, html), _)) => {
                        live.insert(site.id().to_string(), chrome);
                        return Ok(Page {
                            status: 200,
                            url: url::Url::parse(&final_url).map_err(|_| Error::InvalidUrl(final_url.clone()))?,
                            headers: Default::default(),
                            body: html,
                            protection: None,
                        });
                    }
                    Err(e) => {
                        chrome.close().await;
                        e
                    }
                },
                Err(e) => e,
            };
            if attempt == attempts || !outcome.is_retryable() {
                return Err(outcome);
            }
            tracing::warn!(site = site.id(), attempt, "{outcome}; moving Chrome to a new IP");
        }
        unreachable!("the last attempt always returns")
    }

    /// Close the Chrome instances kept for renewing passes.
    pub async fn close(&self) {
        if let Some(minting) = &self.minting {
            for (_, chrome) in minting.live.lock().await.drain() {
                chrome.close().await;
            }
        }
    }

    fn minting(&self, site: &dyn Site) -> Result<&Minting> {
        self.minting.as_ref().ok_or_else(|| {
            Error::Unsupported(format!(
                "{} needs a session minted in Chrome; enable minting (--mint)",
                site.id()
            ))
        })
    }
}

impl Minting {
    fn lock(&self, site: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.locks.lock().unwrap().entry(site.to_string()).or_default().clone()
    }
}
