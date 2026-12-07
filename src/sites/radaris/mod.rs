//! radaris.com
//!
//! Every path, robots.txt included, sits behind a Cloudflare managed
//! challenge, so this site runs on a minted session: chromint's Chrome passes
//! the challenge (non-interactive on the IPs tried) and the HTTP client
//! replays `cf_clearance` from the same sticky IP. One clearance covers the
//! whole domain. Cloudflare re-challenges after the site's clearance TTL
//! (enforced server-side; the cookie itself claims a year), at which point
//! the runner re-mints.
//!
//! * search:  `/p/{First}/{Last}/[?fp=N]` (name only; the state is filtered
//!   from the results here)
//! * profile: `/person/{First-Last}/{id}`, found base64-encoded in each
//!   result card's `data-elink`

mod parse;

use async_trait::async_trait;

use super::Site;
use crate::error::Result;
use crate::http::HttpSession;
use crate::model::{PersonProfile, PersonSummary, SearchQuery};

const BASE: &str = "https://radaris.com";

pub struct Radaris;

#[async_trait]
impl Site for Radaris {
    fn id(&self) -> &'static str {
        "radaris"
    }

    fn base_url(&self) -> &'static str {
        BASE
    }

    /// The pass is revoked after a quick burst of page views.
    fn page_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(6)
    }

    fn needs_mint(&self) -> bool {
        true
    }

    fn search_url(&self, query: &SearchQuery) -> Result<String> {
        let cap = |s: &str| {
            let mut c = s.trim().chars();
            c.next()
                .map(|f| {
                    f.to_uppercase()
                        .chain(c.flat_map(char::to_lowercase))
                        .collect::<String>()
                })
                .unwrap_or_default()
        };
        let mut url = format!("{BASE}/p/{}/{}/", cap(&query.first_name), cap(&query.last_name));
        if query.page > 1 {
            url.push_str(&format!("?fp={}", query.page));
        }
        Ok(url)
    }

    fn parse_results(&self, html: &str) -> Result<Vec<PersonSummary>> {
        Ok(parse::results(html))
    }

    fn parse_profile(&self, html: &str, url: &str) -> Result<PersonProfile> {
        parse::profile(html, url)
    }

    /// Name-only search on the site; narrow to the query's state (and city)
    /// using the places each result has lived in.
    async fn search(&self, session: &mut HttpSession, query: &SearchQuery) -> Result<Vec<PersonSummary>> {
        let page = self.open(session, &self.search_url(query)?).await?;
        let results = self.parse_results(&page.body)?;
        Ok(results.into_iter().filter(|r| lived_in(r, query)).collect())
    }
}

fn lived_in(person: &PersonSummary, query: &SearchQuery) -> bool {
    let places = person.location.iter().chain(&person.past_locations);
    let matches = |place: &String| {
        let state_ok = query
            .state
            .as_ref()
            .is_none_or(|st| place.ends_with(&format!(", {}", st.to_ascii_uppercase())));
        let city_ok = query
            .city
            .as_ref()
            .is_none_or(|c| place.to_lowercase().starts_with(&format!("{},", c.to_lowercase())));
        state_ok && city_ok
    };
    places.into_iter().any(matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_search_url() {
        assert_eq!(
            Radaris.search_url(&SearchQuery::new("JOHN", "smith")).unwrap(),
            "https://radaris.com/p/John/Smith/"
        );
        assert_eq!(
            Radaris.search_url(&SearchQuery::new("john", "smith").page(2)).unwrap(),
            "https://radaris.com/p/John/Smith/?fp=2"
        );
    }

    #[test]
    fn filters_by_place() {
        let p = PersonSummary {
            location: Some("Bloomington, IN".into()),
            past_locations: vec!["Fort Hood, TX".into()],
            ..Default::default()
        };
        assert!(lived_in(&p, &SearchQuery::new("a", "b").state("TX")));
        assert!(lived_in(&p, &SearchQuery::new("a", "b").state("TX").city("fort hood")));
        assert!(!lived_in(&p, &SearchQuery::new("a", "b").state("CA")));
        assert!(lived_in(&p, &SearchQuery::new("a", "b")));
    }
}
