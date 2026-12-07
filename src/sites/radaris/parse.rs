//! HTML / JSON-LD parsing for radaris.com.

use std::sync::LazyLock;

use base64::Engine as _;
use regex::Regex;
use scraper::{ElementRef, Html};
use serde::Deserialize;

use crate::error::{Error, Result};
use crate::model::{Address, PersonProfile, PersonSummary, Phone};
use crate::util::{clean, dedup, first_text, parse_address, parse_age, sel, text};

const SITE: &str = "radaris";

/// Result cards: `div.card.teaser-card`. The profile link is not an `href`
/// but base64 in `data-elink` (opened by script on click).
pub fn results(html: &str) -> Vec<PersonSummary> {
    let doc = Html::parse_document(html);
    doc.select(&sel("div.card.teaser-card"))
        .filter_map(result_card)
        .collect()
}

fn result_card(card: ElementRef<'_>) -> Option<PersonSummary> {
    let title = card.select(&sel(".card-title")).next()?;
    let profile_url = decode_elink(title.value().attr("data-elink")?)?;
    let mut summary = PersonSummary {
        site: SITE.into(),
        name: text(title),
        age: first_text(card, &sel(".age-wr")).and_then(|a| parse_age(&a)),
        location: first_text(card, &sel(".res-in .many-links-item")),
        profile_url,
        ..Default::default()
    };
    for group in card.select(&sel("dl.teaser-card-item")) {
        let label = first_text(group, &sel("dt")).unwrap_or_default().to_lowercase();
        // Relatives show as "Name, 68": keep the name.
        let values: Vec<String> = group
            .select(&sel("dd"))
            .map(|d| text(d).split(',').next().unwrap_or_default().trim().to_string())
            .collect();
        let values = dedup(values.into_iter().filter(|v| !v.is_empty()));
        match label.as_str() {
            "also known as" => summary.aliases = values,
            "related to" => summary.relatives = values,
            "has lived in" => {
                // dd values here are "City, ST": re-read them whole.
                let places = dedup(group.select(&sel("dd")).map(text).filter(|v| !v.is_empty()));
                summary.past_locations = places
                    .into_iter()
                    .filter(|p| Some(p) != summary.location.as_ref())
                    .collect();
            }
            _ => {}
        }
    }
    Some(summary)
}

fn decode_elink(value: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(value).ok()?;
    String::from_utf8(bytes).ok().filter(|u| u.starts_with("http"))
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
    #[serde(rename = "relatedTo", default)]
    related_to: Vec<LdName>,
    address: Option<LdAddress>,
    #[serde(rename = "birthDate")]
    birth_date: Option<String>,
    #[serde(rename = "contactPoint", default)]
    contact_point: Vec<LdContact>,
}

#[derive(Deserialize)]
struct LdName {
    name: String,
}

