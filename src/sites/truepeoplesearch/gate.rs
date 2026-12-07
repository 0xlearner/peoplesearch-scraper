//! TruePeopleSearch's own bot filter ("One quick check").
//!
//! Step 1 is a hashcash proof of work, served as a form:
//!
//! ```html
//! <form id="bf-form" method="post" action="/more/check?r=<return path + bft token>">
//!   <input type="hidden" name="s" value="<opaque state>">
//!   <div id="bf-pow" data-s="<salt>" data-b="<bits>">
//!   <input type="hidden" name="pow"> <input type="hidden" name="env">
//! ```
//!
//! The page's worker finds the smallest `n` with `sha256(salt + "." + n)`
//! starting with `bits` zero bits, sets `env` to `"w"` only when
//! `navigator.webdriver` is true, and submits. It also beacons
//! `POST /more/ping {"n": <nonce>, "b": 0}`. All of that is plain HTTP.

use std::sync::LazyLock;

use regex::Regex;
use scraper::Html;
use sha2::{Digest, Sha256};

use crate::util::sel;

/// The gate's form, read from the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowGate {
    pub action: String,
    pub state: String,
    pub salt: String,
    pub bits: u32,
    /// Nonce for the `/more/ping` beacon, when present.
    pub ping_nonce: Option<String>,
}

/// A Turnstile step (step 2), which needs a real browser to answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnstileGate {
    pub sitekey: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    Pow(PowGate),
    Turnstile(TurnstileGate),
}

/// Whether `html` is the gate page, and which step.
pub fn parse(html: &str) -> Option<Gate> {
    if !html.contains("id=\"bf-form\"") {
        return None;
    }
    let doc = Html::parse_document(html);
    let form = doc.select(&sel("form#bf-form")).next()?;
    let action = form.value().attr("action")?.to_string();
    let state = form
        .select(&sel("input[name=s]"))
        .next()
        .and_then(|i| i.value().attr("value"))
        .unwrap_or_default()
        .to_string();

    if let Some(pow) = form.select(&sel("#bf-pow")).next() {
        static PING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"/more/ping'.*?\{n:'([^']+)'"#).unwrap());
        return Some(Gate::Pow(PowGate {
            action,
            state,
            salt: pow.value().attr("data-s")?.to_string(),
            bits: pow.value().attr("data-b")?.parse().ok()?,
            ping_nonce: PING.captures(html).map(|c| c[1].to_string()),
        }));
    }
    let sitekey = doc
        .select(&sel("[data-sitekey]"))
        .next()
        .and_then(|e| e.value().attr("data-sitekey"))
        .map(str::to_string);
    Some(Gate::Turnstile(TurnstileGate { sitekey }))
}

/// The bot-telemetry nonce and protected paths the site injects into a real
/// results/profile page as `window.__bfv = {n, l}`. The `n` is reported back
/// by the `/more/ping` beacon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bfv {
    pub nonce: String,
    pub paths: Vec<String>,
}

/// Extract `window.__bfv = {n:"...", l:["..."]}` from a content page.
pub fn parse_bfv(html: &str) -> Option<Bfv> {
    static BFV: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)__bfv\s*=\s*\{\s*n\s*:\s*"([^"]+)"\s*,\s*l\s*:\s*\[([^\]]*)\]\s*\}"#).unwrap()
    });
    let c = BFV.captures(html)?;
    Some(Bfv {
        nonce: c[1].to_string(),
        paths: c[2]
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    })
}

/// The `s(false)` signal a clean Chrome reports on its first `/more/ping`
/// (~800ms after load, before the user has interacted): only the
/// "no interaction seen yet" bit (0x200).
pub const SIGNAL_FIRST: u32 = 0x200;

/// The `x` flags of that first ping: the accumulated bot flags `E` (0 for a
/// clean browser) OR'd with the page-load marker 0x40.
pub const FLAGS_FIRST: u32 = 0x40;

