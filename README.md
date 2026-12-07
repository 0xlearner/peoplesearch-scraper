# peoplesearch-scraper

People-search scrapers in Rust built on [chromint](https://gitlab.com/0xlearner-group/chromint)'s
HTTP client. The client presents Chrome's TLS ClientHello, HTTP/2 preface and header order, so
requests look like Chrome without running a browser.

Sites behind a browser challenge use **mint and replay**:

1. chromint's Chrome opens the page once through a **sticky** proxy IP and passes the challenge
   natively. Nothing here solves CAPTCHAs.
2. The cookies and Chrome's exact identity (UA, TLS, H2) are saved to `sessions/<site>.json`.
3. The HTTP client replays them **on the same sticky IP**. Clearance cookies are bound to
   IP + UA + TLS, and all three match.

A replay that gets challenged throws the session away and mints again on a new IP.

TruePeopleSearch is the exception: its "bf" filter re-checks on the next page view unless the
page's `/more/ping` telemetry beacon is replayed too (see below). It mints in Chrome (Cloudflare
+ the Turnstile step), then pages are read over HTTP with the beacon replayed after each one
(`src/sites/truepeoplesearch`).

## Status (2026-12-06, US residential exits)

| Site | How | Search | Profile | Notes |
|---|---|---|---|---|
| searchpeoplefree.com | pure HTTP | yes | yes | Cloudflare challenges/blocks some exit IPs; retried on a new IP |
| usphonebook.com | pure HTTP | yes | yes | Profiles challenged/blocked on some IPs; retried |
| fastpeoplesearch.com | pure HTTP | yes | yes | Whole sessions challenged on some IPs; retried |
| radaris.com | mint + replay | yes | yes | Cloudflare managed challenge passes non-interactively in ~20s. One mint served a search plus 3 profiles over HTTP |
| truepeoplesearch.com | mint + replay | yes | yes | Site's own "bf" filter: hashcash proof-of-work then Turnstile (minted in Chrome), and a `/more/ping` telemetry beacon replayed over HTTP on each page view. The pass cookie (`_bfp`) lasts ~20s, so a mint serves a few page views before it is re-minted on a new IP |

`--interactive` shows Chrome on the desktop and waits for a person to finish the check. The
resulting session is replayed over HTTP like any other.

### Recon notes

* **Proxies:** the IPRoyal lines exit from random countries unless the password carries
  `_country-us`. `ProxyConfig::with_country` adds it. A new `_session-<id>` gives a new sticky
  IP, and `ProxyPool::fresh()` mints one per session, so retries aren't limited to the lines
  in the file.
* **Chrome and proxies:** Chrome can't authenticate to SOCKS5 proxies, and CDP proxy auth
  doesn't reach the out-of-process Turnstile iframe. Minting and `recon` therefore run Chrome
  through a local unauthenticated CONNECT forwarder (`src/mint/forwarder.rs`). The forwarder
  adds the credentials and speaks HTTP CONNECT to IPRoyal, which serves HTTP and SOCKS5 on the
  same port. The same credentials give the same exit IP over either protocol, so the SOCKS5
  replay continues the browser's IP.
* **Sticky lifetime:** `--sticky 30m` sets `_lifetime-30m` on the minted proxy. Sessions are
  reused for 90% of that, then minted again. Clearance cookies claim a one-year expiry, but the
  sites re-challenge much sooner.
* **Duplicate backends:** usphonebook and fastpeoplesearch share a backend (same person IDs and
  data).
* **SearchPeopleFree** and **USPhoneBook** obfuscate emails with Cloudflare's `data-cfemail`.
  It is a single-byte XOR, decoded in `util::decode_cf_email`.
* **FastPeopleSearch** profiles carry a schema.org `Person` JSON-LD block. The parser reads
  identity, aliases, relatives and address from it, and phones, emails and past addresses from
  the HTML.
* **TruePeopleSearch gate** (`src/sites/truepeoplesearch/gate.rs`): a hidden form
  (`s`, `pow`, `env`) posted to `/more/check`. Step 1 is hashcash: the smallest `n` with
  `sha256(salt + "." + n)` having `data-b` (18) leading zero bits; `env` is `"w"` only when
  `navigator.webdriver` is set. The gate page first beacons `POST /more/ping` with
  `{"n": <gate nonce>, "b": 0}`. Step 2 is Cloudflare Turnstile (`data-sitekey`, a `robots`
  field) or a "tap the shapes that move faster" puzzle; both need Chrome. `gate.rs` parses the
  form and solves step 1 over HTTP (the solver is used), then returns a retryable block when
  step 2 (Turnstile) answers.
