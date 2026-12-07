//! HTML parsing for usphonebook.com.

use scraper::{ElementRef, Html};

use crate::model::{Address, PersonProfile, PersonSummary, Phone};
use crate::util::{all_texts, clean, decode_cf_email, first_text, parse_address, parse_age, sel, text};

const SITE: &str = "usphonebook";

/// Result cards: `div.success-wrapper-block` (schema.org Person).
pub fn results(html: &str, base: &str) -> Vec<PersonSummary> {
    let doc = Html::parse_document(html);
    doc.select(&sel("div.success-wrapper-block"))
        .filter_map(|card| result_card(card, base))
        .collect()
}

fn result_card(card: ElementRef<'_>, base: &str) -> Option<PersonSummary> {
    let profile_url = card.value().attr("itemid").map(str::to_string).or_else(|| {
        card.select(&sel("a.ls_contacts-btn"))
            .next()?
            .value()
            .attr("href")
            .map(|h| format!("{base}{h}"))
    })?;
    let heading = first_text(card, &sel("h3"))?;
    let name = first_text(card, &sel("h3 [itemprop=name]"))
        .unwrap_or_else(|| heading.split(',').next().unwrap_or_default().to_string());

    let mut location = None;
    let mut past_locations = Vec::new();
    let mut relatives = Vec::new();
    for info in card.select(&sel("div.ls_success-content-extra-info")) {
        let label = text(info);
        if label.starts_with("Lives in") {
            location = first_text(info, &sel("[itemprop=address]"));
        } else if label.starts_with("Prior addresses") {
            past_locations = all_texts(info, &sel("[itemprop=address]"));
        } else if label.starts_with("Relatives") {
            relatives = all_texts(info, &sel("a [itemprop=name]"));
        }
    }

    Some(PersonSummary {
        site: SITE.into(),
        name,
        age: parse_age(&heading),
        location,
        profile_url,
        past_locations,
        relatives,
        ..Default::default()
    })
}

/// Profile: `div.ls_contacts__title` headings (`<h3>`), each followed by its
/// content element.
pub fn profile(html: &str, url: &str) -> PersonProfile {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let mut p = PersonProfile {
        site: SITE.into(),
        url: url.to_string(),
        ..Default::default()
    };

    p.name = first_text(root, &sel("h1 [itemprop=name]")).unwrap_or_default();
    if let Some(age_line) = first_text(root, &sel("p.ls_contacts__age")) {
        p.age = parse_age(&age_line);
        p.birth = age_line
            .split_once(',')
            .map(|(_, b)| b.trim().to_string())
            .filter(|b| !b.is_empty());
    }
    if let Some(aka) = first_text(root, &sel("p.ls_contacts__sub")) {
        p.aliases = aka
            .trim_start_matches("Also known as:")
            .trim_end_matches('.')
            .split(',')
            .map(clean)
            .filter(|s| !s.is_empty())
            .collect();
    }

    let relative_selector = sel("div.section-relative");
    let mut relative_sections = doc.select(&relative_selector);
    p.relatives = relative_sections
        .next()
        .map(|s| all_texts(s, &sel("[itemprop=name]")))
        .unwrap_or_default();
    p.associates = relative_sections
        .next()
        .map(|s| all_texts(s, &sel("[itemprop=name]")))
        .unwrap_or_default();

    for title in doc.select(&sel("div.ls_contacts__title")) {
        let Some(label) = first_text(title, &sel("h3")) else {
            continue;
        };
        let Some(content) = next_element(title) else { continue };
        match label.as_str() {
            "Current Address" => p.current_address = content_address(content),
            "Previous Addresses" => {
                p.past_addresses = content.select(&sel("li > a")).filter_map(|a| address_link(a)).collect()
            }
            "Current Phone Number" => {
                let current: Vec<Phone> = content
                    .select(&sel("p.ls_contacts__text"))
                    .filter_map(phone_block)
                    .collect();
                p.phones.splice(0..0, current);
            }
            "Previous Phone Numbers" => p.phones.extend(content.select(&sel("li")).filter_map(phone_block)),
            "Email Address" => {
                p.emails = content
                    .select(&sel("[data-cfemail]"))
                    .filter_map(|e| e.value().attr("data-cfemail").and_then(decode_cf_email))
                    .collect()
            }
            _ => {}
        }
    }
    p
}

