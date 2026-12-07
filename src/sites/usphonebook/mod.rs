//! usphonebook.com
//!
//! Server-rendered pages served to chromint's client. Search pages pass on
//! virtually every IP; profile pages are challenged or blocked on some exit
//! IPs, which the runner handles by retrying on a fresh one.
//!
//! * search:  `/{first-last}[/{state-name}[/{city}]][?page=N]`
//! * profile: `/{first-last}/{id}`

mod parse;

use async_trait::async_trait;

use super::Site;
use crate::error::{Error, Result};
use crate::model::{PersonProfile, PersonSummary, SearchQuery};
use crate::util::slug;

const BASE: &str = "https://www.usphonebook.com";

pub struct UsPhonebook;

#[async_trait]
impl Site for UsPhonebook {
    fn id(&self) -> &'static str {
        "usphonebook"
    }

    fn base_url(&self) -> &'static str {
        BASE
    }

    fn search_url(&self, query: &SearchQuery) -> Result<String> {
        let mut url = format!("{BASE}/{}", slug(&query.full_name()));
        if let Some(code) = &query.state {
            let state = query
                .state_name()
                .ok_or_else(|| Error::Unsupported(format!("unknown state {code}")))?;
            url.push('/');
            url.push_str(&slug(state));
            if let Some(city) = &query.city {
                url.push('/');
                url.push_str(&slug(city));
            }
        }
        if query.page > 1 {
            url.push_str(&format!("?page={}", query.page));
        }
        Ok(url)
    }

    fn parse_results(&self, html: &str) -> Result<Vec<PersonSummary>> {
        Ok(parse::results(html, BASE))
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
        let q = SearchQuery::new("John", "Smith").state("NY").city("New York").page(2);
        assert_eq!(
            UsPhonebook.search_url(&q).unwrap(),
            "https://www.usphonebook.com/john-smith/new-york/new-york?page=2"
        );
    }
}
