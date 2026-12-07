//! HTML / JSON-LD parsing for truepeoplesearch.com.

use std::sync::LazyLock;

use regex::Regex;
use scraper::{ElementRef, Html};
use serde::Deserialize;

use crate::error::{Error, Result};
use crate::model::{Address, PersonProfile, PersonSummary, Phone};
use crate::util::{clean, dedup, first_text, parse_address, sel, text};

const SITE: &str = "truepeoplesearch";

/// Result cards: `div.card-summary[data-detail-link]`.
pub fn results(html: &str, base: &str) -> Vec<PersonSummary> {
    let doc = Html::parse_document(html);
    doc.select(&sel("div.card-summary[data-detail-link]"))
        .filter_map(|card| result_card(card, base))
        .collect()
}

fn result_card(card: ElementRef<'_>, base: &str) -> Option<PersonSummary> {
    let profile_url = format!("{base}{}", card.value().attr("data-detail-link")?);
    let name = first_text(card, &sel(".content-header"))?;
    let mut summary = PersonSummary {
        site: SITE.into(),
        name,
        profile_url,
        ..Default::default()
    };

    for row in card.select(&sel("div.col-md-8 > div")) {
        let label = first_text(row, &sel(".content-label")).unwrap_or_default();
        let values: Vec<String> = row.select(&sel(".content-value")).map(text).collect();
        if label.is_empty() && text(row).starts_with("Age") {
            // "Age" <41> • <Bastrop, TX>
            summary.age = values.first().and_then(|a| a.parse().ok());
            summary.location = values.get(1).cloned();
        } else if label.starts_with("Used to live in") {
            summary.past_locations = truncated_list(values.first()?);
        } else if label.starts_with("Related to") {
            summary.relatives = truncated_list(values.first()?);
        }
    }
    Some(summary)
}

/// "Dallas, TX, Garland TX, Cedar Creek TX, P..." — places mix "City, ST"
/// and "City ST", and the last item may be cut off with "...".
fn truncated_list(value: &str) -> Vec<String> {
    static STATE_COMMA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r", ([A-Z]{2})(,|$)").unwrap());
    let normalized = STATE_COMMA.replace_all(value, " $1$2");
    let mut items: Vec<String> = normalized.split(',').map(clean).filter(|s| !s.is_empty()).collect();
    if items.last().is_some_and(|l| l.ends_with("...") || l.ends_with('…')) {
        items.pop();
    }
    items
}

#[derive(Deserialize)]
struct LdPage {
    #[serde(rename = "@type")]
    kind: String,
    #[serde(rename = "mainEntity")]
    main_entity: Option<LdPerson>,
}

#[derive(Deserialize)]
struct LdPerson {
    #[serde(default)]
    name: String,
    #[serde(rename = "alternateName", default)]
    alternate_name: Vec<String>,
    #[serde(default)]
    email: Vec<String>,
    address: Option<LdAddress>,
    #[serde(rename = "relatedTo", default)]
    related_to: Vec<LdName>,
    #[serde(default)]
    knows: Vec<LdName>,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
struct LdName {
    name: String,
}

#[derive(Deserialize)]
struct LdAddress {
    #[serde(rename = "streetAddress")]
    street: Option<String>,
    #[serde(rename = "addressLocality")]
    city: Option<String>,
    #[serde(rename = "addressRegion")]
    state: Option<String>,
    #[serde(rename = "postalCode")]
    zip: Option<String>,
}

/// A profile: the `ProfilePage` JSON-LD `Person`, plus phones (type, carrier)
/// and previous addresses (period) from the HTML sections.
pub fn profile(html: &str, url: &str) -> Result<PersonProfile> {
    let doc = Html::parse_document(html);
    let person = doc
        .select(&sel(r#"script[type="application/ld+json"]"#))
        .filter_map(|s| serde_json::from_str::<LdPage>(&s.text().collect::<String>()).ok())
        .find(|p| p.kind == "ProfilePage")
        .and_then(|p| p.main_entity)
        .ok_or_else(|| Error::Parse(format!("{url}: no schema.org ProfilePage on the page")))?;

    // "... is 41 years old and was born in October 1985." Either part can
    // be missing (no birth date on file, or a deceased person).
    static AGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:is|was) (\d{1,3}) years old").unwrap());
    static BORN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"born in ((?:[A-Z][a-z]+ )?\d{4})").unwrap());
    let age = AGE.captures(&person.description).and_then(|c| c[1].parse().ok());
    let birth = BORN.captures(&person.description).map(|c| c[1].to_string());

    let current_address = person.address.map(|a| {
        let tail = match (&a.state, &a.zip) {
            (Some(s), Some(z)) => Some(format!("{s} {z}")),
            (s, _) => s.clone(),
        };
        let full = [a.street.clone(), a.city.clone(), tail]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
        Address {
            street: a.street,
            city: a.city,
            state: a.state,
            zip: a.zip,
            full,
            period: None,
        }
    });

    let phones = section(&doc, "toc-phones")
        .map(|s| {
            s.select(&sel("a.dt-hd"))
                .filter_map(|a| {
                    let number = text(a);
                    let block = ElementRef::wrap(a.parent()?)?;
                    let kind = first_text(block, &sel("span.smaller"));
                    let carrier = block
                        .select(&sel(".dt-sb"))
                        .map(text)
                        .filter(|t| !t.starts_with("Last reported") && !t.starts_with("Possible Primary"))
                        .last();
                    Some(Phone { number, kind, carrier })
                })
                .collect()
        })
        .unwrap_or_default();

