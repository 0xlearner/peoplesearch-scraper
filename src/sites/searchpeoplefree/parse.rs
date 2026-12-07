//! HTML parsing for searchpeoplefree.com.

use scraper::{ElementRef, Html};

use crate::model::{Address, PersonProfile, PersonSummary, Phone};
use crate::util::{all_texts, clean, decode_cf_email, first_text, parse_address, parse_age, sel, text};

const SITE: &str = "searchpeoplefree";

/// Result cards: `li > article` with an `h2 > a` linking the profile.
pub fn results(html: &str) -> Vec<PersonSummary> {
    let doc = Html::parse_document(html);
    doc.select(&sel("li article")).filter_map(result_card).collect()
}

fn result_card(card: ElementRef<'_>) -> Option<PersonSummary> {
    let link = card.select(&sel("h2 a")).next()?;
    let profile_url = link.value().attr("href")?.to_string();
    // The link holds "Name", "<span>in City, ST</span>" and an optional
    // "<span><b>also</b> Alias, Alias</span>".
    let name = clean(
        &link
            .children()
            .filter_map(|c| c.value().as_text().map(|t| t.to_string()))
            .collect::<String>(),
    );
    let spans: Vec<String> = link.select(&sel("span")).map(text).collect();
    let location = spans.iter().find_map(|s| s.strip_prefix("in ").map(str::to_string));
    let aliases = spans
        .iter()
        .find_map(|s| s.strip_prefix("also "))
        .map(|s| s.split(',').map(clean).filter(|a| !a.is_empty()).collect())
        .unwrap_or_default();

    let age = first_text(card, &sel("h3")).and_then(|t| parse_age(&t));

    // Free text after "Used to live in:" up to the next <i> label.
    let mut past_locations = Vec::new();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    let mut label: Option<String> = None;
    for node in card.children() {
        if let Some(el) = ElementRef::wrap(node) {
            match el.value().name() {
                "i" => {
                    label = Some(text(el));
                    groups.push((text(el), Vec::new()));
                }
                "a" if label.is_some() => {
                    if let Some(g) = groups.last_mut() {
                        g.1.push(text(el));
                    }
                }
                _ => {}
            }
        } else if let Some(t) = node.value().as_text() {
            if label.as_deref().is_some_and(|l| l.starts_with("Used to live")) {
                past_locations.extend(t.split(',').map(clean).filter(|s| !s.is_empty()));
            }
        }
    }
    let relatives = groups
        .iter()
        .find(|(l, _)| l.starts_with("Spouse") || l.contains("mother"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();

    Some(PersonSummary {
        site: SITE.into(),
        name,
        age,
        location,
        profile_url,
        aliases,
        past_locations,
        phones: Vec::new(),
        relatives,
    })
}

/// A profile page: `article.current-bg` plus one `article.<kind>-bg` per section.
pub fn profile(html: &str, url: &str) -> PersonProfile {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let current = doc.select(&sel("article.current-bg")).next();

    let name = current
        .and_then(|c| first_text(c, &sel("header")))
        .or_else(|| first_text(root, &sel("h1")).map(|h| h.split(" living in ").next().unwrap_or_default().to_string()))
        .unwrap_or_default();
    let (age, birth) = current
        .and_then(|c| c.select(&sel("p")).map(text).find(|t| t.starts_with("Age")))
        .map(|t| {
            let birth = t.split_once('(').map(|(_, b)| b.trim_end_matches(')').to_string());
            (parse_age(&t), birth)
        })
        .unwrap_or((None, None));
    let current_address = current
        .and_then(|c| c.select(&sel("a[href*='/address/']")).next())
        .map(|a| parse_address(&a.text().collect::<Vec<_>>().join(", ")));

    let section = |kind: &str| doc.select(&sel(&format!("article.{kind}-bg"))).next();

    let past_addresses = section("address")
        .map(|s| {
            s.select(&sel("ol li"))
                .filter_map(|li| {
                    let a = li.select(&sel("a")).next()?;
                    let mut address: Address = parse_address(&text(a));
                    address.period = first_text(li, &sel("time")).map(|t| t.trim_start_matches("- ").to_string());
                    Some(address)
                })
                .collect()
        })
        .unwrap_or_default();

    let phones = section("phone")
        .map(|s| {
            s.select(&sel("ol li"))
                .filter_map(|li| {
                    Some(Phone {
                        number: first_text(li, &sel("a"))?,
                        kind: first_text(li, &sel("i")).map(|k| k.trim_start_matches("- ").to_string()),
                        carrier: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let emails = section("email")
        .map(|s| {
            s.select(&sel("ol li a"))
                .map(email_text)
                .filter(|e| !e.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let names = |kind: &str| section(kind).map(|s| all_texts(s, &sel("ol li a"))).unwrap_or_default();

    PersonProfile {
        site: SITE.into(),
        url: url.to_string(),
        name,
        age,
        birth,
        aliases: names("alias"),
        current_address,
        past_addresses,
        phones,
        emails,
        relatives: names("family"),
        associates: names("associate"),
    }
}

/// Emails are shown partly masked (`ro***`) with the domain behind
/// Cloudflare's email obfuscation; put both halves back together.
fn email_text(a: ElementRef<'_>) -> String {
    let mut out = String::new();
    for node in a.children() {
        if let Some(t) = node.value().as_text() {
            out.push_str(t.trim());
        } else if let Some(el) = ElementRef::wrap(node) {
            match el.value().attr("data-cfemail").and_then(decode_cf_email) {
                Some(decoded) => out.push_str(&decoded),
                None => out.push_str(&text(el)),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESULTS: &str = r#"<ul><li><article>
        <h2 class="h2"><a href="https://www.searchpeoplefree.com/find/jane-doe/abc123">
            Jane Doe <span>in Austin, TX</span>
            <span class="d-block"><b class="text-aka">also</b> Jane Q Doe, Janie Doe</span></a></h2>
        <h3>Age <span>40 <i class="text-muted">(1986 or 1985)</i></span></h3>
        <i class="d-block text-muted mt-3">Used to live in:</i>
        Round Rock TX, &nbsp;Waco TX
        <i class="d-block text-muted mt-3">Spouse, partner, mother, father, sister, brother and ex-spouse/partner for Jane</i>
        <a href="/find/john-doe">John Doe</a>, <a href="/find/mary-doe">Mary Doe</a>
        <i class="d-block text-muted mt-3">Friends, family, business associates and current/previous roommates for Jane</i>
        <a href="/find/bob-roe">Bob Roe</a>
    </article></li></ul>"#;

    #[test]
    fn parses_result_cards() {
        let r = results(RESULTS);
        assert_eq!(r.len(), 1);
        let p = &r[0];
        assert_eq!(p.name, "Jane Doe");
        assert_eq!(p.location.as_deref(), Some("Austin, TX"));
        assert_eq!(p.aliases, vec!["Jane Q Doe", "Janie Doe"]);
        assert_eq!(p.age, Some(40));
        assert_eq!(p.past_locations, vec!["Round Rock TX", "Waco TX"]);
        assert_eq!(p.relatives, vec!["John Doe", "Mary Doe"]);
        assert_eq!(p.profile_url, "https://www.searchpeoplefree.com/find/jane-doe/abc123");
    }

    #[test]
    fn parses_profile_sections() {
        let html = r#"<h1>Jane Doe living in Austin, TX</h1>
        <article class="current-bg"><header>Jane Doe</header><p>Age 40 <i>(1986 or 1985)</i></p>
          <p><a href="/address/tx/austin/main-st/1">1 Main St<br/>Austin, TX 78701</a></p></article>
        <article class="address-bg"><ol><li><a href="/address/x">2 Oak RD, Waco, TX 76701</a><time>- reported in July 2006 (4 years)</time></li></ol></article>
        <article class="phone-bg"><ol><li><a href="/phone-lookup/512-555-0100">(512) 555-0100</a><i> - Wireless</i></li></ol></article>
        <article class="email-bg"><ol><li><a href="/email/x">ja***<span class="__cf_email__" data-cfemail="4202362d322f232b2e6c212d2f">[email protected]</span></a></li></ol></article>
        <article class="alias-bg"><ol><li><a>Janie Doe</a></li></ol></article>
        <article class="family-bg"><ol><li><a> John Doe </a></li></ol></article>
        <article class="associate-bg"><ol><li><a>Bob Roe</a></li></ol></article>"#;
        let p = profile(html, "u");
        assert_eq!(p.name, "Jane Doe");
        assert_eq!(p.age, Some(40));
        assert_eq!(p.birth.as_deref(), Some("1986 or 1985"));
        let cur = p.current_address.unwrap();
        assert_eq!(
            (cur.street.as_deref(), cur.city.as_deref(), cur.zip.as_deref()),
            (Some("1 Main St"), Some("Austin"), Some("78701"))
        );
        assert_eq!(
            p.past_addresses[0].period.as_deref(),
            Some("reported in July 2006 (4 years)")
        );
        assert_eq!(p.phones[0].kind.as_deref(), Some("Wireless"));
        assert_eq!(p.emails, vec!["ja***@topmail.com"]);
        assert_eq!(p.relatives, vec!["John Doe"]);
        assert_eq!(p.associates, vec!["Bob Roe"]);
        assert_eq!(p.aliases, vec!["Janie Doe"]);
    }
}