#[derive(Deserialize)]
struct LdContact {
    telephone: Option<String>,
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

/// A profile: the `WebPage` JSON-LD's `Person`, previous addresses from
/// `div.prev-addr-card`, age from the FAQ / title.
pub fn profile(html: &str, url: &str) -> Result<PersonProfile> {
    let doc = Html::parse_document(html);
    let person = doc
        .select(&sel(r#"script[type="application/ld+json"]"#))
        .filter_map(|s| serde_json::from_str::<LdPage>(&s.text().collect::<String>()).ok())
        .find(|p| p.kind == "WebPage" && p.main_entity.is_some())
        .and_then(|p| p.main_entity)
        .ok_or_else(|| Error::Parse(format!("{url}: no schema.org Person on the page")))?;

    static AGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"is (\d{1,3}) years old").unwrap());
    let age = AGE
        .captures(html)
        .and_then(|c| c[1].parse().ok())
        .or_else(|| first_text(doc.root_element(), &sel("title")).and_then(|t| parse_age(&t)));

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

    let past_addresses = doc
        .select(&sel("div.prev-addr-card"))
        .filter(|card| card.select(&sel(".prev-addr-badge")).next().is_none())
        .filter_map(|card| {
            let parts: Vec<String> = card.select(&sel(".prev-addr-part")).map(text).collect();
            // [street, "City, ST zip", "County"]
            let street = parts.first()?;
            let city_line = parts.get(1)?;
            Some(parse_address(&format!("{street}, {city_line}")))
        })
        .collect();

    Ok(PersonProfile {
        site: SITE.into(),
        url: url.to_string(),
        name: clean(&person.name),
        age,
        birth: person.birth_date,
        aliases: person.alternate_name,
        current_address,
        past_addresses,
        phones: dedup(person.contact_point.into_iter().filter_map(|c| c.telephone))
            .into_iter()
            .map(|number| Phone {
                number,
                kind: None,
                carrier: None,
            })
            .collect(),
        emails: Vec::new(),
        relatives: dedup(person.related_to.into_iter().map(|r| r.name)),
        associates: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_teaser_cards() {
        let link = base64::engine::general_purpose::STANDARD.encode("https://radaris.com/person/Jane-Doe/ABC");
        let html = format!(
            r#"<div class="card teaser-card"><span data-elink="{link}" class="card-title">Jane Doe</span>
            <div class="age-wr age">Age 40 <span>/ 1986</span></div>
            <p class="res-in"><span class="many-links-item">Austin, TX</span></p>
            <dl class="teaser-card-item"><dt>also known as</dt><dd><span>Jane Q Doe</span></dd></dl>
            <dl class="teaser-card-item"><dt>related to</dt><dd><a>John Doe, 68</a></dd><dd><span>Mary Doe</span></dd></dl>
            <dl class="teaser-card-item"><dt>has lived in</dt><dd>Austin, TX</dd><dd>Waco, TX</dd></dl></div>"#
        );
        let r = results(&html);
        assert_eq!(r.len(), 1);
        let p = &r[0];
        assert_eq!(p.profile_url, "https://radaris.com/person/Jane-Doe/ABC");
        assert_eq!(
            (p.name.as_str(), p.age, p.location.as_deref()),
            ("Jane Doe", Some(40), Some("Austin, TX"))
        );
        assert_eq!(p.aliases, vec!["Jane Q Doe"]);
        assert_eq!(p.relatives, vec!["John Doe", "Mary Doe"]);
        assert_eq!(p.past_locations, vec!["Waco, TX"]);
    }

    #[test]
    fn parses_profile() {
        let html = r#"<title>Jane Doe - Austin, TX: age 40 | Radaris</title>
          <script type="application/ld+json">{"@type":"WebPage","mainEntity":{"@type":"Person","name":"Jane Doe",
            "alternateName":["Jane Q Doe"],"relatedTo":[{"name":"John Doe"}],"birthDate":"1986",
            "address":{"streetAddress":"1 Main St","addressLocality":"Austin","addressRegion":"TX","postalCode":"78701"},
            "contactPoint":[{"telephone":"(512) 555-0100"},{"telephone":"(512) 555-0100"}]}}</script>
          <div class="prev-addr-card"><span class="prev-addr-part">1 Main St</span><span class="prev-addr-part">Austin, TX 78701</span><div class="prev-addr-badge">Current</div></div>
          <div class="prev-addr-card"><span class="prev-addr-part">2 Oak Dr</span><span class="prev-addr-part">Waco, TX 76701</span><span class="prev-addr-part">McLennan County</span></div>"#;
        let p = profile(html, "u").unwrap();
        assert_eq!(
            (p.name.as_str(), p.age, p.birth.as_deref()),
            ("Jane Doe", Some(40), Some("1986"))
        );
        assert_eq!(p.current_address.unwrap().full, "1 Main St, Austin, TX 78701");
        assert_eq!(p.past_addresses.len(), 1);
        assert_eq!(p.past_addresses[0].city.as_deref(), Some("Waco"));
        assert_eq!(p.phones.len(), 1);
        assert_eq!(p.relatives, vec!["John Doe"]);
    }
}