    let past_addresses = section(&doc, "toc-previous-addresses")
        .map(|s| {
            s.select(&sel("a.dt-hd"))
                .filter_map(|a| {
                    // "1071 E Centerville Rd #2212<br/>Garland, TX 75041"
                    let lines: Vec<String> = a.text().map(clean).filter(|t| !t.is_empty()).collect();
                    let mut address = parse_address(&lines.join(", "));
                    let block = ElementRef::wrap(a.parent()?)?;
                    address.period = block
                        .select(&sel(".dt-sb"))
                        .map(text)
                        .find(|t| t.starts_with('('))
                        .map(|t| t.trim_matches(|c| c == '(' || c == ')').to_string());
                    Some(address)
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(PersonProfile {
        site: SITE.into(),
        url: url.to_string(),
        name: clean(&person.name),
        age,
        birth,
        aliases: person.alternate_name,
        current_address,
        past_addresses,
        phones,
        emails: person.email,
        relatives: dedup(person.related_to.into_iter().map(|r| r.name)),
        associates: dedup(person.knows.into_iter().map(|r| r.name)),
    })
}

/// A section's content: the row after its `#toc-<name>` anchor row.
fn section<'a>(doc: &'a Html, anchor: &str) -> Option<ElementRef<'a>> {
    let marker = doc.select(&sel(&format!("#{anchor}"))).next()?;
    marker.next_siblings().find_map(ElementRef::wrap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_result_cards() {
        let html = r#"<div class="card card-summary" data-detail-link="/find/person/p1"><div class="row"><div class="col-md-8">
          <div class="content-header"> Jane Doe </div>
          <div><span>Age </span><span class="content-value">40 </span><span> • </span><span class="content-value">Austin, TX</span></div>
          <div class="mt-2"><span class="content-label">Used to live in </span><span class="content-value">Dallas, TX, Waco TX, Pl... </span></div>
          <div><span class="content-label">Related to </span><span class="content-value">John Doe, Mary Doe, Jef...</span></div>
        </div></div></div>"#;
        let r = results(html, "https://www.truepeoplesearch.com");
        assert_eq!(r.len(), 1);
        let p = &r[0];
        assert_eq!(p.profile_url, "https://www.truepeoplesearch.com/find/person/p1");
        assert_eq!(
            (p.name.as_str(), p.age, p.location.as_deref()),
            ("Jane Doe", Some(40), Some("Austin, TX"))
        );
        assert_eq!(p.past_locations, vec!["Dallas TX", "Waco TX"]);
        assert_eq!(p.relatives, vec!["John Doe", "Mary Doe"]);
    }

    #[test]
    fn parses_profile() {
        let html = r#"<script type="application/ld+json">{"@type":"ProfilePage","mainEntity":{"@type":"Person","name":"Jane Q Doe",
            "alternateName":["Janie Doe"],"email":["jane@example.com"],
            "address":{"streetAddress":"1 Main St","addressLocality":"Austin","addressRegion":"TX","postalCode":"78701"},
            "relatedTo":[{"name":"John Doe"}],"knows":[{"name":"Bob Roe"}],
            "description":"Jane Q Doe is 40 years old and was born in October 1986. She has resided..."}}</script>
          <div id="toc-previous-addresses" class="row"><div class="col"><hr/></div></div>
          <div class="row"><div><a href="/find/address/x" class="dt-hd">2 Oak Dr<br/>Waco, TX 76701</a>
            <div class="dt-ln"><span class="dt-sb">McLennan County</span><br/><span class="dt-sb"> (Feb 2006 - Jul 2006) </span></div></div></div>
          <div id="toc-phones" class="row"><div class="col"><hr/></div></div>
          <div class="row"><div><a href="/find/phone/1" class="dt-hd"><span>(512) 555-0100</span></a> - <span class="smaller">Wireless</span>
            <div class="dt-ln"><span class="dt-sb"><b>Possible Primary Phone</b></span><span class="dt-sb">Last reported Oct 2026</span><span class="dt-sb">AT&amp;T</span></div></div></div>"#;
        let p = profile(html, "u").unwrap();
        assert_eq!(
            (p.name.as_str(), p.age, p.birth.as_deref()),
            ("Jane Q Doe", Some(40), Some("October 1986"))
        );
        assert_eq!(p.current_address.unwrap().full, "1 Main St, Austin, TX 78701");
        assert_eq!(p.past_addresses[0].city.as_deref(), Some("Waco"));
        assert_eq!(p.past_addresses[0].period.as_deref(), Some("Feb 2006 - Jul 2006"));
        assert_eq!(p.phones[0].number, "(512) 555-0100");
        assert_eq!(
            (p.phones[0].kind.as_deref(), p.phones[0].carrier.as_deref()),
            (Some("Wireless"), Some("AT&T"))
        );
        assert_eq!(p.emails, vec!["jane@example.com"]);
        assert_eq!((p.relatives.len(), p.associates.len()), (1, 1));
    }
}
