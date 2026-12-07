//! One module per site. Each implements [`Site`] on its own and shares only
//! the HTTP session, model and parsing helpers; adding or removing a site
//! touches nothing but its module and the registry below.

use async_trait::async_trait;
use chromint::Os;

use crate::error::{Error, Result};
use crate::http::{HttpSession, Page, Protection};
use crate::model::{PersonProfile, PersonSummary, SearchQuery};

pub mod fastpeoplesearch;
pub mod radaris;
pub mod searchpeoplefree;
pub mod truepeoplesearch;
pub mod usphonebook;

/// A people-search site scraped over HTTP only.
#[async_trait]
pub trait Site: Send + Sync {
    /// Short identifier used on the command line (`truepeoplesearch`).
    fn id(&self) -> &'static str;

    /// `https://www.example.com`
    fn base_url(&self) -> &'static str;

    /// Which Chrome identity to present. Some sites' WAF rules treat
    /// platforms differently.
    fn os(&self) -> Os {
        Os::Windows
    }

    /// Minimum gap between page views in one session (see
    /// [`SessionOptions::page_interval`](crate::http::SessionOptions)).
    fn page_interval(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }

    /// Whether this site's data pages need a session minted in a real
    /// Chrome (challenge cookies) before plain HTTP can read them.
    fn needs_mint(&self) -> bool {
        false
    }

    /// Whether data pages must be read in the minting Chrome itself,
    /// because the site re-checks a replayed pass on the next page view.
    /// Implies [`needs_mint`](Self::needs_mint).
    fn browser_pages(&self) -> bool {
        false
    }

    /// A site-specific gate in a page that [`crate::http::detect`] doesn't
    /// know about.
    fn gate(&self, _html: &str) -> Option<Protection> {
        None
    }

    /// The results-page URL for a query.
    fn search_url(&self, query: &SearchQuery) -> Result<String>;

    /// Parse a results page.
    fn parse_results(&self, html: &str) -> Result<Vec<PersonSummary>>;

    /// Parse a person's detail page.
    fn parse_profile(&self, html: &str, url: &str) -> Result<PersonProfile>;

    /// Navigate to a page of this site: a plain navigation, failing on any
    /// protection, including this site's own [`gate`](Self::gate).
    async fn open(&self, session: &mut HttpSession, url: &str) -> Result<Page> {
        let page = session.navigate(url).await?.ensure_ok()?;
        if let Some(protection) = self.gate(&page.body) {
            return Err(Error::Blocked {
                protection,
                url: page.url.to_string(),
            });
        }
        Ok(page)
    }

    /// Run a name search: open the results page and parse it.
    async fn search(&self, session: &mut HttpSession, query: &SearchQuery) -> Result<Vec<PersonSummary>> {
        let page = self.open(session, &self.search_url(query)?).await?;
        self.parse_results(&page.body)
    }

    /// Open and parse a detail page (`url` from a search result).
    async fn profile(&self, session: &mut HttpSession, url: &str) -> Result<PersonProfile> {
        let page = self.open(session, url).await?;
        self.parse_profile(&page.body, page.url.as_str())
    }
}

/// Every site, in a stable order.
pub fn all() -> Vec<Box<dyn Site>> {
    vec![
        Box::new(searchpeoplefree::SearchPeopleFree),
        Box::new(truepeoplesearch::TruePeopleSearch),
        Box::new(fastpeoplesearch::FastPeopleSearch),
        Box::new(usphonebook::UsPhonebook),
        Box::new(radaris::Radaris),
    ]
}

/// Look a site up by id.
pub fn by_id(id: &str) -> Option<Box<dyn Site>> {
    all().into_iter().find(|s| s.id().eq_ignore_ascii_case(id))
}
