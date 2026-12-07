//! truepeoplesearch.com
//!
//! `/results` and detail pages sit behind two layers: Cloudflare (managed
//! challenge, needs one minted `cf_clearance` in Chrome) and the site's own
//! "bf" filter (see [`gate`]), which re-checks every page view and stops
//! honouring a replayed pass unless the page's `/more/ping` telemetry beacon
//! is sent too.
//!
//! A session is minted once in chromint's Chrome (passing Cloudflare and the
//! Turnstile step), then pages are read over plain HTTP: [`open`] runs the
//! filter's proof-of-work if the gate answers and, after every content page,
//! replays the `/more/ping` beacon so the next page view in the session isn't
//! re-challenged. A visual puzzle needs a person, so it is a retryable block
//! that moves to a new IP.
//!
//! * search:  `/results?name={First Last}&citystatezip={City, ST}[&page=N]`
//! * profile: `/find/person/{id}` (schema.org `ProfilePage` JSON-LD)

pub mod gate;
mod parse;

use async_trait::async_trait;

use super::Site;
use crate::error::{Error, Result};
use crate::http::{HttpSession, Page, Protection};
use crate::model::{PersonProfile, PersonSummary, SearchQuery};

const BASE: &str = "https://www.truepeoplesearch.com";

pub struct TruePeopleSearch;

#[async_trait]
impl Site for TruePeopleSearch {
    fn id(&self) -> &'static str {
        "truepeoplesearch"
    }

    fn base_url(&self) -> &'static str {
        BASE
    }

    fn needs_mint(&self) -> bool {
        true
    }

    fn browser_pages(&self) -> bool {
        false
    }

    fn gate(&self, html: &str) -> Option<Protection> {
        gate::parse(html).map(|_| Protection::SiteGate)
    }

    /// Navigate to a page; if the site's "bf" gate answers, run its
    /// proof-of-work over HTTP. A Turnstile step needs a real browser, so it
    /// is a retryable block. After a page is real content, replay the
    /// `/more/ping` telemetry beacon so the next page view in this session is
    /// not re-challenged.
    async fn open(&self, session: &mut HttpSession, url: &str) -> Result<Page> {
        let page = self.pass(session, url).await?;
        self.beacon(session, &page).await;
        Ok(page)
    }

    fn search_url(&self, query: &SearchQuery) -> Result<String> {
        let mut url = url::Url::parse(&format!("{BASE}/results")).expect("static url");
        url.query_pairs_mut().append_pair("name", &query.full_name());
        let place = match (&query.city, &query.state) {
            (Some(c), Some(s)) => Some(format!("{c}, {s}")),
            (None, Some(s)) => Some(s.clone()),
            (Some(c), None) => Some(c.clone()),
            (None, None) => None,
        };
        if let Some(place) = place {
            url.query_pairs_mut().append_pair("citystatezip", &place);
        }
        if query.page > 1 {
            url.query_pairs_mut().append_pair("page", &query.page.to_string());
        }
        Ok(url.into())
    }

    fn parse_results(&self, html: &str) -> Result<Vec<PersonSummary>> {
        Ok(parse::results(html, BASE))
    }

    fn parse_profile(&self, html: &str, url: &str) -> Result<PersonProfile> {
        parse::profile(html, url)
    }
}

impl TruePeopleSearch {
    /// Fetch `url`, passing the site's "bf" proof-of-work gate if it answers.
    async fn pass(&self, session: &mut HttpSession, url: &str) -> Result<Page> {
        let page = session.navigate(url).await?.ensure_ok()?;
        match gate::parse(&page.body) {
            None => Ok(page),
            // Step 2 (Turnstile) needs a browser. Retryable: the runner mints
            // again on a new IP.
            Some(gate::Gate::Turnstile(_)) => Err(Error::Blocked {
                protection: Protection::SiteGate,
                url: page.url.to_string(),
            }),
            Some(gate::Gate::Pow(pow)) => {
                // The gate page beacons its own nonce before the work, exactly
                // as the page script does (the `b:0` form is the gate's, not
                // the content page's).
                if let Some(nonce) = &pow.ping_nonce {
                    let body = format!("{{\"n\":\"{nonce}\",\"b\":0}}");
                    let _ = session.fetch_post("/more/ping", "text/plain", body, &[]).await;
                }
                let n = gate::solve(&pow.salt, pow.bits);
                let page = session
                    .submit_form(
                        &pow.action,
                        &[("s", pow.state.as_str()), ("pow", &n.to_string()), ("env", "")],
                    )
                    .await?
                    .ensure_ok()?;
                // After the proof of work the site either serves the page or
                // escalates to Turnstile (which needs a browser).
                match gate::parse(&page.body) {
                    None => Ok(page),
                    _ => {
                        tracing::info!(site = self.id(), url = %page.url, "bf gate escalated to Turnstile after proof of work");
                        Err(Error::Blocked {
                            protection: Protection::SiteGate,
                            url: page.url.to_string(),
                        })
                    }
                }
            }
        }
    }

    /// Replay the content page's `/more/ping` telemetry beacon (the
    /// `{n, b, x, c}` form), binding it to the page's `__bfv` nonce, and set
    /// the `_bfl` cookie the bundle writes when a protected link is clicked
    /// (it carries the page nonce to the next navigation).
    async fn beacon(&self, session: &mut HttpSession, page: &Page) {
        let Some(bfv) = gate::parse_bfv(&page.body) else {
            tracing::debug!(site = self.id(), url = %page.url, "no __bfv on page");
            return;
        };
        tracing::debug!(site = self.id(), url = %page.url, nonce = %bfv.nonce, "beacon");
        let c = gate::beacon_checksum(&bfv.nonce, gate::SIGNAL_FIRST, gate::FLAGS_FIRST);
        let body = format!(
            "{{\"n\":\"{}\",\"b\":{},\"x\":{},\"c\":\"{}\"}}",
            bfv.nonce,
            gate::SIGNAL_FIRST,
            gate::FLAGS_FIRST,
            c
        );
        let _ = session.fetch_post("/more/ping", "text/plain", body, &[]).await;

        // `document.cookie = "_bfl=<nonce>; path=/; max-age=30; SameSite=Lax"`
        // (host-only, on the page's host).
        let host = page.url.host_str().unwrap_or(BASE).to_string();
        let set_cookie = format!("_bfl={}; path=/; max-age=30; SameSite=Lax; Secure", bfv.nonce);
        session.cookies_mut().store(&host, &set_cookie);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_search_url() {
        let q = SearchQuery::new("John", "Smith").city("Dallas").state("TX");
        assert_eq!(
            TruePeopleSearch.search_url(&q).unwrap(),
            "https://www.truepeoplesearch.com/results?name=John+Smith&citystatezip=Dallas%2C+TX"
        );
    }
}
