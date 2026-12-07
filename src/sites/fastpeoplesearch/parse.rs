//! HTML / JSON-LD parsing for fastpeoplesearch.com.

use std::sync::LazyLock;

use regex::Regex;
use scraper::{ElementRef, Html};
use serde::Deserialize;

use crate::error::{Error, Result};
use crate::model::{Address, PersonProfile, PersonSummary, Phone};
use crate::util::{all_texts, clean, doc_texts, first_text, parse_address, parse_age, sel, text};

const SITE: &str = "fastpeoplesearch";

/// Result cards: `div.card > div.card-block`, with `<h4>` labelled groups.
pub fn results(html: &str, base: &str) -> Vec<PersonSummary> {
    let doc = Html::parse_document(html);
    doc.select(&sel("div.card[data-link]"))
        .filter_map(|card| result_card(card, base))
        .collect()
}

fn result_card(card: ElementRef<'_>, base: &str) -> Option<PersonSummary> {
    let profile_url = format!("{base}{}", card.value().attr("data-link")?);
    let title = card.select(&sel("h3.card-title")).next()?;
    let name = first_text(title, &sel(".larger"))?;
    // "Age 63 • Maple Valley, WA"
    let grey = first_text(title, &sel(".grey")).unwrap_or_default();
    let mut parts = grey.split('•').map(clean);
    let age = parts.next().and_then(|a| parse_age(&a));
    let location = parts.next().filter(|l| !l.is_empty());

    let mut summary = PersonSummary {
        site: SITE.into(),
        name,
        age,
        location,
        profile_url,
        ..Default::default()
    };
    for group in card.select(&sel("div.card-block > div")) {
        let Some(label) = first_text(group, &sel("h4")) else {
            continue;
        };
        match label.trim_end_matches(':') {
            "Addresses" => summary.past_locations = all_texts(group, &sel("a")),
            "Relatives" => summary.relatives = all_texts(group, &sel("a")),
            "AKA" => {
                let own: String = group
                    .children()
                    .filter_map(|n| n.value().as_text().map(|t| t.to_string()))
                    .collect();
                summary.aliases = own.split('•').map(clean).filter(|s| !s.is_empty()).collect();
            }
            _ => {}
        }
    }
    // The first address is the current one.
    if !summary.past_locations.is_empty() && summary.location.as_ref() == summary.past_locations.first() {
        summary.past_locations.remove(0);
    }
    Some(summary)
}

#[derive(Deserialize)]
struct LdPerson {
    #[serde(rename = "@type")]
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(rename = "additionalName", default)]
    additional_name: Vec<String>,
    #[serde(rename = "homeLocation")]
    home_location: Option<LdPlace>,
    #[serde(rename = "relatedTo", default)]
    related_to: Vec<LdName>,
}

