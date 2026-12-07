//! A browsing session over chromint's HTTP client: one Chrome identity, one
//! exit IP, a cookie jar, redirects followed by hand (so cookies set on a
//! 30x land in the jar) and `sec-fetch-*` / `referer` set the way Chrome
//! would for a navigation, a form submit or a page's `fetch()`.

use std::time::Duration;

use chromint::http::wreq::header::HeaderMap;
use chromint::http::{Client, Method, Proxy};
use chromint::identity::ClientIdentity;
use chromint::identity::{FetchMode, FetchSite, RequestKind};
use chromint::{Identity, Os};
use url::Url;

use super::cookies::CookieJar;
use super::detect::{detect, Protection};
use crate::error::{Error, Result};
use crate::proxy::ProxyConfig;

const MAX_REDIRECTS: usize = 10;

/// A fetched page.
#[derive(Debug, Clone)]
pub struct Page {
    pub status: u16,
    /// Final URL after redirects.
    pub url: Url,
    pub headers: HeaderMap,
    pub body: String,
    pub protection: Option<Protection>,
}

impl Page {
    pub fn is_ok(&self) -> bool {
        self.protection.is_none() && (200..300).contains(&self.status)
    }

    /// `Ok(self)` when the page is real content, otherwise the matching error.
    pub fn ensure_ok(self) -> Result<Self> {
        if let Some(p) = self.protection {
            return Err(Error::Blocked {
                protection: p,
                url: self.url.to_string(),
            });
        }
        match self.status {
            200..=299 => Ok(self),
            404 | 410 => Err(Error::NotFound(self.url.to_string())),
            s => Err(Error::Status {
                status: s,
                url: self.url.to_string(),
            }),
        }
    }

    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_str(&self.body).map_err(|e| Error::Parse(format!("{}: {e}", self.url)))
    }
}

/// How the session should be set up.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub os: Os,
    /// Present exactly this identity (e.g. the Chrome a session was minted
    /// in) instead of the newest verified Chrome on `os`.
    pub identity: Option<ClientIdentity>,
    pub proxy: Option<ProxyConfig>,
    pub timeout: Duration,
    /// Minimum gap between page views (with up to 50% jitter added). Sites
    /// that revoke a pass after a burst of page views need one.
    pub page_interval: Duration,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            os: Os::Windows,
            identity: None,
            proxy: None,
            timeout: Duration::from_secs(45),
            page_interval: Duration::ZERO,
        }
    }
}

/// One identity + one IP + cookies. Not `Clone`: a session is a single
/// browsing history.
pub struct HttpSession {
    client: Client,
    jar: CookieJar,
    /// The current document, for `referer` and `sec-fetch-site`.
    location: Option<Url>,
    proxy: Option<ProxyConfig>,
    page_interval: Duration,
    last_page: Option<tokio::time::Instant>,
}

impl HttpSession {
    pub fn new(options: SessionOptions) -> Result<Self> {
        let mut builder = Client::builder()
            .identity(
                options
                    .identity
                    .unwrap_or_else(|| Identity::latest_verified(options.os).into()),
            )
            .timeout(options.timeout)
            .max_redirects(0);
        if let Some(proxy) = &options.proxy {
            builder = builder.proxy(Proxy::all(proxy.url()).map_err(chromint::http::Error::from)?);
        }
        Ok(Self {
            client: builder.build()?,
            jar: CookieJar::new(),
            location: None,
            proxy: options.proxy,
            page_interval: options.page_interval,
            last_page: None,
        })
    }

    pub fn proxy(&self) -> Option<&ProxyConfig> {
        self.proxy.as_ref()
    }

    pub fn cookies(&self) -> &CookieJar {
        &self.jar
    }

    pub fn cookies_mut(&mut self) -> &mut CookieJar {
        &mut self.jar
    }

    pub fn user_agent(&self) -> String {
        self.client.identity().user_agent()
    }

    /// The page the session is "on".
    pub fn location(&self) -> Option<&Url> {
        self.location.as_ref()
    }

    /// Navigate like clicking a link on the current page (or typing the URL
    /// when there is none). The response becomes the current page.
    pub async fn navigate(&mut self, url: &str) -> Result<Page> {
        let url = self.resolve(url)?;
        self.pace().await;
        let page = self.send(Method::GET, url, None, Mode::Navigate).await?;
        self.location = Some(page.url.clone());
        Ok(page)
    }

    /// Submit a urlencoded form from the current page (POST navigation).
    pub async fn submit_form(&mut self, action: &str, fields: &[(&str, &str)]) -> Result<Page> {
        let url = self.resolve(action)?;
        self.pace().await;
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let page = self
            .send(
                Method::POST,
                url,
                Some(("application/x-www-form-urlencoded", body)),
                Mode::Navigate,
            )
            .await?;
        self.location = Some(page.url.clone());
        Ok(page)
    }

    /// A page script's `fetch()` / XHR GET; doesn't change the current page.
    pub async fn fetch(&mut self, url: &str, extra: &[(&str, &str)]) -> Result<Page> {
        let url = self.resolve(url)?;
        self.send(
            Method::GET,
            url,
            None,
            Mode::Fetch(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()),
        )
        .await
    }

