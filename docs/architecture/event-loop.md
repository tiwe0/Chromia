# Event Loop, Timers & SPA Hydration (`event_loop/`, `timers/`, `spa_loader/`, `page_spa.rs`)

> **Language**: English | [简体中文](../zh-CN/architecture/event-loop.md)

Chromia builds a browser-accurate task, microtask, and hydration scheduler directly on top of **`deno_core 0.415`** + **Tokio**, with native V8 timers, negative internal macrotask IDs, a parallel HTTP/2 dynamic script loader, SSE-tolerant `networkidle`, and deterministic V8 preemption guards.

---

## Architecture

```text
Tokio Runtime
  └── BrowserEventLoop (crates/chromia/src/event_loop/mod.rs)
        ├── deno_core::JsRuntime event loop (V8 microtasks + async ops + Promises)
        ├── Native Timers (webidl/timers/mod.rs)
        │     ├── User setTimeout / setInterval (positive IDs 1, 2, ...)
        │     ├── Internal macrotasks (negative IDs -1, -2, ... — invisible to clearTimeout)
        │     ├── requestAnimationFrame (Box-Muller Gaussian cadence jitter)
        │     └── requestIdleCallback / IdleDeadline
        ├── Dynamic SPA Script Loader (webidl/dom/spa_loader/)
        │     ├── Parallel async H2 fetches (`op_fetch_resource_async`)
        │     └── Insertion-ordered execution queue (`<script async=false>`)
        ├── Cross-Tab Event Drain (webidl::drain_cross_tab_events)
        └── Preemption & Hydration (page_spa.rs)
              ├── V8DeadlineWatcher / V8ActionGuard (terminate_execution)
              └── SpaWaitOptions (wait_for_selector + SSE-tolerant networkidle)
```

Each callback of a timer and each message is a **task of its own**: the microtasks it leaves run before the next one starts, as in Chrome. The listeners of one event that the engine fires still run in one go, and the microtasks of all of them after the last one.

Everything that waits for a page, such as an awaited promise, a selector or a quiet network, goes through `BrowserEventLoop::run_until` (`event_loop/wait.rs`). It looks again whenever something has happened in the page, at the latest after 25 ms, so an answer does not wait for the next round of a polling loop.

---

## Native Timers & Internal Macrotasks (`webidl/timers/mod.rs`)

All timer callbacks and arguments live inside per-context `v8::Private` `v8::Map`s (`PRIV_TIMER_CBS`, `PRIV_RAF_CBS`, `PRIV_RIC_CBS`) with zero `v8::Global` cycles and zero JS-visible globals. Pristine `Deno.core.ops.op_timer_sleep` and `Deno.core.unrefOpPromise` are captured into `v8::Private` slots before `Deno` is stripped and inherited by child iframe realms.

### User Timers vs. Negative Internal Macrotasks

- **User timers** (`setTimeout`, `setInterval`) receive positive monotonic IDs (`1, 2, ...`). They follow Chrome's rule for the shortest delay: none at first, and 4 ms once more than five timers in a row have led to the running task.
- **Internal macrotasks** (`timers::schedule_macrotask`) wait in a queue of their own (`timers/tasks.rs`) and need neither a timer nor an ID.
- **Background timers of the engine** (`timers::schedule_bg_timeout`) receive **negative IDs (`-1, -2, ...`)** via `TimerRegistry::alloc_internal_id`. Because `clearTimeout` / `clearInterval` ignore `id <= 0`, page scripts cannot cancel them or detect internal scheduling through gaps in user timer IDs.
- **Unref heuristics**:
  - `setTimeout` unrefs delays `>= 2000 ms` unless `InternalPageState.keep_long_timers_refed` is active (e.g., challenge wait mode).
  - `setInterval` keeps tick 0 ref'd (`< 2000 ms`) and unrefs subsequent recurring ticks so polling loops do not pin `run_until_idle` indefinitely.
  - `schedule_macrotask` always counts as work, so `run_until_idle` drains engine-queued events cleanly before returning, while `schedule_bg_timeout` always unrefs background pumps.

### Subsystems Using Internal Macrotasks

Multiple WebIDL subsystems schedule asynchronous delivery onto `timers::schedule_macrotask` (falling back to microtasks only in bare unit-test isolates without timers):

