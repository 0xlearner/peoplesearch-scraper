//! A small cookie jar. chromint's client (wreq built without its `cookies`
//! feature) keeps no cookies, and a session talks to one site, so this keeps
//! name/value pairs per domain and honours `Domain`, `Path`, `Max-Age=0` and
//! past `Expires` deletion — enough for Cloudflare's `__cf_bm`, site session
//! cookies and challenge tokens.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Lower-case domain without a leading dot.
    pub domain: String,
    /// `true` when set without a `Domain` attribute (exact host only).
    pub host_only: bool,
    pub path: String,
}

#[derive(Debug, Clone, Default)]
pub struct CookieJar {
    // (domain, path, name) -> cookie
    cookies: BTreeMap<(String, String, String), Cookie>,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a `Set-Cookie` header received from `host`.
    pub fn store(&mut self, host: &str, set_cookie: &str) {
        let mut parts = set_cookie.split(';');
        let Some((name, value)) = parts.next().and_then(|nv| nv.split_once('=')) else {
            return;
        };
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let mut cookie = Cookie {
            name,
            value: value.trim().trim_matches('"').to_string(),
            domain: host.to_ascii_lowercase(),
            host_only: true,
            path: "/".to_string(),
        };
        let mut delete = false;
        for attr in parts {
            let (key, val) = attr.split_once('=').unwrap_or((attr, ""));
            let val = val.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "domain" if !val.is_empty() => {
                    cookie.domain = val.trim_start_matches('.').to_ascii_lowercase();
                    cookie.host_only = false;
                }
                "path" if val.starts_with('/') => cookie.path = val.to_string(),
                "max-age" => delete |= val.parse::<i64>().is_ok_and(|age| age <= 0),
                "expires" => delete |= expires_in_past(val),
                _ => {}
            }
        }
        let key = (cookie.domain.clone(), cookie.path.clone(), cookie.name.clone());
        if delete || cookie.value.is_empty() {
            self.cookies.remove(&key);
        } else {
            self.cookies.insert(key, cookie);
        }
    }

    /// Add a cookie as a browser reports it (`domain` with a leading dot
    /// means the domain and its subdomains).
    pub fn insert(&mut self, name: &str, value: &str, domain: &str, path: &str) {
        let cookie = Cookie {
            name: name.to_string(),
            value: value.to_string(),
            host_only: !domain.starts_with('.'),
            domain: domain.trim_start_matches('.').to_ascii_lowercase(),
            path: if path.starts_with('/') {
                path.to_string()
            } else {
                "/".to_string()
            },
        };
        self.cookies.insert(
            (cookie.domain.clone(), cookie.path.clone(), cookie.name.clone()),
            cookie,
        );
    }

    /// All cookies.
    pub fn iter(&self) -> impl Iterator<Item = &Cookie> {
        self.cookies.values()
    }

    /// Add a cookie directly (e.g. one a page's script would set).
    pub fn set(&mut self, domain: &str, name: &str, value: &str) {
        self.store(domain, &format!("{name}={value}; Domain={domain}; Path=/"));
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.cookies.values().find(|c| c.name == name).map(|c| c.value.as_str())
    }

    /// The `Cookie` header value for a request to `host` + `path`.
    pub fn header_for(&self, host: &str, path: &str) -> Option<String> {
        let host = host.to_ascii_lowercase();
        let mut matching: Vec<&Cookie> = self
            .cookies
            .values()
            .filter(|c| domain_matches(&host, c) && path.starts_with(&c.path))
            .collect();
        // RFC 6265: longer paths first.
        matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let header = matching
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ");
        (!header.is_empty()).then_some(header)
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    pub fn clear(&mut self) {
        self.cookies.clear();
    }
}

fn domain_matches(host: &str, cookie: &Cookie) -> bool {
    if cookie.host_only {
        host == cookie.domain
    } else {
        host == cookie.domain || host.ends_with(&format!(".{}", cookie.domain))
    }
}

/// Only the deletion idiom matters here (`Expires=Thu, 01 Jan 1970 ...`):
/// any year before 2000 counts as the past.
fn expires_in_past(value: &str) -> bool {
    value
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| s.len() == 4)
        .filter_map(|s| s.parse::<u32>().ok())
        .any(|year| year < 2000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_and_host_only() {
        let mut jar = CookieJar::new();
        jar.store("www.example.com", "a=1; Domain=.example.com; Path=/; Secure");
        jar.store("www.example.com", "b=2; Path=/x");
        assert_eq!(jar.header_for("api.example.com", "/").as_deref(), Some("a=1"));
        assert_eq!(jar.header_for("www.example.com", "/x/y").as_deref(), Some("b=2; a=1"));
        jar.store("www.example.com", "a=; Domain=example.com; Max-Age=0");
        assert_eq!(jar.header_for("www.example.com", "/").as_deref(), None);
    }

    #[test]
    fn expired_deletes() {
        let mut jar = CookieJar::new();
        jar.store("h.com", "s=1");
        jar.store("h.com", "s=gone; Expires=Thu, 01 Jan 1970 00:00:00 GMT");
        assert!(jar.is_empty());
    }
}
