use crate::http::Protection;

/// Errors from fetching and parsing.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("http: {0}")]
    Http(#[from] chromint::http::Error),
    #[error("blocked by {protection} at {url}")]
    Blocked { protection: Protection, url: String },
    #[error("unexpected status {status} at {url}")]
    Status { status: u16, url: String },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid url: {0}")]
    InvalidUrl(String),
    #[error("too many redirects at {0}")]
    TooManyRedirects(String),
    #[error("parse: {0}")]
    Parse(String),
    #[error("mint: {0}")]
    Mint(String),
    #[error("{0}")]
    Unsupported(String),
}

impl From<chromint::http::wreq::Error> for Error {
    fn from(e: chromint::http::wreq::Error) -> Self {
        Error::Http(e.into())
    }
}

impl Error {
    /// Worth retrying on a fresh session (new IP)? Every protection scores
    /// the exit IP: Cloudflare and DataDome challenge only part of a
    /// residential pool, and a minted pass that a site's gate stops honouring
    /// on one IP is minted again on another.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Error::Blocked { .. } | Error::Http(_) | Error::Status { .. } | Error::TooManyRedirects(_) | Error::Mint(_)
        )
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
