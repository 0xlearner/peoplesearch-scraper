//! fastpeoplesearch.com
//!
//! Cloudflare scores each exit IP: on some the pages load directly for
//! chromint's client, on others the whole session gets a block or a
//! "Security Challenge" page. The runner retries those on a fresh IP. The
//! homepage is challenged more often than the result pages, so searches go
//! straight to the results URL.
//!
//! * search:  `/name/{first-last}[_{city}-{st} | _{st}][/page/N]`
//! * profile: `/{first-last}_id_{id}` (carries schema.org `Person` JSON-LD)

mod parse;

use async_trait::async_trait;

use super::Site;
use crate::error::Result;
use crate::model::{PersonProfile, PersonSummary, SearchQuery};
use crate::util::slug;

const BASE: &str = "https://www.fastpeoplesearch.com";

pub struct FastPeopleSearch;

#[async_trait]
impl Site for FastPeopleSearch {
    fn id(&self) -> &'static str {
        "fastpeoplesearch"
    }

    fn base_url(&self) -> &'static str {
        BASE
    }

    fn search_url(&self, query: &SearchQuery) -> Result<String> {
        let mut url = format!("{BASE}/name/{}", slug(&query.full_name()));
        match (&query.city, &query.state) {
            (Some(city), Some(st)) => url.push_str(&format!("_{}-{}", slug(city), st.to_ascii_lowercase())),
            (None, Some(st)) => url.push_str(&format!("_{}", st.to_ascii_lowercase())),
            (Some(city), None) => url.push_str(&format!("_{}", slug(city))),
            (None, None) => {}
        }
        if query.page > 1 {
            url.push_str(&format!("/page/{}", query.page));
        }
        Ok(url)
    }

    fn parse_results(&self, html: &str) -> Result<Vec<PersonSummary>> {
        Ok(parse::results(html, BASE))
    }

    fn parse_profile(&self, html: &str, url: &str) -> Result<PersonProfile> {
        parse::profile(html, url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_search_urls() {
        let q = SearchQuery::new("John", "Smith").city("Fort Worth").state("TX").page(2);
        assert_eq!(
            FastPeopleSearch.search_url(&q).unwrap(),
            "https://www.fastpeoplesearch.com/name/john-smith_fort-worth-tx/page/2"
        );
        let q = SearchQuery::new("John", "Smith").state("al");
        assert_eq!(
            FastPeopleSearch.search_url(&q).unwrap(),
            "https://www.fastpeoplesearch.com/name/john-smith_al"
        );
    }
}