fn next_element(el: ElementRef<'_>) -> Option<ElementRef<'_>> {
    el.next_siblings().find_map(ElementRef::wrap)
}

/// `<a><p>street, city, ST zip<br><span class="minor-lapse">(period)</span></p></a>`
fn content_address(content: ElementRef<'_>) -> Option<Address> {
    let block = if content.value().name() == "a" {
        content
    } else {
        content.select(&sel("a")).next()?
    };
    address_link(block)
}

fn address_link(a: ElementRef<'_>) -> Option<Address> {
    let period = first_text(a, &sel(".minor-lapse"));
    let full: String = a
        .descendants()
        .filter_map(|n| n.value().as_text().map(|t| t.to_string()))
        .collect::<Vec<_>>()
        .join(" ");
    let full = clean(&match &period {
        Some(p) => full.replace(p.as_str(), ""),
        None => full,
    });
    if full.is_empty() {
        return None;
    }
    let mut address = parse_address(&full);
    address.period = period.map(|p| p.trim_matches(|c| c == '(' || c == ')').to_string());
    Some(address)
}

/// A phone block: the number link, then `<span>`s for line type, carrier and
/// "Last Report ...".
fn phone_block(el: ElementRef<'_>) -> Option<Phone> {
    let number = first_text(el, &sel("a"))?;
    let spans: Vec<String> = el
        .select(&sel("span"))
        .filter(|s| s.value().attr("itemprop").is_none())
        .map(text)
        .filter(|s| !s.is_empty() && !s.starts_with("Last Report"))
        .collect();
    Some(Phone {
        number,
        kind: spans.first().cloned(),
        carrier: spans.get(1).cloned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_result_cards() {
        let html = r#"<div class="success-wrapper-block" itemid="https://www.usphonebook.com/jane-doe/U123">
          <h3 class="ls_number-text"><span itemprop="name">Jane Q Doe</span>, Age 40</h3>
          <div class="ls_success-content-extra-info">Lives in: <span itemprop="address">Austin, TX</span></div>
          <div class="ls_success-content-extra-info">Prior addresses: <span><span itemprop="address">Waco, TX</span>, </span><span><span itemprop="address">Plano, TX</span></span></div>
          <div class="ls_success-content-extra-info">Relatives: <a href="/john-doe/U9"><span itemprop="name">John Doe</span>, </a></div>
          <a href="/jane-doe/U123" class="ls_contacts-btn">VIEW</a></div>"#;
        let r = results(html, "https://www.usphonebook.com");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].name, "Jane Q Doe");
        assert_eq!(r[0].age, Some(40));
        assert_eq!(r[0].location.as_deref(), Some("Austin, TX"));
        assert_eq!(r[0].past_locations, vec!["Waco, TX", "Plano, TX"]);
        assert_eq!(r[0].relatives, vec!["John Doe"]);
        assert_eq!(r[0].profile_url, "https://www.usphonebook.com/jane-doe/U123");
    }

    #[test]
    fn parses_profile() {
        let html = r#"<h1><span itemprop="name" class="header-name">Jane Doe</span><span>, 40, Austin, TX</span></h1>
          <p class="ls_contacts__sub">Also known as: Jane Q Doe, Janie Doe.</p>
          <p class="ls_contacts__age">40 years old, April 1986 </p>
          <div class="ls_contacts__title"><h3>Current Address</h3>:</div>
          <a href="/address/x"><p class="ls_contacts__text">1 Main St, Austin, TX 78701-1234<br><span class="minor-lapse">(Aug 1993 - Nov 2026)</span></p></a>
          <div class="ls_contacts__title"><h3>Current Phone Number</h3>:</div>
          <div><p class="ls_contacts__text"><a href="/512-555-0100"><span itemprop="telephone">(512) 555-0100</span></a><br>
            <span class="phone-sub-category">Wireless</span><br><span>Verizon</span><br><span>Last Report November 2026</span></p></div>
          <div class="ls_contacts__title"><h3>Email Address</h3>:</div>
          <ul><li><a><span class="__cf_email__" data-cfemail="4202362d322f232b2e6c212d2f">x</span></a></li></ul>
          <div class="ls_contacts__title"><h3>Previous Addresses</h3>:</div>
          <ul><li><a href="/address/y">2 Oak DR, Waco, TX 76701 <span class="minor-lapse">(Mar 2005 - Aug 2011)</span></a></li></ul>
          <div class="ls_contacts__title"><h3>Previous Phone Numbers</h3>:</div>
          <ul><li><a itemprop="telephone" href="/254-555-0101">(254) 555-0101</a><br><span>Landline</span><br><span>AT&amp;T</span></li></ul>
          <div class="ls_contacts__title"><h3>Relatives</h3></div>
          <div class="section-relative"><div><a><span itemprop="name">John Doe</span></a></div></div>
          <div class="ls_contacts__title"><h3>Associates</h3></div>
          <div class="section-relative"><div><a><span itemprop="name">Bob Roe</span></a></div></div>"#;
        let p = profile(html, "u");
        assert_eq!(p.name, "Jane Doe");
        assert_eq!((p.age, p.birth.as_deref()), (Some(40), Some("April 1986")));
        assert_eq!(p.aliases, vec!["Jane Q Doe", "Janie Doe"]);
        let cur = p.current_address.unwrap();
        assert_eq!(cur.full, "1 Main St, Austin, TX 78701-1234");
        assert_eq!(cur.zip.as_deref(), Some("78701"));
        assert_eq!(cur.period.as_deref(), Some("Aug 1993 - Nov 2026"));
        assert_eq!(p.past_addresses[0].city.as_deref(), Some("Waco"));
        assert_eq!(p.phones.len(), 2);
        assert_eq!(
            (p.phones[0].kind.as_deref(), p.phones[0].carrier.as_deref()),
            (Some("Wireless"), Some("Verizon"))
        );
        assert_eq!(p.phones[1].number, "(254) 555-0101");
        assert_eq!(p.relatives, vec!["John Doe"]);
        assert_eq!(p.associates, vec!["Bob Roe"]);
        assert_eq!(p.emails.len(), 1);
    }
}
