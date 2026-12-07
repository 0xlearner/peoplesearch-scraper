//! searchpeoplefree.com
//!
//! Server-rendered pages; chromint's client gets them directly (Cloudflare
//! only blocks some exit IPs).
//!
//! * search:  `/find/{first-last}[/{st}[/{city}]]`
//! * profile: `/find/{first-last}/{id}`
//!
//! The free results page lists the top matches only; it has no pagination.

mod parse;

use async_trait::async_trait;

use super::Site;
use crate::error::Result;
use crate::model::{PersonProfile, PersonSummary, SearchQuery};
use crate::util::slug;

const BASE: &str = "https://www.searchpeoplefree.com";

pub struct SearchPeopleFree;

#[async_trait]
impl Site for SearchPeopleFree {
    fn id(&self) -> &'static str {
        "searchpeoplefree"
    }

    fn base_url(&self) -> &'static str {
        BASE
    }

    fn search_url(&self, query: &SearchQuery) -> Result<String> {
        let mut url = format!("{BASE}/find/{}", slug(&query.full_name()));
        if let Some(state) = &query.state {
            url.push('/');
            url.push_str(&state.to_ascii_lowercase());
            if let Some(city) = &query.city {
                url.push('/');
                url.push_str(&slug(city));
            }
        }
        Ok(url)
    }

    fn parse_results(&self, html: &str) -> Result<Vec<PersonSummary>> {
        Ok(parse::results(html))
    }

    fn parse_profile(&self, html: &str, url: &str) -> Result<PersonProfile> {
        Ok(parse::profile(html, url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_search_urls() {
        let q = SearchQuery::new("John", "Smith").state("tx").city("Fort Worth");
        assert_eq!(
            SearchPeopleFree.search_url(&q).unwrap(),
            "https://www.searchpeoplefree.com/find/john-smith/tx/fort-worth"
        );
        assert_eq!(
            SearchPeopleFree.search_url(&SearchQuery::new("John", "Smith")).unwrap(),
            "https://www.searchpeoplefree.com/find/john-smith"
        );
    }
}
