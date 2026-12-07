//! Classify a response: real content, or which protection answered instead.

use serde::Serialize;

/// What stood in the way of a page, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protection {
    /// Cloudflare managed / JS challenge ("Just a moment...").
    CloudflareChallenge,
    /// Cloudflare WAF block ("Sorry, you have been blocked", error 1020...).
    /// Tied to the IP (or a header rule): rotate the exit IP.
    CloudflareBlock,
    /// DataDome captcha / block page.
    DataDome,
    /// A site's own human check (Turnstile form, slider, "Security Challenge").
    SiteGate,
    /// Too many requests from this IP.
    RateLimited,
}

impl std::fmt::Display for Protection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::CloudflareChallenge => "cloudflare challenge",
            Self::CloudflareBlock => "cloudflare block",
            Self::DataDome => "datadome",
            Self::SiteGate => "site human check",
            Self::RateLimited => "rate limited",
        };
        f.write_str(s)
    }
}

/// Inspect status, headers and body of a response.
pub fn detect(status: u16, headers: &chromint::http::wreq::header::HeaderMap, body: &str) -> Option<Protection> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if header("cf-mitigated").eq_ignore_ascii_case("challenge") {
        return Some(Protection::CloudflareChallenge);
    }
    if let Some(found) = detect_document(body) {
        return Some(found);
    }
    if !header("x-datadome").is_empty() && status == 403 {
        return Some(Protection::DataDome);
    }
    (status == 429).then_some(Protection::RateLimited)
}

/// Inspect a document alone (what a browser shows; no status or headers).
pub fn detect_document(html: &str) -> Option<Protection> {
    let head = &html[..floor_char_boundary(html, 12_000)];
    if head.contains("<title>Just a moment...</title>") && head.contains("challenge-platform") {
        return Some(Protection::CloudflareChallenge);
    }
    if head.contains("Attention Required! | Cloudflare") || head.contains("Sorry, you have been blocked") {
        return Some(Protection::CloudflareBlock);
    }
    if html.contains("captcha-delivery.com") {
        return Some(Protection::DataDome);
    }
    None
}

fn floor_char_boundary(s: &str, at: usize) -> usize {
    let mut i = at.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents() {
        assert_eq!(
            detect_document("<title>Just a moment...</title><script src=/cdn-cgi/challenge-platform/x>"),
            Some(Protection::CloudflareChallenge)
        );
        assert_eq!(
            detect_document("<title>Attention Required! | Cloudflare</title>"),
            Some(Protection::CloudflareBlock)
        );
        assert_eq!(
            detect_document("<script src='https://ct.captcha-delivery.com/c.js'>"),
            Some(Protection::DataDome)
        );
        assert_eq!(detect_document("<title>John Smith</title>"), None);
        assert_eq!(detect_document(&"é".repeat(7000)), None);
    }
}