- **`ResizeObserver` & `IntersectionObserver`** (`webidl/observers/mod.rs`) — Initial observation delivery runs on a macrotask so `.observe()` inside a React `useLayoutEffect` / commit phase never re-enters synchronously in the same microtask checkpoint (preventing React Error #327).
- **`window.postMessage` & `MessagePort` / `MessageChannel`** (`webidl/messaging/`, `window_env/`) — Delivers structured-cloned `MessageEvent`s asynchronously across tasks and realms.
- **W3C MSE (`MediaSource` / `SourceBuffer` / `SourceBufferList`)** (`webidl/media_rtc/`) — Fires trusted `sourceopen`, `sourceended`, `sourceclose`, `addsourcebuffer`, `removesourcebuffer`, `updatestart` → `update` → `updateend`, and `abort` events in strict FIFO task order with generation / `op_seq` guards.

On `Page::reset_for_reuse`, `timers::reset_for_reuse` increments `TimerRegistry.generation`, clears all private callback maps, and clears `TimerState`, automatically discarding any in-flight timers or macrotasks from the outgoing document.

---

## Dynamic SPA Script Loader (`webidl/dom/spa_loader/`)

Modern SPAs (Next.js, Webpack, Vite, TikTok, X) dynamically append `<script src="...">` tags during hydration. Chromia handles this natively without blocking V8:

1. **Parallel async H2 fetches**: When JS appends a dynamic `<script>` element, `spa_loader` dispatches `op_fetch_resource_async` concurrently over the shared single-flight HTTP/2 connection pool (and cross-tab `SubresourceCache`).
2. **HTML-spec ordered execution (`spa_loader/ordered_queue.rs`)**:
   - `<script async>` executes as soon as its fetch resolves.
   - `<script async=false>` (WHATWG HTML §4.12.1.1) fetches in parallel but drains strictly in DOM insertion order via `OrderedScriptEntry` in `SpaLoaderState`, storing `HTMLScriptElement` references in a `v8::Private` `v8::Map` (`PRIV_ORDERED_SCRIPT_ELS`) and dropping all `RefCell` borrows before evaluating scripts or firing `load` / `error` events.
3. **Safety caps**: Recursion depth is capped (`MAX_SYNC_EVAL_DEPTH = 4`, `MAX_NODE_INSERT_DEPTH = 64`) to protect against pathological self-inserting scripts.

---

## SPA Hydration & SSE-Tolerant `networkidle` (`page_spa.rs`)

`Page::wait_for_spa` and `SpaWaitOptions` wait explicitly for post-navigation hydration without hanging on persistent connections:

- **`wait_for_selector`**: Waits until a CSS selector matches in the live DOM.
- **`wait_for_network_idle_ms`**: Requires the quiet window to elapse while pending dynamic `<script>` fetches are `0` AND active short-lived non-SSE `fetch()` / XHR calls stay at or below `network_idle_max_inflight` (`None` / `Some(0)` = `networkidle0`, `Some(2)` = `networkidle2`).
- **SSE & long-poll tolerance**: `fetch_ext::track_active_js_fetch(is_sse)` tracks `Accept: text/event-stream` and long-poll streams separately so open Server-Sent Events or streaming endpoints never stall `networkidle`.

---

## Preemption Guards & Event-Loop Profiling

### `V8DeadlineWatcher` & `V8ActionGuard` (`v8_deadline.rs`)

- **`V8DeadlineWatcher`**: One thread serves all isolates of the process and sleeps until the earliest deadline, so guarding a script costs one map insert and one remove. Once a deadline has passed, it invokes `v8::IsolateHandle::terminate_execution()` every 10 ms until the watcher is stopped: V8 ends one call only, and the next listener or timer might never end either. After `stop_and_was_fired()` has returned, the watcher cannot fire any more.
- **Every script has a limit**: 30 s for `evaluate` and all its variants unless the caller sets another one, and 10 s for what still runs when the time of `run_until_idle` is over. Closing a tab or an engine ends the scripts that are left, so an endless loop in a page never keeps a thread.
- **`V8ActionGuard`**: Scoped RAII wrapper used by discrete interactions (`click`, `type_text`, `scroll`, `hover`, `press`, `select_option`, `set_input_files`) and iframe operations. It always stops the watcher and calls `cancel_terminate_execution()` on both normal return and async future cancellation/drop without poisoning `InternalPageState.js_terminated`.

### Profiling (`event_loop/profile.rs`)

Set `CHROMIA_EVENT_LOOP_PROFILE=1` (and optionally `CHROMIA_EVENT_LOOP_PROFILE_LABEL`) to record per-tick wall-clock microseconds and `deno_core` `RuntimeActivity` counts (pending async ops, timers, intervals, open resources) and print a summary histogram at exit. Zero overhead when unset (cached via `OnceLock`).

---

## See Also

- [architecture/js-runtime.md](js-runtime.md) — V8 158 runtime, Zero-JS WebIDL, and `InternalPageState`
- [architecture/networking.md](networking.md) — Single-flight H2 pool and `SubresourceCache` powering dynamic scripts
- [reference/configuration.md](../reference/configuration.md) — Navigation & build budget environment variables
