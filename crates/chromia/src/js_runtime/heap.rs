//! The memory of scripts.
//!
//! When an isolate has used up its heap, V8 ends the whole process, and with it
//! all other pages. So shortly before that the scripts of the page are stopped
//! for good. Its document can still be read.
//!
//! With compressed pointers the heap of a page takes about a third less. In return,
//! the heaps of all isolates of a process have to fit into 4 GB together. So pages
//! are only created while there is room for them. When it gets scarce later, garbage
//! is collected sooner, and at last the scripts are stopped that still take more
//! than their share. Without the feature `pointer-compression` there is no such
//! limit.
//!
//! V8 stops scripts, not its own functions. One like `Array.from()` that fills
//! gigabytes in a single call can still end the process.

use super::{BrowserJsRuntime, IsolateEnterGuard};
use crate::v8_deadline::{self, RunningScripts, ScriptLimit};
use deno_core::error::AnyError;
use deno_core::{JsRuntime, v8};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

const MIB: usize = 1 << 20;

/// Whether V8 was built with compressed pointers. `Cargo.toml` asks for that on
/// the same targets.
const HAS_COMPRESSED_POINTERS: bool = cfg!(all(
    feature = "pointer-compression",
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            target_arch = "x86_64",
            target_env = "gnu"
        ),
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

/// What the heaps may take together while scripts run.
const MOST: usize = ROOM - SPARE;

/// No page is created when they take more than this, so that those that are there
/// can go on growing.
const MOST_FOR_NEW: usize = MOST - 256 * MIB;

/// Idle pages collect their garbage at once when they take more than this.
const SCARCE: usize = ROOM / 2;

/// What a page or worker counts as until it has a heap. Few take more when they
/// begin.
const NEW: usize = 8 * MIB;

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

/// The limits of an isolate that is created now.
pub(crate) fn limits_now() -> v8::CreateParams {
    let others = HEAPS.load(Ordering::Relaxed);
    let (initial, max) = limits_among(others, IN_USE.load(Ordering::Relaxed), limits());
    v8::CreateParams::default().heap_limits(initial, max)
}

/// The limits of an isolate besides `others` that take `in_use` together. It alone
/// must not use up what they have left, nor may all of them do so with garbage.
fn limits_among(others: usize, in_use: usize, (initial, max): (usize, usize)) -> (usize, usize) {
    const LEAST: usize = 64 * MIB;
    let free = MOST.saturating_sub(in_use).max(LEAST);
    let max = max.min(free);
    let share = (free / (others + 1)).max(LEAST);
    (initial.min(share).min(max), max)
}

/// What the heaps of all isolates of the process take.
static IN_USE: AtomicUsize = AtomicUsize::new(0);

/// How many there are.
static HEAPS: AtomicUsize = AtomicUsize::new(0);

/// Room for the heap of a new page or worker. It is taken before there is a heap,
/// for many pages that are opened together must not all find the same room.
pub(crate) struct Room(());

impl Room {
    /// Refuses if the process has no room for more scripts.
    pub(crate) fn take() -> Result<Self, AnyError> {
        let in_use = IN_USE.fetch_add(NEW, Ordering::Relaxed);
        let room = Self(());
        if in_use + NEW <= MOST_FOR_NEW {
            return Ok(room);
        }
        Err(AnyError::msg(format!(
            "no room for more scripts: those of the open pages use {} of the {} MB of this process",
            in_use / MIB,
            ROOM / MIB,
        )))
    }
}

impl Drop for Room {
    /// Its heap is counted by now, or there will be none.
    fn drop(&mut self) {
        IN_USE.fetch_sub(NEW, Ordering::Relaxed);
    }
}

/// Whether pages should not keep any garbage.
pub(crate) fn is_scarce() -> bool {
    IN_USE.load(Ordering::Relaxed) > SCARCE
}

/// Whether the heaps of the process are too large, and one of this `size` is larger
/// than most.
fn is_too_large(size: usize) -> bool {
    let all = IN_USE.load(Ordering::Relaxed);
    all > MOST && size >= all / HEAPS.load(Ordering::Relaxed).max(1)
}

/// A heap is only cleaned up if it has grown by this and by a quarter.
const MIN_GROWTH: usize = 512 << 10;

/// What was used up when the scripts of an isolate were stopped for good.
#[derive(Clone, Copy)]
enum UsedUp {
    ItsHeap,
    /// What all heaps of the process have together.
    Room,
}

/// What the callbacks of V8 know of a heap.
struct Meter {
    /// The part of [`IN_USE`] that is this heap.
    counted: Cell<usize>,
    /// Whether [`make_room`] is going to run.
    is_asked: Cell<bool>,
    used_up: Cell<Option<UsedUp>>,
    scripts: ScriptLimit,
}

impl Meter {
    /// That of the isolate that V8 calls back for.
    fn of(isolate: &v8::Isolate) -> Option<Rc<Self>> {
        isolate.get_slot::<Rc<Self>>().cloned()
    }

    /// Take note of the present size.
    fn count(&self, isolate: &mut v8::Isolate) -> usize {
        let size = isolate.get_heap_statistics().total_heap_size();
        IN_USE.fetch_add(size, Ordering::Relaxed);
        IN_USE.fetch_sub(self.counted.replace(size), Ordering::Relaxed);
        size
    }

    /// Callbacks of a page that are still to come must not go on either: each
    /// could take as much again.
    fn stop_scripts(&self, used_up: UsedUp) {
        if self.used_up.get().is_none() {
            self.used_up.set(Some(used_up));
            self.scripts.end_for_good();
        }
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        IN_USE.fetch_sub(self.counted.get(), Ordering::Relaxed);
        HEAPS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Take note of the size of a heap. V8 has collected garbage in it, but most often
/// only among the newest objects, so a heap that is too large gets another chance.
unsafe extern "C" fn after_gc(
    isolate: v8::UnsafeRawIsolatePtr,
    _: v8::GCType,
    _: v8::GCCallbackFlags,
    _: *mut std::ffi::c_void,
) {
    // SAFETY: V8 calls this on the thread of the isolate, with a pointer that
    // is valid for the whole call.
    let mut isolate = unsafe { v8::Isolate::from_raw_isolate_ptr(isolate) };
    let Some(meter) = Meter::of(&isolate) else {
        return;
    };
    let size = meter.count(&mut isolate);
    if is_too_large(size) && !meter.is_asked.replace(true) {
        let isolate = isolate.thread_safe_handle();
        isolate.request_interrupt(make_room, std::ptr::null_mut());
    }
}

/// Collect all garbage of `isolate`, and stop its scripts if it still is too large.
/// V8 calls this between two steps of a script, when [`after_gc`] has asked for it.
unsafe extern "C" fn make_room(isolate: v8::UnsafeRawIsolatePtr, _: *mut std::ffi::c_void) {
    // SAFETY: as in `after_gc`.
    let mut isolate = unsafe { v8::Isolate::from_raw_isolate_ptr(isolate) };
    let Some(meter) = Meter::of(&isolate) else {
        return;
    };
    isolate.memory_pressure_notification(v8::MemoryPressureLevel::Critical);
    if is_too_large(meter.count(&mut isolate)) {
        meter.stop_scripts(UsedUp::Room);
    }
    meter.is_asked.set(false);
}

/// Watches the heap of an isolate.
pub(crate) struct Heap {
    limit: usize,
    /// Its size after it was cleaned up.
    clean: usize,
    meter: Rc<Meter>,
}

impl Heap {
    pub(crate) fn of(runtime: &mut JsRuntime) -> Self {
        HEAPS.fetch_add(1, Ordering::Relaxed);
        let isolate = runtime.v8_isolate();
        let meter = Rc::new(Meter {
            counted: Cell::new(0),
            is_asked: Cell::new(false),
            used_up: Cell::new(None),
            scripts: ScriptLimit::new(isolate.thread_safe_handle()),
        });
        meter.count(isolate);
        isolate.set_slot(Rc::clone(&meter));
        isolate.add_gc_epilogue_callback(after_gc, std::ptr::null_mut(), v8::GCType::kGCTypeAll);
        let limit = isolate.get_heap_statistics().heap_size_limit();
        runtime.add_near_heap_limit_callback({
            let meter = Rc::clone(&meter);
            move |limit, _| {
                meter.stop_scripts(UsedUp::ItsHeap);
                limit + SPARE
            }
        });
        Self {
            limit,
            clean: 0,
            meter,
        }
    }

    /// The reason if the scripts were stopped for good.
    pub(crate) fn error(&self) -> Option<AnyError> {
        let why = match self.meter.used_up.get()? {
            UsedUp::ItsHeap => format!(
                "they used up their {} MB of memory (see CHROMIA_HEAP_MAX_MB)",
                self.limit / MIB
            ),
            UsedUp::Room => format!(
                "they took too much of the {} MB that all pages of this process have together",
                ROOM / MIB
            ),
        };
        Some(AnyError::msg(format!(
            "the scripts of the page were stopped, as {why}"
        )))
    }

    /// Scripts may run from now on, for a limited time, until the result is
    /// dropped.
    pub(super) fn start_scripts(&self) -> RunningScripts {
        self.meter.scripts.start()
    }

    /// Collect garbage if there may be much since the last time.
    pub(crate) fn clean_up(&mut self, isolate: &mut v8::OwnedIsolate) {
        if physical_size(isolate) < self.clean + MIN_GROWTH.max(self.clean / 4) {
            return;
        }
        collect_garbage(isolate);
        self.clean = physical_size(isolate);
        self.meter.count(isolate);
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
        if self.heap.meter.used_up.get().is_none() {
            v8_deadline::let_go_on(&self.isolate_handle());
        }
    }

    /// The reason if the scripts of this page were stopped for good, as they
    /// used up their memory.
    pub fn memory_error(&self) -> Option<AnyError> {
        self.heap.error()
    }

    /// Take note of how much memory the scripts use now.
    pub(crate) fn count_heap(&mut self) {
        self.heap.meter.count(self.inner.v8_isolate());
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
