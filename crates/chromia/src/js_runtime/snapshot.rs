use crate::dom::Dom;
use crate::js_runtime::extensions::canvas_ext::CanvasState;
use crate::js_runtime::extensions::fetch_ext::FetchState;
use crate::js_runtime::extensions::input_ext::BehaviorRngState;
use crate::js_runtime::extensions::nav_ext::NavSignal;
use crate::js_runtime::extensions::perf_ext::PerfState;
use crate::js_runtime::extensions::sse_ext::SseState;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::extensions::timer_ext::TimerState;
use crate::js_runtime::extensions::webgl_ext::WebGLState;
use crate::js_runtime::extensions::websocket_ext::WebSocketState;
use crate::js_runtime::extensions::worker_ext::WorkerOwnership;
use crate::js_runtime::internal_state::InternalPageState;
use crate::js_runtime::runtime::extensions;
use crate::js_runtime::snapshot_cache;
use crate::js_runtime::state::DomState;
use deno_core::{JsRuntime, JsRuntimeForSnapshot, RuntimeOptions};
use std::sync::OnceLock;

static RUNTIME_SNAPSHOT: OnceLock<Vec<u8>> = OnceLock::new();

/// Resolve whether V8 startup snapshots should be used by default, using an
/// injected environment lookup closure (pure and race-free for tests).
///
/// Enabled (`true`) by default on V8 158 / `deno_core` 0.408. Opt out by
/// setting `CHROMIA_NO_SNAPSHOT` to `"1"`, `"true"`, or `"yes"`, OR by setting
/// `CHROMIA_USE_SNAPSHOT` to `"0"`, `"false"`, or `"no"` (case-insensitive).
pub fn should_use_snapshot_with_lookup(lookup: impl Fn(&str) -> Option<String>) -> bool {
    if let Some(raw) = lookup("CHROMIA_NO_SNAPSHOT") {
        let v = raw.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "1" | "true" | "yes") {
            return false;
        }
    }
    if let Some(raw) = lookup("CHROMIA_USE_SNAPSHOT") {
        let v = raw.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "0" | "false" | "no") {
            return false;
        }
    }
    true
}

/// Returns `true` when V8 startup snapshot restore is enabled for this process.
pub fn should_use_snapshot() -> bool {
    should_use_snapshot_with_lookup(|k| std::env::var(k).ok())
}

/// The snapshot that the isolates of this process start from, `None` if it is
/// switched off.
///
/// V8 keeps one read-only heap for all isolates of a process, and the first one
/// brings it. If that one is made without the snapshot, a later one with it
/// aborts the process. So the choice is made once, and pages and workers all ask
/// here.
pub(crate) fn startup_snapshot() -> Option<&'static [u8]> {
    static IS_USED: OnceLock<bool> = OnceLock::new();
    IS_USED.get_or_init(should_use_snapshot).then(get_snapshot)
}

