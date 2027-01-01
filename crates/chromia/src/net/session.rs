//! Which clients belong to the same session.

use super::HttpClient;
use super::cookies::CookieJar;
use std::sync::{Arc, Weak};
use tokio::sync::Mutex;

/// What the process keeps of a page, such as compiled scripts, may save time in
/// another session only after that many have brought it. Otherwise one site could
/// leave something in one session, measure the time in another, and know that the
/// same machine is behind both.
pub(crate) const ENOUGH_SESSIONS: usize = 3;

/// Everybody who shares a cookie jar. As long as this exists, no other session
/// gets the same address, even if the session itself has ended.
pub(crate) type Session = Weak<Mutex<CookieJar>>;

impl HttpClient {
    pub(crate) fn session(&self) -> Session {
        Arc::downgrade(&self.cookies)
    }
}
