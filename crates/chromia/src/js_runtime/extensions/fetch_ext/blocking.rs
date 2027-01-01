//! Requests for which a script blocks the thread of its page.

use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::event_loop::runtime_of_thread;
use crate::v8_deadline;

/// How often to look whether the script that waits has to end.
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// Do `work` on a thread of its own, and wait here for what it brings. The Tokio
/// runtime of this thread stands still meanwhile, and so do its connections.
///
/// There is no result after `limit`, or when the script that waits has to end.
/// The work ends then too.
pub(crate) fn wait_for<T: Send + 'static>(
    limit: Duration,
    work: impl AsyncFnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (sender, results) = channel();
    let (_waiting, nobody_waits) = oneshot::channel::<()>();
    let thread = std::thread::Builder::new().name("chromia-request".into());
    let started = thread.spawn(move || {
        let runtime = match runtime_of_thread() {
            Ok(runtime) => runtime,
            Err(error) => return tracing::warn!(%error, "no runtime for a blocking request"),
        };
        runtime.block_on(async {
            tokio::select! {
                result = tokio::time::timeout(limit, work()) => {
                    // Nobody waits any more if this fails.
                    _ = result.map(|result| sender.send(result));
                }
                _ = nobody_waits => {}
            }
        });
    });
    if let Err(error) = started {
        tracing::warn!(%error, "no thread for a blocking request");
        return None;
    }
    loop {
        match results.recv_timeout(LOOK_AGAIN) {
            Ok(result) => return Some(result),
            Err(RecvTimeoutError::Timeout) if !v8_deadline::must_stop() => {}
            Err(_) => return None,
        }
    }
}