/// Get or create the V8 snapshot. Within a process the result is cached in a
/// `OnceLock`; across sibling processes it is cached on disk (see
/// `snapshot_cache`) so per-site gate processes and production worker
/// pools pay the snapshot build cost once instead of every spawn.
pub fn get_snapshot() -> &'static [u8] {
    RUNTIME_SNAPSHOT.get_or_init(|| {
        let (heap_initial, heap_max) = crate::js_runtime::runtime::heap_limits();
        let cached = snapshot_cache::path(&extensions(), (heap_initial, heap_max));
        if let Some(path) = &cached
            && let Some(snapshot) = snapshot_cache::load(path)
        {
            tracing::info!(bytes = snapshot.len(), path = %path.display(), "V8 snapshot restored");
            return snapshot;
        }

        tracing::info!("Creating cold V8 snapshot");

        // V8 starts once per process, with the flags of the first runtime. For
        // `JsRuntimeForSnapshot` those are `--predictable --random-seed=42`,
        // which would stay in force for every page this process serves:
        // `Math.random()` would return the same sequence on every machine, and
        // garbage collection would run on a single thread. So start V8 with
        // the flags for serving pages first.
        JsRuntime::init_platform(None);

        let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();

        let runtime = JsRuntimeForSnapshot::new(RuntimeOptions {
            extensions: extensions(),
            // Match runtime.rs's resolved heap limits so the snapshot
            // deserializes into an identically-configured V8 heap.
            create_params: Some(
                deno_core::v8::CreateParams::default().heap_limits(heap_initial, heap_max),
            ),
            ..Default::default()
        });

        // Insert states into OpState so deno_core extension registration
        // matches runtime.rs identically. Zero JS bootstrap is evaluated
        // into the snapshot (Wave 10 Zero-JS): all WebIDL interfaces and
        // surface stubs install natively in Rust on restore.
        {
            let op_state = runtime.op_state();
            let mut op_state = op_state.borrow_mut();
            op_state.put(DomState::new(Dom::new()));
            op_state.put(InternalPageState::new(None));
            op_state.put(TimerState::new());
            op_state.put(PerfState::new());
            op_state.put(BehaviorRngState::from_env_or_random());
            op_state.put(NavSignal::new());
            op_state.put(StealthState::new_with_flags(None, false, true));
            op_state.put(FetchState::new(None));
            op_state.put(CanvasState::new());
            op_state.put(WebSocketState::new());
            op_state.put(WebGLState::new());
            op_state.put(SseState::new());
            op_state.put(WorkerOwnership::default());
        }

        let snapshot = runtime.snapshot();

        if let Some(path) = &cached {
            match snapshot_cache::store(path, &snapshot) {
                Ok(()) => tracing::info!(path = %path.display(), "V8 snapshot cached"),
                Err(error) => {
                    tracing::debug!(%error, path = %path.display(), "V8 snapshot not cached")
                }
            }
        }

        snapshot.into_vec()
    })
}

#[cfg(test)]
mod tests {
    use super::should_use_snapshot_with_lookup;

    #[test]
    fn snapshot_enabled_by_default() {
        assert!(should_use_snapshot_with_lookup(|_| None));
    }

    #[test]
    fn snapshot_disabled_by_no_snapshot_env() {
        for truthy in ["1", "true", "TRUE", " yes ", "Yes"] {
            assert!(
                !should_use_snapshot_with_lookup(|k| {
                    (k == "CHROMIA_NO_SNAPSHOT").then(|| truthy.to_string())
                }),
                "expected CHROMIA_NO_SNAPSHOT={truthy:?} to disable snapshot"
            );
        }
        for non_truthy in ["0", "false", "", "no"] {
            assert!(
                should_use_snapshot_with_lookup(|k| {
                    (k == "CHROMIA_NO_SNAPSHOT").then(|| non_truthy.to_string())
                }),
                "expected CHROMIA_NO_SNAPSHOT={non_truthy:?} to keep snapshot enabled"
            );
        }
    }

    #[test]
    fn snapshot_disabled_by_legacy_use_snapshot_zero() {
        for falsy in ["0", "false", "FALSE", " no ", "No"] {
            assert!(
                !should_use_snapshot_with_lookup(|k| {
                    (k == "CHROMIA_USE_SNAPSHOT").then(|| falsy.to_string())
                }),
                "expected CHROMIA_USE_SNAPSHOT={falsy:?} to disable snapshot"
            );
        }
        for truthy in ["1", "true", "yes"] {
            assert!(
                should_use_snapshot_with_lookup(|k| {
                    (k == "CHROMIA_USE_SNAPSHOT").then(|| truthy.to_string())
                }),
                "expected CHROMIA_USE_SNAPSHOT={truthy:?} to keep snapshot enabled"
            );
        }
    }

    #[test]
    fn snapshot_builds_and_restores_cleanly() {
        let blob = super::get_snapshot();
        assert!(!blob.is_empty(), "V8 startup snapshot must be non-empty");
        let mut rt = crate::js_runtime::BrowserJsRuntime::with_options(
            crate::dom::Dom::new(),
            crate::js_runtime::runtime::BrowserRuntimeOptions {
                startup_snapshot: Some(blob),
                ..Default::default()
            },
        );
        let out = rt
            .execute_script("typeof document.createElement + ':' + (6 * 7)", None)
            .expect("snapshot-restored runtime must execute JS");
        assert_eq!(out, "function:42");
    }
}
