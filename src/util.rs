//! Small helpers shared by the site parsers.

use std::sync::LazyLock;

use regex::Regex;
use scraper::{ElementRef, Html, Selector};

/// Parse a CSS selector known at compile time.
pub fn sel(css: &str) -> Selector {
    Selector::parse(css).unwrap_or_else(|e| panic!("bad selector {css:?}: {e}"))
}

/// Element text with whitespace collapsed.
pub fn text(el: ElementRef<'_>) -> String {
    clean(&el.text().collect::<String>())
}

/// Collapse runs of whitespace and trim.
pub fn clean(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Text of the first match of `css` under `el`.
pub fn first_text(el: ElementRef<'_>, css: &Selector) -> Option<String> {
    el.select(css).next().map(text).filter(|s| !s.is_empty())
}

/// Texts of all matches, de-duplicated, order kept.
pub fn all_texts(el: ElementRef<'_>, css: &Selector) -> Vec<String> {
    dedup(el.select(css).map(text).filter(|s| !s.is_empty()))
}

/// Texts of all matches in a document.
pub fn doc_texts(doc: &Html, css: &Selector) -> Vec<String> {
    dedup(doc.select(css).map(text).filter(|s| !s.is_empty()))
}

pub fn dedup(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    items.into_iter().filter(|s| seen.insert(s.clone())).collect()
}

/// First integer in "Age 45", "45 years old", "(Age 45)".
pub fn parse_age(s: &str) -> Option<u32> {
    static AGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)age:?\s*(\d{1,3})|(\d{1,3})\s*(?:years|yrs)").unwrap());
    let c = AGE.captures(s)?;
    c.get(1).or(c.get(2))?.as_str().parse().ok().filter(|a| *a < 130)
}

static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(?\b(\d{3})\)?[\s.-]*(\d{3})[\s.-]*(\d{4})\b").unwrap());

/// Phone numbers in a text, formatted `(xxx) xxx-xxxx`.
pub fn find_phones(s: &str) -> Vec<String> {
    dedup(
        PHONE
            .captures_iter(s)
            .map(|c| format!("({}) {}-{}", &c[1], &c[2], &c[3])),
    )
}

static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").unwrap());

pub fn find_emails(s: &str) -> Vec<String> {
    dedup(EMAIL.find_iter(s).map(|m| m.as_str().to_lowercase()))
}

/// Split "123 Main St, Dallas, TX 75201" into parts (best effort).
pub fn parse_address(full: &str) -> crate::model::Address {
    static TAIL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:(.*?),?\s+)?([A-Za-z .'-]+),\s*([A-Z]{2})\s*(\d{5})?(?:-\d{4})?$").unwrap());
    let full = clean(full);
    let mut address = crate::model::Address {
        full: full.clone(),
        ..Default::default()
    };
    if let Some(c) = TAIL.captures(&full) {
        address.street = c
            .get(1)
            .map(|m| m.as_str().trim_end_matches(',').trim().to_string())
            .filter(|s| !s.is_empty());
        address.city = c.get(2).map(|m| m.as_str().trim().to_string());
        address.state = c.get(3).map(|m| m.as_str().to_string());
        address.zip = c.get(4).map(|m| m.as_str().to_string());
    }
    address
}

/// Decode Cloudflare's email obfuscation (`data-cfemail`): the first byte
/// is an XOR key for the rest.
pub fn decode_cf_email(hex_str: &str) -> Option<String> {
    let bytes = hex::decode(hex_str).ok()?;
    let (key, rest) = bytes.split_first()?;
    String::from_utf8(rest.iter().map(|b| b ^ key).collect()).ok()
}

/// `john smith` -> `john-smith` (lower-case, non-alphanumerics to `-`).
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for word in s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&word.to_ascii_lowercase());
    }
    out
}

const STATES: &[(&str, &str)] = &[
    ("AL", "Alabama"),
    ("AK", "Alaska"),
    ("AZ", "Arizona"),
    ("AR", "Arkansas"),
    ("CA", "California"),
    ("CO", "Colorado"),
    ("CT", "Connecticut"),
    ("DE", "Delaware"),
    ("DC", "District of Columbia"),
    ("FL", "Florida"),
    ("GA", "Georgia"),
    ("HI", "Hawaii"),
    ("ID", "Idaho"),
    ("IL", "Illinois"),
    ("IN", "Indiana"),
    ("IA", "Iowa"),
    ("KS", "Kansas"),
    ("KY", "Kentucky"),
    ("LA", "Louisiana"),
    ("ME", "Maine"),
    ("MD", "Maryland"),
    ("MA", "Massachusetts"),
    ("MI", "Michigan"),
    ("MN", "Minnesota"),
    ("MS", "Mississippi"),
    ("MO", "Missouri"),
    ("MT", "Montana"),
    ("NE", "Nebraska"),
    ("NV", "Nevada"),
    ("NH", "New Hampshire"),
    ("NJ", "New Jersey"),
    ("NM", "New Mexico"),
    ("NY", "New York"),
    ("NC", "North Carolina"),
    ("ND", "North Dakota"),
    ("OH", "Ohio"),
    ("OK", "Oklahoma"),
    ("OR", "Oregon"),
    ("PA", "Pennsylvania"),
    ("RI", "Rhode Island"),
    ("SC", "South Carolina"),
    ("SD", "South Dakota"),
    ("TN", "Tennessee"),
    ("TX", "Texas"),
    ("UT", "Utah"),
    ("VT", "Vermont"),
    ("VA", "Virginia"),
    ("WA", "Washington"),
    ("WV", "West Virginia"),
    ("WI", "Wisconsin"),
    ("WY", "Wyoming"),
];

/// `TX` -> `Texas`.
pub fn state_name(code: &str) -> Option<&'static str> {
    STATES
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code))
        .map(|(_, n)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(slug("John  O'Neil"), "john-o-neil");
        assert_eq!(parse_age("Age 45"), Some(45));
        assert_eq!(
            find_phones("call (214) 555-0101 or 972.555.0102"),
            vec!["(214) 555-0101", "(972) 555-0102"]
        );
        let a = parse_address("123 Main St, Dallas, TX 75201");
        assert_eq!(a.street.as_deref(), Some("123 Main St"));
        assert_eq!(a.city.as_deref(), Some("Dallas"));
        assert_eq!(a.zip.as_deref(), Some("75201"));
        assert_eq!(state_name("tx"), Some("Texas"));
        assert_eq!(decode_cf_email("42022d3d").as_deref(), Some("@o\x7f"));
    }
}