* **TPS bot-telemetry beacon**: every content page injects `window.__bfv = {n, l}` (a per-page
  nonce plus protected path prefixes). The site's "bf" bundle sends `POST /more/ping` with
  `{"n": <nonce>, "b": <signal>, "x": <flags>, "c": <checksum>}` (`Content-Type: text/plain`),
  where `c = L(n, b, x)` is an FNV-1a-derived checksum over `n|b|x`, and sets a `_bfl` cookie to
  the nonce on a protected-link click. `gate::beacon_checksum` reproduces `L`, and
  `Site::open` replays the beacon plus the `_bfl` cookie after each content page so the next
  view isn't re-challenged. The pass cookie `_bfp` is short-lived (~20s), so a minted session
  serves a couple of page views before the runner mints again.
* **Radaris** search is name-only (`/p/First/Last/`). `--state`/`--city` filter the results by
  where each person has lived. Profile links are base64 in `data-elink`. Profiles carry a
  schema.org `Person` (aliases, relatives, address, phones).

## Layout

```
src/
  proxy.rs            proxy list parsing, country targeting, fresh sticky sessions
  http/
    session.rs        HttpSession: chromint client + cookie jar + manual redirects
                      + Chrome sec-fetch/referer/origin for navigations, forms, fetch()
    cookies.rs        minimal cookie jar (chromint's wreq is built without cookies)
    detect.rs         Protection: cloudflare challenge/block, datadome, site gate, 429
  model.rs            SearchQuery, PersonSummary, PersonProfile, Address, Phone
  runner.rs           session per attempt (fresh, or the stored/new mint); retries on a new IP
  mint/
    mod.rs            mint in chromint's Chrome, MintedSite
    forwarder.rs      local CONNECT proxy adding upstream credentials for Chrome
    store.rs          sessions/<site>.json (0600; holds proxy credentials and cookies)
  util.rs             selectors, text cleanup, age/phone/address parsing, state names
  sites/
    mod.rs            Site trait + registry
    <site>/mod.rs     URLs and site-specific navigation
    <site>/parse.rs   HTML parsing (pure functions, unit-tested)
  bin/
    peoplesearch.rs   CLI
    explore.rs        HTTP recon: run GET/POST/FETCH steps in one session, save bodies
    recon.rs          browser recon with chromint's Chrome (HAR-like dump + screenshots)
```

Each site is self-contained. A site implements `search_url`, `parse_results` and
`parse_profile`, and overrides `open`/`search`/`profile` only when its flow differs. Adding a
site means one folder plus one line in `sites::all()`.

## Build

Rust 1.98+, cmake, a C++ compiler and libclang (BoringSSL). On Ubuntu with llvm-18:

```bash
LIBCLANG_PATH=/usr/lib/llvm-18/lib cargo build --release
```

## Use

Put proxies in `iproyal-proxy.txt`, one per line (`socks5://host:port:user:pass` or
`scheme://user:pass@host:port`). The file is git-ignored.

```bash
peoplesearch sites
peoplesearch search usphonebook John Smith --state TX --city Dallas --profiles 2
peoplesearch search all John Smith --state TX --city Dallas > out.json
peoplesearch profile fastpeoplesearch 'https://www.fastpeoplesearch.com/john-smith_id_G…'
peoplesearch parse searchpeoplefree results saved.html     # offline, no network

# mint sites: Chrome is needed only when a session must be minted (xvfb-run on servers)
xvfb-run -a peoplesearch --mint search radaris John Smith --state IN --profiles 3
xvfb-run -a peoplesearch mint radaris                       # mint now, store in sessions/
xvfb-run -a peoplesearch --mint --mint-timeout 90 search truepeoplesearch John Smith --state TX --profiles 3
peoplesearch --mint fetch radaris 'https://radaris.com/p/John/Smith/' --save page.html

# global: --proxies FILE --country us --attempts 4 --timeout 45
#         --mint --interactive --headless --sticky 30m --mint-timeout 60
#         --mint-debug DIR (screenshot of a failed mint) --sessions DIR
RUST_LOG=peoplesearch_scraper=debug peoplesearch …         # request-level logs
```

Recon tools:

```bash
explore --name fps --sessions 3 "GET https://www.fastpeoplesearch.com/name/john-smith_dallas-tx"
xvfb-run -a recon --name radaris --url https://radaris.com/ --url https://radaris.com/p/John/Smith/
```

Library use:

```rust
let runner = Runner::new(ProxyPool::load("iproyal-proxy.txt", Some("us"))?, RunnerOptions::default());
let site = sites::by_id("fastpeoplesearch").unwrap();
let query = SearchQuery::new("John", "Smith").city("Dallas").state("TX");
let (results, profiles) = runner.search_with_profiles(site.as_ref(), &query, 3).await?;
```

## Tests

`cargo test`. Parser tests use small synthetic HTML, not saved pages, so no real person's
data is in the repo. `recon/`, `output/` (real scraped pages) and `sessions/` (credentials, cookies) are git-ignored.
