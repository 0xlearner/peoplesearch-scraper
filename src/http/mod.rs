//! HTTP layer: chromint's Chrome-accurate client plus what a browser would
//! add on top (cookies, redirects, fetch metadata) and protection detection.

mod cookies;
mod detect;
mod session;

pub use cookies::{Cookie, CookieJar};
pub use detect::{detect, detect_document, Protection};
pub use session::{HttpSession, Page, SessionOptions};