/// The bot filter's telemetry checksum `L(n, b, x)` from the site's "bf"
/// bundle: FNV-1a over `n|b|x`, then a short mixing loop keyed by `n`. The
/// server binds each `/more/ping` to its page nonce with this, so a faithful
/// HTTP replay must reproduce it exactly (32-bit wrapping arithmetic).
pub fn beacon_checksum(nonce: &str, b: u32, x: u32) -> String {
    let s = format!("{nonce}|{b}|{x}");
    let mut a: u32 = 0x811c_9dc5;
    for &ch in s.as_bytes() {
        a ^= ch as u32;
        a = a.wrapping_mul(0x0100_0193);
    }
    let count = 0x61 + (a & 0x3ff);
    let n = nonce.as_bytes();
    for i in 0..count {
        a = (a ^ (a >> 15)).wrapping_mul(0x2c1b_3c6d).wrapping_add(i);
        a ^= n[(i as usize) % n.len()] as u32;
    }
    format!("{a:08x}")
}

/// Smallest `n` such that `sha256(salt + "." + n)` has `bits` leading zero bits.
pub fn solve(salt: &str, bits: u32) -> u64 {
    let prefix = Sha256::new_with_prefix(format!("{salt}."));
    let mut buf = itoa_buf();
    (0u64..)
        .find(|n| {
            let digits = fmt_u64(*n, &mut buf);
            let hash = prefix.clone().chain_update(digits).finalize();
            leading_zero_bits(&hash) >= bits
        })
        .expect("u64 range exhausted")
}

fn leading_zero_bits(hash: &[u8]) -> u32 {
    let mut zeros = 0;
    for byte in hash {
        if *byte == 0 {
            zeros += 8;
        } else {
            return zeros + byte.leading_zeros();
        }
    }
    zeros
}

fn itoa_buf() -> [u8; 20] {
    [0; 20]
}

fn fmt_u64(mut n: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    &buf[i..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pow_matches_definition() {
        let n = solve("YlL94Sr4mxSxYXry", 12);
        let hash = Sha256::digest(format!("YlL94Sr4mxSxYXry.{n}"));
        assert!(leading_zero_bits(&hash) >= 12);
        // And it's the smallest one.
        assert!((0..n).all(|m| leading_zero_bits(&Sha256::digest(format!("YlL94Sr4mxSxYXry.{m}"))) < 12));
    }

    #[test]
    fn beacon_checksum_matches_bundle() {
        // Reference values from the site's own bundle (Node Math.imul).
        assert_eq!(beacon_checksum("test", 512, 64), "b28b164e");
        assert_eq!(beacon_checksum("abc", 0, 0), "58fcfb95");
        assert_eq!(
            beacon_checksum("n16b15d8dfoDjGUsmI0WKeKsh0MMykc74JriszCsk7vg", 512, 64),
            "af9a428d"
        );
    }

    #[test]
    fn parses_bfv() {
        let html = r#"<script>window.__bfv={n:"n16b15d8dfoDjGUsmI0WKeKsh0MMykc74JriszCsk7vg",l:["/find/","/details","/results"]};</script>"#;
        let b = parse_bfv(html).unwrap();
        assert_eq!(b.nonce, "n16b15d8dfoDjGUsmI0WKeKsh0MMykc74JriszCsk7vg");
        assert_eq!(b.paths, vec!["/find/", "/details", "/results"]);
    }

    #[test]
    fn parses_pow_form() {
        let html = r#"<form id="bf-form" method="post" action="/more/check?r=%2Fx"><input type="hidden" name="s" value="ST"><div id="bf-pow" data-s="SALT" data-b="18"></div></form><script>fetch('/more/ping',{body:JSON.stringify({n:'NONCE',b:0})})</script>"#;
        let Some(Gate::Pow(g)) = parse(html) else { panic!() };
        assert_eq!(
            (g.action.as_str(), g.state.as_str(), g.salt.as_str(), g.bits),
            ("/more/check?r=%2Fx", "ST", "SALT", 18)
        );
        assert_eq!(g.ping_nonce.as_deref(), Some("NONCE"));
    }
}
