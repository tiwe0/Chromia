//! The lock of what the tabs of a session share, such as their cookies.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Lock `shared` for a moment.
///
/// Nobody holds it while awaiting something, so nobody has to await it either.
/// An asynchronous lock goes to whoever has asked first. That may be a request
/// of a page that stands still, and then all other tabs wait for ever.
pub(crate) fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}
