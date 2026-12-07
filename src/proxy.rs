//! Proxy list loading for IPRoyal-style residential proxies.
//!
//! Lines look like `socks5://host:port:user:pass` (the credentials appended
//! after the port, IPRoyal's export format) or the usual
//! `scheme://user:pass@host:port`. Country targeting is part of the password
//! (`..._country-us_session-...`), so [`ProxyConfig::with_country`] injects it.

use std::path::Path;

use anyhow::{bail, Context};
use rand::seq::IndexedRandom;

/// One proxy endpoint with credentials.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProxyConfig {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}://{}:{} (auth: {})",
            self.scheme,
            self.host,
            self.port,
            self.username.is_some()
        )
    }
}

impl ProxyConfig {
    /// Parse `scheme://host:port:user:pass` or `scheme://user:pass@host:port`.
    pub fn parse(line: &str) -> anyhow::Result<Self> {
        let line = line.trim();
        let (scheme, rest) = line.split_once("://").unwrap_or(("socks5", line));
        let scheme = scheme.to_ascii_lowercase();

        let (creds, hostport, trailing_creds) = match rest.rsplit_once('@') {
            Some((creds, hostport)) => (Some(creds.to_string()), hostport.to_string(), None),
            None => {
                let mut parts = rest.splitn(4, ':');
                let host = parts.next().unwrap_or_default();
                let port = parts.next().unwrap_or_default();
                let user = parts.next();
                let pass = parts.next();
                let creds = user.zip(pass).map(|(u, p)| format!("{u}:{p}"));
                (None, format!("{host}:{port}"), creds)
            }
        };
        let creds = creds.or(trailing_creds);
        let (host, port) = hostport.rsplit_once(':').context("proxy is missing a port")?;
        let port: u16 = port.parse().with_context(|| format!("invalid proxy port {port:?}"))?;
        if host.is_empty() {
            bail!("proxy is missing a host");
        }
        let (username, password) = match creds {
            Some(c) => {
                let (u, p) = c.split_once(':').context("proxy credentials must be user:pass")?;
                (Some(u.to_string()), Some(p.to_string()))
            }
            None => (None, None),
        };
        Ok(Self {
            scheme,
            host: host.to_string(),
            port,
            username,
            password,
        })
    }

    /// Target a country (IPRoyal: `_country-xx` in the password, before any
    /// `_session-` / `_lifetime-` options). No-op if one is already set.
    pub fn with_country(mut self, country: &str) -> Self {
        if let Some(pass) = self.password.as_mut() {
            if !pass.contains("_country-") {
                let tag = format!("_country-{}", country.to_ascii_lowercase());
                match pass.find("_session-").or_else(|| pass.find("_lifetime-")) {
                    Some(at) => pass.insert_str(at, &tag),
                    None => pass.push_str(&tag),
                }
            }
        }
        self
    }

    /// Sticky-session lifetime (IPRoyal `_lifetime-<n>{m,h}`): how long the
    /// session keeps its exit IP. Minted sessions need it to outlive their
    /// reuse, because Cloudflare clearance is bound to the IP.
    pub fn with_lifetime(mut self, lifetime: &str) -> Self {
        if let Some(pass) = self.password.as_mut() {
            match pass.find("_lifetime-") {
                Some(start) => {
                    let value_start = start + "_lifetime-".len();
                    let value_end = pass[value_start..].find('_').map_or(pass.len(), |i| value_start + i);
                    pass.replace_range(value_start..value_end, lifetime);
                }
                None if pass.contains("_session-") => pass.push_str(&format!("_lifetime-{lifetime}")),
                None => {}
            }
        }
        self
    }

    /// The sticky lifetime set in the password, if any (`30m`, `2h`).
    pub fn lifetime(&self) -> Option<std::time::Duration> {
        let pass = self.password.as_deref()?;
        let value = pass.split("_lifetime-").nth(1)?.split('_').next()?;
        let (number, unit) = value.split_at(value.find(|c: char| !c.is_ascii_digit())?);
        let n: u64 = number.parse().ok()?;
        let secs = match unit {
            "s" => n,
            "m" => n * 60,
            "h" => n * 3600,
            "d" => n * 86400,
            _ => return None,
        };
        Some(std::time::Duration::from_secs(secs))
    }

