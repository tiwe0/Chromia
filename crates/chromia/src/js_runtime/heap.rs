//! The memory of scripts.
//!
//! When an isolate has used up its heap, V8 ends the whole process, and with it
//! all other pages. So shortly before that the scripts of the page are stopped
//! for good. Its document can still be read.

use super::{BrowserJsRuntime, IsolateEnterGuard};
use deno_core::error::AnyError;
use deno_core::{JsRuntime, v8};
use std::cell::Cell;
use std::rc::Rc;

const MIB: usize = 1 << 20;

/// By how much a heap may grow beyond its limit until its scripts have stopped.
/// The largest object of V8 has 1 GB, and there is no way to refuse one.
const SPARE: usize = 1024 * MIB;

/// Default limit of a V8 heap, in MiB. Overridable via `CHROMIA_HEAP_MAX_MB`.
pub const DEFAULT_HEAP_MAX_MB: usize = 4096;

/// Default size of a V8 heap before its first full garbage collection, in MiB.
/// Overridable via `CHROMIA_HEAP_INITIAL_MB`.
///
/// A heavy fingerprint probe allocates hundreds of megabytes in a single pass,
/// and with a lower value V8 spends its time on collecting garbage again and
/// again while the heap grows.
pub const DEFAULT_HEAP_INITIAL_MB: usize = 1024;

/// The `(initial, max)` limits of a V8 heap in bytes, with the environment as
/// `lookup` sees it.
///
/// The right limits are a property of the deployment and not of the engine: a
/// container with 512 MB and a host with 64 GB want very different ones.
///
/// - `CHROMIA_HEAP_MAX_MB`: default [`DEFAULT_HEAP_MAX_MB`].
/// - `CHROMIA_HEAP_INITIAL_MB`: default [`DEFAULT_HEAP_INITIAL_MB`].
///
/// A value that is zero or no number falls back to the default, for a typo
/// should not take down a scrape. An initial size above the limit is lowered to
/// it, as V8 treats that combination as an error.
pub fn resolve_heap_limits_with_lookup(lookup: impl Fn(&str) -> Option<String>) -> (usize, usize) {
    let mb_from_env = |key: &str, default_mb: usize| -> usize {
        match lookup(key) {
            Some(raw) => match raw.trim().parse::<usize>() {
                Ok(mb) if mb > 0 => mb,
                _ => {
                    tracing::warn!(
                        env = key,
                        value = %raw,
                        default_mb,
                        "ignoring unparseable/zero heap limit; using default"
                    );
                    default_mb
                }
            },
            None => default_mb,
        }
    };

    let max_mb = mb_from_env("CHROMIA_HEAP_MAX_MB", DEFAULT_HEAP_MAX_MB);
    let initial_mb = mb_from_env("CHROMIA_HEAP_INITIAL_MB", DEFAULT_HEAP_INITIAL_MB);
    let initial_mb = initial_mb.min(max_mb);
    (initial_mb * MIB, max_mb * MIB)
}

/// The limits that are configured.
pub(crate) fn limits() -> (usize, usize) {
    resolve_heap_limits_with_lookup(|key| std::env::var(key).ok())
}

/// Watches the heap of an isolate.
pub(crate) struct Heap {
    limit: usize,
    is_full: Rc<Cell<bool>>,
}

impl Heap {
    pub(crate) fn of(runtime: &mut JsRuntime) -> Self {
        let is_full = Rc::new(Cell::new(false));
        let isolate = runtime.v8_isolate().thread_safe_handle();
        runtime.add_near_heap_limit_callback({
            let is_full = Rc::clone(&is_full);
            move |limit, _| {
                is_full.set(true);
                isolate.terminate_execution();
                limit + SPARE
            }
        });
        Self {
            limit: runtime.v8_isolate().get_heap_statistics().heap_size_limit(),
            is_full,
        }
    }

    /// The reason if the scripts were stopped for good.
    pub(crate) fn error(&self) -> Option<AnyError> {
        self.is_full.get().then(|| {
            AnyError::msg(format!(
                "the scripts of the page were stopped, as they used up their {} MB of memory (see CHROMIA_HEAP_MAX_MB)",
                self.limit / MIB
            ))
        })
    }
}

impl BrowserJsRuntime {
    /// Get a thread-safe handle to the V8 isolate. Used to call
    /// `terminate_execution()` from a watcher thread when a wall-clock
    /// deadline expires — preempts CPU-bound JS spin loops that
    /// `tokio::time::timeout` cannot interrupt because they never yield
    /// to the tokio scheduler. The returned handle is `Send + Sync`.
    pub fn isolate_handle(&mut self) -> v8::IsolateHandle {
        self.inner.v8_isolate().thread_safe_handle()
    }

    /// Cancel a previously-issued `terminate_execution()`. Required if
    /// you want the runtime to be usable for further script execution
    /// after a deadline fired. Without this, the next `execute_script`
    /// returns "Uncaught Error: execution terminated".
    ///
    /// Scripts that were stopped because they used up their memory stay stopped.
    pub fn cancel_terminate_execution(&mut self) {
        if !self.heap.is_full.get() {
            self.inner.v8_isolate().cancel_terminate_execution();
        }
    }

    /// The reason if the scripts of this page were stopped for good, as they
    /// used up their memory.
    pub fn memory_error(&self) -> Option<AnyError> {
        self.heap.error()
    }

    /// V8's `used_heap_size` for this isolate, in bytes.
    ///
    /// Intended for monitoring warm reuse: pair with [`Self::collect_garbage`]
    /// and sample after each navigation. On a healthy pool the value is flat
    /// across navigations; a monotonic climb means something is retaining the
    /// previous page (see `Page::reset_for_reuse`).
    ///
    /// Note this is V8 heap only — it excludes external/`ArrayBuffer` backing
    /// stores and everything Rust-side, so it is not process RSS.
    pub fn v8_heap_used_bytes(&mut self) -> usize {
        self.inner
            .v8_isolate()
            .get_heap_statistics()
            .used_heap_size()
    }

    /// Ask V8 to perform a full garbage collection, and to give back the memory
    /// that is free then.
    pub fn collect_garbage(&mut self) {
        let _guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        self.inner.v8_isolate().low_memory_notification();
    }
}
