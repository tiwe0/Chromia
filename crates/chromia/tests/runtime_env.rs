//! Regression tests for the deno_core 0.408 tokio-context requirement (#37)
//! and for env-tunable V8 heap limits.
//!
//! Deliberately **one** `#[test]` fn. Each check needs its own `JsRuntime`, and
//! V8 requires `OwnedIsolate`s be dropped in reverse creation order; splitting
//! these across test fns left isolates interleaving badly enough to abort the
//! binary. Keeping them in one fn, each scoped and dropped before the next, makes
//! the ordering explicit. It also keeps the `#[test]` (not `#[tokio::test]`)
//! property that the #37 regression depends on.

use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::runtime::{
    DEFAULT_HEAP_INITIAL_MB, DEFAULT_HEAP_MAX_MB, resolve_heap_limits_with_lookup,
};

fn dom() -> chromia::dom::Dom {
    chromia::html_parser::parse_html("<html><body></body></html>")
}

/// The #37 regression, in the exact shape that aborted: a plain `#[test]`, so
/// the harness enters no tokio runtime.
///
/// As of deno_core 0.408, `JsRuntime` construction captures
/// `tokio::runtime::Handle::try_current()` and V8's delayed foreground tasks (GC
/// memory-reducer work) are spawned on it. With no handle, deno_core prints a
/// diagnostic and calls `std::process::abort()` the first time V8 posts one.
///
/// That abort is **not** debug-gated — release only passes while V8 happens not
/// to post a delayed task in the window under test, which is why 0.408 looked
/// green locally in release and died in CI. The heap churn below provokes GC
/// scheduling so a latent abort becomes a reproducible one.
///
/// On regression the whole binary dies with SIGABRT instead of reporting a
/// failure — look for "V8 posted a delayed task ... outside of a tokio runtime
/// context" as the last line before the abort.
#[test]
fn runtime_env_and_tokio_context() {
    assert!(
        tokio::runtime::Handle::try_current().is_err(),
        "precondition: must run with NO tokio runtime entered, or this cannot \
         catch the #37 regression"
    );

    // 1. Construct with no runtime entered, and churn to provoke GC delayed tasks.
    {
        let mut rt = BrowserJsRuntime::new(dom());
        assert_eq!(rt.execute_script("1 + 2", None).unwrap(), "3");
        for i in 0..25 {
            let src = format!(
                "globalThis.k{i} = new Array(100000).fill('{i}'); globalThis.k{i} = null; 0"
            );
            rt.execute_script(&src, None).unwrap();
        }
        assert_eq!(rt.execute_script("1 + 1", None).unwrap(), "2");
    }

    const MIB: usize = 1024 * 1024;

    // 2. Heap limits are read from the environment (valid custom limits).
    assert_eq!(
        resolve_heap_limits_with_lookup(|k| match k {
            "CHROMIA_HEAP_MAX_MB" => Some("512".to_string()),
            "CHROMIA_HEAP_INITIAL_MB" => Some("64".to_string()),
            _ => None,
        }),
        (64 * MIB, 512 * MIB)
    );

    // 3. Garbage/zero values fall back to defaults rather than panicking.
    assert_eq!(
        resolve_heap_limits_with_lookup(|k| match k {
            "CHROMIA_HEAP_MAX_MB" => Some("not-a-number".to_string()),
            "CHROMIA_HEAP_INITIAL_MB" => Some("0".to_string()),
            _ => None,
        }),
        (DEFAULT_HEAP_INITIAL_MB * MIB, DEFAULT_HEAP_MAX_MB * MIB),
        "unparseable/zero heap limits should fall back to defaults"
    );

    // 4. Initial above the ceiling is clamped down — V8 rejects initial > max.
    assert_eq!(
        resolve_heap_limits_with_lookup(|k| match k {
            "CHROMIA_HEAP_MAX_MB" => Some("512".to_string()),
            "CHROMIA_HEAP_INITIAL_MB" => Some("4096".to_string()),
            _ => None,
        }),
        (512 * MIB, 512 * MIB)
    );

    // 5. Unset env vars use defaults.
    assert_eq!(
        resolve_heap_limits_with_lookup(|_| None),
        (DEFAULT_HEAP_INITIAL_MB * MIB, DEFAULT_HEAP_MAX_MB * MIB)
    );
}