    /// The same endpoint with another scheme (IPRoyal serves HTTP and SOCKS5
    /// on one port; Chrome can only authenticate to HTTP proxies).
    pub fn with_scheme(mut self, scheme: &str) -> Self {
        self.scheme = scheme.to_string();
        self
    }

    /// A new sticky session (= a new exit IP) for providers that encode it in
    /// the password as `_session-<id>` (IPRoyal). Unchanged otherwise.
    pub fn fresh_session(&self) -> Self {
        use rand::distr::{Alphanumeric, SampleString};
        let mut next = self.clone();
        if let Some(pass) = next.password.as_mut() {
            if let Some(start) = pass.find("_session-") {
                let id_start = start + "_session-".len();
                let id_end = pass[id_start..].find('_').map_or(pass.len(), |i| id_start + i);
                let id = Alphanumeric.sample_string(&mut rand::rng(), 8);
                pass.replace_range(id_start..id_end, &id);
            }
        }
        next
    }

    /// `scheme://host:port` without credentials.
    pub fn server(&self) -> String {
        format!("{}://{}:{}", self.scheme, self.host, self.port)
    }

    /// Full URL with credentials, for HTTP clients. SOCKS5 uses `socks5h` so
    /// DNS resolves at the exit (US) rather than locally.
    pub fn url(&self) -> String {
        let scheme = if self.scheme == "socks5" {
            "socks5h"
        } else {
            &self.scheme
        };
        match (&self.username, &self.password) {
            (Some(u), Some(p)) => format!("{scheme}://{}:{}@{}:{}", enc(u), enc(p), self.host, self.port),
            _ => format!("{scheme}://{}:{}", self.host, self.port),
        }
    }
}

fn enc(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// A set of proxies to rotate through.
#[derive(Debug, Clone, Default)]
pub struct ProxyPool {
    proxies: Vec<ProxyConfig>,
}

impl ProxyPool {
    /// Load one proxy per non-empty, non-`#` line, targeting `country`.
    pub fn load(path: impl AsRef<Path>, country: Option<&str>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).with_context(|| format!("reading proxy list {}", path.display()))?;
        let proxies = text
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .map(|l| {
                let p = ProxyConfig::parse(l)?;
                Ok(match country {
                    Some(c) => p.with_country(c),
                    None => p,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Self { proxies })
    }

    pub fn is_empty(&self) -> bool {
        self.proxies.is_empty()
    }

    pub fn len(&self) -> usize {
        self.proxies.len()
    }

    /// A random proxy with a brand-new sticky session: a fresh exit IP each
    /// call, not limited to the lines in the file.
    pub fn fresh(&self) -> Option<ProxyConfig> {
        self.pick().map(ProxyConfig::fresh_session)
    }

    /// A random proxy (sticky sessions differ per line).
    pub fn pick(&self) -> Option<&ProxyConfig> {
        self.proxies.choose(&mut rand::rng())
    }

    pub fn get(&self, index: usize) -> Option<&ProxyConfig> {
        self.proxies.get(index % self.proxies.len().max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iproyal_trailing_credentials() {
        let p = ProxyConfig::parse("socks5://geo.example.com:12321:user1:pw_session-abc_lifetime-5m").unwrap();
        assert_eq!(p.host, "geo.example.com");
        assert_eq!(p.port, 12321);
        assert_eq!(p.username.as_deref(), Some("user1"));
        let p = p.with_country("US");
        assert_eq!(p.password.as_deref(), Some("pw_country-us_session-abc_lifetime-5m"));
        assert!(p.url().starts_with("socks5h://user1:pw%5Fcountry"));
        let q = p.fresh_session();
        let pass = q.password.unwrap();
        assert!(pass.starts_with("pw_country-us_session-") && pass.ends_with("_lifetime-5m"));
        assert_ne!(pass, "pw_country-us_session-abc_lifetime-5m");
        let r = p.with_lifetime("30m");
        assert!(r.password.as_deref().unwrap().ends_with("_session-abc_lifetime-30m"));
        assert_eq!(r.lifetime(), Some(std::time::Duration::from_secs(1800)));
    }

    #[test]
    fn parses_userinfo_form() {
        let p = ProxyConfig::parse("http://u:p@1.2.3.4:8080").unwrap();
        assert_eq!(p.server(), "http://1.2.3.4:8080");
        assert_eq!(p.password.as_deref(), Some("p"));
        assert_eq!(p.with_country("us").password.as_deref(), Some("p_country-us"));
    }
}