#[derive(Deserialize)]
struct LdPlace {
    address: LdAddress,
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

#[derive(Deserialize)]
struct LdName {
    name: String,
}

/// The page's schema.org `Person`, plus the HTML sections JSON-LD lacks
/// (phone details, emails, previous addresses).
pub fn profile(html: &str, url: &str) -> Result<PersonProfile> {
    let doc = Html::parse_document(html);
    let person = doc
        .select(&sel(r#"script[type="application/ld+json"]"#))
        .filter_map(|s| serde_json::from_str::<LdPerson>(&s.text().collect::<String>()).ok())
        .find(|p| p.kind == "Person")
        .ok_or_else(|| Error::Parse(format!("{url}: no schema.org Person on the page")))?;

    static BORN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"is (\d{1,3}) years old, and was born in ([A-Za-z]+ of \d{4})").unwrap());
    let faq = doc_texts(&doc, &sel("#faq_section, script[type=\"application/ld+json\"]")).join(" ");
    let (age, birth) = BORN
        .captures(&faq)
        .map(|c| (c[1].parse().ok(), Some(c[2].replace(" of ", " "))))
        .unwrap_or((None, None));

    let current_address = person.home_location.map(|h| {
        let a = h.address;
        let full = [
            a.street.clone(),
            a.city.clone(),
            match (&a.state, &a.zip) {
                (Some(s), Some(z)) => Some(format!("{s} {z}")),
                (s, _) => s.clone(),
            },
        ]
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

    let phones = doc
        .select(&sel("#phone_number_section dl"))
        .filter_map(|dl| {
            let number = first_text(dl, &sel("dt a"))?;
            let dds: Vec<String> = dl.select(&sel("dd")).map(text).collect();
            let kind = dds.first().cloned();
            let carrier = dds.iter().skip(1).find(|d| !d.contains("Reported")).cloned();
            Some(Phone { number, kind, carrier })
        })
        .collect();

    let past_addresses = doc
        .select(&sel("#previous-addresses dl"))
        .filter_map(|dl| {
            let a = dl.select(&sel("dt a")).next()?;
            // "6001 Old Hickory Blvd, Unit 175<br>Hermitage TN 37076"
            let lines: Vec<String> = a.text().map(clean).filter(|s| !s.is_empty()).collect();
            let full = match lines.as_slice() {
                [street, rest] => format!("{street}, {}", city_state_zip(rest)),
                _ => lines.join(", "),
            };
            let mut address = parse_address(&full);
            address.period = dl.select(&sel("dd")).map(text).find(|d| d.starts_with("Recorded"));
            Some(address)
        })
        .collect();

    Ok(PersonProfile {
        site: SITE.into(),
        url: url.to_string(),
        name: person.name,
        age,
        birth,
        aliases: person.additional_name,
        current_address,
        past_addresses,
        phones,
        emails: doc_texts(&doc, &sel("#email_section h3")),
        relatives: crate::util::dedup(person.related_to.into_iter().map(|r| r.name)),
        associates: Vec::new(),
    })
}

/// "Hermitage TN 37076" -> "Hermitage, TN 37076"
fn city_state_zip(s: &str) -> String {
    static CSZ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*?)\s+([A-Z]{2})\s+(\d{5})$").unwrap());
    match CSZ.captures(s) {
        Some(c) => format!("{}, {} {}", &c[1], &c[2], &c[3]),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_result_cards() {
        let html = r#"<div class="card" data-link="/jane-doe_id_G1"><div class="card-block">
          <h3 class="card-title"><a href="/jane-doe_id_G1"><span class="larger">Jane Doe</span><br><span class="grey">Age 40 &bull; Austin, TX</span></a></h3>
          <div><h4>Addresses:</h4><a>Austin, TX</a> &bull; <a>Waco, TX</a></div>
          <div><h4>Relatives:</h4><a> John Doe </a></div>
          <div><h4>AKA:</h4> Jane Q Doe &bull; Janie Doe </div>
        </div></div>"#;
        let r = results(html, "https://www.fastpeoplesearch.com");
        assert_eq!(r.len(), 1);
        let p = &r[0];
        assert_eq!(
            (p.name.as_str(), p.age, p.location.as_deref()),
            ("Jane Doe", Some(40), Some("Austin, TX"))
        );
        assert_eq!(p.past_locations, vec!["Waco, TX"]);
        assert_eq!(p.relatives, vec!["John Doe"]);
        assert_eq!(p.aliases, vec!["Jane Q Doe", "Janie Doe"]);
        assert_eq!(p.profile_url, "https://www.fastpeoplesearch.com/jane-doe_id_G1");
    }

    #[test]
    fn parses_profile() {
        let html = r#"<script type="application/ld+json">{"@type":"Person","name":"Jane Q Doe","additionalName":["Janie Doe"],
            "homeLocation":{"address":{"streetAddress":"1 Main St","addressLocality":"Austin","addressRegion":"TX","postalCode":"78701"}},
            "relatedTo":[{"name":"John Doe"},{"name":"John Doe"}]}</script>
          <script type="application/ld+json">{"@type":"FAQPage","mainEntity":[{"acceptedAnswer":{"text":"Jane is 40 years old, and was born in April of 1986."}}]}</script>
          <div id="phone_number_section"><dl><dt><a>(512) 555-0100</a></dt><dd>Wireless</dd><dd>Last Reported Nov 2026</dd><dd>Verizon</dd></dl></div>
          <div id="email_section"><h3>jane@example.com</h3></div>
          <div id="previous-addresses"><dl><dt><a>2 Oak DR<br>Waco TX 76701</a></dt><dd>McLennan County</dd><dd>Recorded April 2005</dd></dl></div>"#;
        let p = profile(html, "u").unwrap();
        assert_eq!(p.name, "Jane Q Doe");
        assert_eq!((p.age, p.birth.as_deref()), (Some(40), Some("April 1986")));
        assert_eq!(p.current_address.unwrap().full, "1 Main St, Austin, TX 78701");
        assert_eq!(p.relatives, vec!["John Doe"]);
        assert_eq!(p.phones[0].carrier.as_deref(), Some("Verizon"));
        assert_eq!(p.emails, vec!["jane@example.com"]);
        let past = &p.past_addresses[0];
        assert_eq!(
            (past.city.as_deref(), past.zip.as_deref(), past.period.as_deref()),
            (Some("Waco"), Some("76701"), Some("Recorded April 2005"))
        );
    }
}
