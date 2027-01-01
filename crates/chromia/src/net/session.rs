//! Which clients belong to the same session.

use super::HttpClient;
use super::cookies::CookieJar;
use std::sync::{Arc, Weak};
use tokio::sync::Mutex;

/// Everybody who shares a cookie jar. As long as this exists, no other session
/// gets the same address, even if the session itself has ended.
pub(crate) type Session = Weak<Mutex<CookieJar>>;

impl HttpClient {
    pub(crate) fn session(&self) -> Session {
        Arc::downgrade(&self.cookies)
    }
}
