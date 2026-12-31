use crate::dom::Dom;
use crate::js_runtime::extensions::audio_ext::audio_extension;
use crate::js_runtime::extensions::canvas_ext::{CanvasState, canvas_extension};
use crate::js_runtime::extensions::console_ext::console_extension;
use crate::js_runtime::extensions::crypto_ext::crypto_extension;
use crate::js_runtime::extensions::dom_ext::dom_extension;
use crate::js_runtime::extensions::fetch_ext::{FetchState, fetch_extension};
use crate::js_runtime::extensions::input_ext::{BehaviorRngState, input_extension};
use crate::js_runtime::extensions::layout_ext::layout_extension;
use crate::js_runtime::extensions::nav_ext::{NavSignal, nav_extension};
use crate::js_runtime::extensions::perf_ext::{PerfState, perf_extension};
use crate::js_runtime::extensions::sse_ext::{SseState, sse_extension};
use crate::js_runtime::extensions::stealth_ext::{StealthState, stealth_extension};
use crate::js_runtime::extensions::timer_ext::{TimerState, timer_extension};
use crate::js_runtime::extensions::webgl_ext::{WebGLState, webgl_extension};
use crate::js_runtime::extensions::websocket_ext::{WebSocketState, websocket_extension};
use crate::js_runtime::extensions::worker_ext::{WorkerOwnership, worker_extension};
use crate::js_runtime::internal_state::InternalPageState;
use crate::js_runtime::state::DomState;
use deno_core::{JsRuntime, JsRuntimeForSnapshot, RuntimeOptions};
use std::path::PathBuf;
use std::sync::OnceLock;

static RUNTIME_SNAPSHOT: OnceLock<Box<[u8]>> = OnceLock::new();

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

/// Path to the on-disk snapshot cache, keyed by the **current executable's**
/// size + mtime AND the active `(heap_initial, heap_max)` limits so it
/// auto-invalidates whenever the binary is rebuilt or heap limits change.
///
/// Returns `None` (→ in-memory build, no caching) when
/// `CHROMIA_NO_SNAPSHOT_CACHE` is set or the exe metadata is unavailable.
/// Override the cache directory with `CHROMIA_SNAPSHOT_CACHE` (defaults to
/// the system temp dir).
fn snapshot_cache_path(heap_initial: usize, heap_max: usize) -> Option<PathBuf> {
    if std::env::var_os("CHROMIA_NO_SNAPSHOT_CACHE").is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let meta = std::fs::metadata(&exe).ok()?;
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::var_os("CHROMIA_SNAPSHOT_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    Some(dir.join(format!(
        "chromia_v8_snapshot_{len}_{mtime}_{heap_initial}_{heap_max}.bin"
    )))
}

/// Get or create the V8 snapshot. Within a process the result is cached in a
/// `OnceLock`; across sibling processes it is cached on disk (see
/// `snapshot_cache_path`) so per-site gate processes and production worker
/// pools pay the snapshot build cost once instead of every spawn.
pub fn get_snapshot() -> &'static [u8] {
    RUNTIME_SNAPSHOT.get_or_init(|| {
        let (heap_initial, heap_max) = crate::js_runtime::runtime::heap_limits();
        let cache_path = snapshot_cache_path(heap_initial, heap_max);

        // Fast path: restore a previously-built blob from the disk cache.
        // The cache file only ever appears via an atomic rename (below), so a
        // concurrent build in a sibling process can never expose a partial read.
        if let Some(ref path) = cache_path
            && let Ok(bytes) = std::fs::read(path)
            && !bytes.is_empty()
        {
            tracing::info!(
                "Restored V8 snapshot from cache ({} bytes): {}",
                bytes.len(),
                path.display()
            );
            return bytes.into_boxed_slice();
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
            extensions: vec![
                console_extension::init(),
                crypto_extension::init(),
                dom_extension::init(),
                timer_extension::init(),
                stealth_extension::init(),
                fetch_extension::init(),
                canvas_extension::init(),
                layout_extension::init(),
                websocket_extension::init(),
                webgl_extension::init(),
                sse_extension::init(),
                input_extension::init(),
                worker_extension::init(),
                audio_extension::init(),
                // Must match runtime.rs's extension list EXACTLY (same set + order)
                // so V8 op external-references align cleanly on restore.
                perf_extension::init(),
                nav_extension::init(),
            ],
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

        // Persist for sibling processes. Write to a per-PID temp file then
        // atomically rename into place, so concurrent builders never expose a
        // half-written blob and last-writer-wins is harmless.
        if let Some(ref path) = cache_path {
            let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
            if std::fs::write(&tmp, &snapshot).is_ok() {
                if let Err(e) = std::fs::rename(&tmp, path) {
                    tracing::debug!("snapshot cache rename failed: {e}");
                    let _ = std::fs::remove_file(&tmp);
                } else {
                    tracing::info!("Cached V8 snapshot to {}", path.display());
                }
            }
        }

        snapshot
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