    /// A page script's `fetch()` POST with a body of `content_type`.
    pub async fn fetch_post(
        &mut self,
        url: &str,
        content_type: &str,
        body: String,
        extra: &[(&str, &str)],
    ) -> Result<Page> {
        let url = self.resolve(url)?;
        self.send(
            Method::POST,
            url,
            Some((content_type, body)),
            Mode::Fetch(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()),
        )
        .await
    }

    fn resolve(&self, url: &str) -> Result<Url> {
        let parsed = match &self.location {
            Some(base) => base.join(url),
            None => Url::parse(url),
        };
        parsed.map_err(|e| Error::InvalidUrl(format!("{url}: {e}")))
    }

    /// Wait out the page interval since the previous page view.
    async fn pace(&mut self) {
        if let Some(last) = self.last_page {
            if !self.page_interval.is_zero() {
                let gap = self.page_interval.mul_f64(1.0 + rand::random::<f64>() * 0.5);
                tokio::time::sleep_until(last + gap).await;
            }
        }
        self.last_page = Some(tokio::time::Instant::now());
    }

    async fn send(
        &mut self,
        method: Method,
        mut url: Url,
        mut body: Option<(&str, String)>,
        mode: Mode,
    ) -> Result<Page> {
        let mut method = method;
        let referer = self.location.clone();
        let mut site = fetch_site(referer.as_ref(), &url);

        for _ in 0..=MAX_REDIRECTS {
            let kind = match &mode {
                Mode::Navigate => RequestKind::Navigate {
                    site,
                    user_activated: true,
                },
                Mode::Fetch(_) => RequestKind::Fetch {
                    site,
                    mode: FetchMode::Cors,
                },
            };
            let mut request = self.client.request(method.clone(), url.as_str()).kind(kind);
            if let Some(r) = &referer {
                request = request.header("referer", referer_value(r, &url));
            }
            if let Some((content_type, payload)) = &body {
                let origin = referer.as_ref().unwrap_or(&url).origin().ascii_serialization();
                request = request
                    .header("origin", origin)
                    .header("content-type", *content_type)
                    .body(payload.clone());
            } else if let (Mode::Fetch(_), Some(r)) = (&mode, &referer) {
                // Chrome sends Origin on cross-origin CORS GETs only.
                if site != FetchSite::SameOrigin {
                    request = request.header("origin", r.origin().ascii_serialization());
                }
            }
            if let Mode::Fetch(extra) = &mode {
                for (k, v) in extra {
                    request = request.header(k.as_str(), v.as_str());
                }
            }
            if let Some(cookie) = self.jar.header_for(url.host_str().unwrap_or_default(), url.path()) {
                request = request.header("cookie", cookie);
            }

            tracing::debug!(%method, %url, "request");
            let response = request.send().await?;
            let status = response.status().as_u16();
            let headers = response.headers().clone();
            let host = url.host_str().unwrap_or_default().to_string();
            for value in headers.get_all("set-cookie") {
                if let Ok(v) = value.to_str() {
                    if let Some(name) = v
                        .split(';')
                        .next()
                        .and_then(|nv| nv.split_once('='))
                        .map(|(n, _)| n.trim())
                    {
                        tracing::debug!(%url, cookie = name, "set-cookie");
                    }
                    self.jar.store(&host, v);
                }
            }

            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if let Some(location) = headers.get("location").and_then(|l| l.to_str().ok()) {
                    let next = url.join(location).map_err(|e| Error::InvalidUrl(e.to_string()))?;
                    if status == 303 || ((status == 301 || status == 302) && method == Method::POST) {
                        method = Method::GET;
                        body = None;
                    }
                    // A redirect keeps the original initiator's relation,
                    // degraded to cross-site if the chain left the site.
                    if site != FetchSite::None && fetch_site(referer.as_ref(), &next) == FetchSite::CrossSite {
                        site = FetchSite::CrossSite;
                    }
                    tracing::debug!(%status, %next, "redirect");
                    url = next;
                    continue;
                }
            }

            let bytes = response.bytes().await?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let protection = detect(status, &headers, &text);
            return Ok(Page {
                status,
                url,
                headers,
                body: text,
                protection,
            });
        }
        Err(Error::TooManyRedirects(url.to_string()))
    }
}

/// Chrome's `sec-fetch-site` for a request from page `from` to `to`.
fn fetch_site(from: Option<&Url>, to: &Url) -> FetchSite {
    match from {
        None => FetchSite::None,
        Some(f) if f.origin() == to.origin() => FetchSite::SameOrigin,
        Some(f) if registrable(f) == registrable(to) => FetchSite::SameSite,
        Some(_) => FetchSite::CrossSite,
    }
}

enum Mode {
    Navigate,
    Fetch(Vec<(String, String)>),
}

/// Chrome's default `strict-origin-when-cross-origin` referrer policy.
fn referer_value(from: &Url, to: &Url) -> String {
    if from.origin() == to.origin() {
        let mut r = from.clone();
        r.set_fragment(None);
        r.to_string()
    } else {
        format!("{}/", from.origin().ascii_serialization())
    }
}

/// Last two labels of the host: good enough for the .com sites here.
fn registrable(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let labels: Vec<&str> = host.rsplitn(3, '.').collect();
    match labels.as_slice() {
        [tld, sld, ..] => format!("{sld}.{tld}"),
        _ => host.to_string(),
    }
}
