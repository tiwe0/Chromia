//! The memory of scripts.
//!
//! When an isolate has used up its heap, V8 ends the whole process, and with it
//! all other pages. So shortly before that the scripts of the page are stopped
//! for good. Its document can still be read.
//!
//! Compressed pointers almost halve the heap of a page. In return, the heaps of
//! all isolates of a process have to fit into 4 GB together, so pages are only
//! created while there is room for them.

use super::{BrowserJsRuntime, IsolateEnterGuard};
use deno_core::error::AnyError;
use deno_core::{JsRuntime, v8};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

const MIB: usize = 1 << 20;

/// Whether V8 was built with compressed pointers. `Cargo.toml` asks for that on
/// the same targets.
const HAS_COMPRESSED_POINTERS: bool = cfg!(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    ),
));

/// What the heaps of all isolates can take together.
const ROOM: usize = if HAS_COMPRESSED_POINTERS {
    4096 * MIB
} else {
    usize::MAX
};

/// By how much a heap may grow beyond its limit until its scripts have stopped.
/// The largest object of V8 has 1 GB, and there is no way to refuse one.
const SPARE: usize = 1024 * MIB;

/// No page is created when less than this is free.
const MIN_FREE: usize = SPARE + 512 * MIB;

/// Default limit of a V8 heap, in MiB. Overridable via `CHROMIA_HEAP_MAX_MB`.
pub const DEFAULT_HEAP_MAX_MB: usize = if HAS_COMPRESSED_POINTERS { 2048 } else { 4096 };

/// Default size of a V8 heap before its first full garbage collection, in MiB.
/// Overridable via `CHROMIA_HEAP_INITIAL_MB`.
///
/// A heavy fingerprint probe allocates hundreds of megabytes in a single pass,
/// and with a lower value V8 spends its time on collecting garbage again and
/// again while the heap grows.
pub const DEFAULT_HEAP_INITIAL_MB: usize = if HAS_COMPRESSED_POINTERS { 512 } else { 1024 };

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

/// The limits of an isolate that is created now, so that it alone cannot use up
/// the room that the others have left.
pub(crate) fn limits_now() -> v8::CreateParams {
    let (initial, max) = limits();
    let max = max.min(free_room().saturating_sub(SPARE).max(64 * MIB));
    v8::CreateParams::default().heap_limits(initial.min(max), max)
}

/// What the heaps of all isolates of the process take.
static IN_USE: AtomicUsize = AtomicUsize::new(0);

fn free_room() -> usize {
    ROOM.saturating_sub(IN_USE.load(Ordering::Relaxed))
}

/// Refuse a new page if the process has no room for its scripts.
pub(crate) fn check_room() -> Result<(), AnyError> {
    if free_room() >= MIN_FREE {
        return Ok(());
    }
    Err(AnyError::msg(format!(
        "no room for another page: the scripts of the open ones use {} of the {} MB of this process",
        IN_USE.load(Ordering::Relaxed) / MIB,
        ROOM / MIB,
    )))
}

/// A heap is only cleaned up if it has grown by this and by a quarter.
const MIN_GROWTH: usize = 512 << 10;

/// Watches the heap of an isolate.
pub(crate) struct Heap {
    limit: usize,
    is_full: Rc<Cell<bool>>,
    /// Its size after it was cleaned up.
    clean: usize,
    /// The part of [`IN_USE`] that is this heap.
    counted: usize,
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
        let mut heap = Self {
            limit: runtime.v8_isolate().get_heap_statistics().heap_size_limit(),
            is_full,
            clean: 0,
            counted: 0,
        };
        heap.count(runtime.v8_isolate());
        heap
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

    /// Collect garbage if there may be much since the last time.
    pub(crate) fn clean_up(&mut self, isolate: &mut v8::OwnedIsolate) {
        if physical_size(isolate) < self.clean + MIN_GROWTH.max(self.clean / 4) {
            return;
        }
        collect_garbage(isolate);
        self.clean = physical_size(isolate);
        self.count(isolate);
    }

    /// Take note of the present size.
    pub(crate) fn count(&mut self, isolate: &mut v8::Isolate) {
        let size = isolate.get_heap_statistics().total_heap_size();
        IN_USE.fetch_add(size, Ordering::Relaxed);
        IN_USE.fetch_sub(self.counted, Ordering::Relaxed);
        self.counted = size;
    }
}

/// How much memory a heap takes.
fn physical_size(isolate: &mut v8::Isolate) -> usize {
    isolate.get_heap_statistics().total_physical_size()
}

fn collect_garbage(isolate: &mut v8::OwnedIsolate) {
    let _guard = IsolateEnterGuard::enter(isolate);
    // No script is running that still wants the target of a `WeakRef`.
    isolate.clear_kept_objects();
    isolate.low_memory_notification();
}

impl Drop for Heap {
    fn drop(&mut self) {
        IN_USE.fetch_sub(self.counted, Ordering::Relaxed);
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

    /// Take note of how much memory the scripts use now.
    pub(crate) fn count_heap(&mut self) {
        self.heap.count(self.inner.v8_isolate());
    }

    /// Collect garbage if there may be much since the last time.
    pub(crate) fn clean_up(&mut self) {
        self.heap.clean_up(self.inner.v8_isolate());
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
        collect_garbage(self.inner.v8_isolate());
    }
}

#[cfg(test)]
#[path = "heap_tests.rs"]
mod tests;
