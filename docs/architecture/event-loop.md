# Event Loop, Timers & SPA Hydration (`event_loop/`, `timers/`, `spa_loader/`, `page_spa.rs`)

> **Language**: English | [简体中文](../zh-CN/architecture/event-loop.md)

Chromia builds a browser-accurate task, microtask, and hydration scheduler directly on top of **`deno_core 0.415`** + **Tokio**, with one native clock for all timers, a parallel HTTP/2 dynamic script loader, SSE-tolerant `networkidle`, and deterministic V8 preemption guards.

---

## Architecture

```text
Tokio Runtime
  └── BrowserEventLoop (crates/chromia/src/event_loop/mod.rs)
        ├── deno_core::JsRuntime event loop (V8 microtasks + async ops + Promises)
        ├── Native Timers (webidl/timers/)
        │     ├── One clock per isolate (clock.rs), one queue of tasks (tasks.rs)
        │     ├── setTimeout / setInterval (timeouts.rs)
        │     ├── requestAnimationFrame (animation_frame.rs, Gaussian cadence jitter)
        │     └── requestIdleCallback / IdleDeadline (idle.rs)
        ├── Dynamic SPA Script Loader (webidl/dom/spa_loader/)
        │     ├── Scripts, modules and style sheets loaded side by side
        │     ├── What runs in order, in tasks of its own (ordered_queue.rs)
        │     └── DOMContentLoaded and load (progress.rs)
        ├── Cross-Tab Event Drain (webidl::drain_cross_tab_events)
        └── Preemption & Hydration (page_spa.rs)
              ├── V8DeadlineWatcher / V8ActionGuard (terminate_execution)
              └── SpaWaitOptions (wait_for_selector + SSE-tolerant networkidle)
```

Each callback of a timer and each message is a **task of its own**: the microtasks it leaves run before the next one starts, as in Chrome. The listeners of one event that the engine fires still run in one go, and the microtasks of all of them after the last one.

Everything that waits for a page, such as an awaited promise, a selector or a quiet network, goes through `BrowserEventLoop::run_until` (`event_loop/wait.rs`). It looks again whenever something has happened in the page, at the latest after 25 ms, so an answer does not wait for the next round of a polling loop.

---

## Timers & Tasks (`webidl/timers/`)

- **One clock** (`clock.rs`). All timers of an isolate are kept in one ordered map in Rust, and one Tokio task sleeps until the first of them is due. The event loop does not count it, so a page with a timer for tomorrow can be idle. Starting a timer costs one insert and clearing it one remove, after which nothing is left of it.
- **One queue of tasks** (`tasks.rs`). Whatever is due runs there in the order of its time, each callback as a task of its own.
- **Breaks** (`js_runtime/breaks.rs`). A page whose tasks follow each other, such as the slices of React's scheduler, stops after 4 ms of work until Tokio has looked at the network and the clock. So answers, timers and limits come in between them. A longer task is the only one of its turn.
- **Chrome's shortest delay.** There is none at first, and 4 ms once more than five timers in a row have led to the running task. An interval keeps its rhythm however long its callback takes.
- **The engine's own work is invisible.** `timers::schedule_macrotask` and `timers::schedule_bg_timeout` use the queue and the clock without a number that a page could see or clear. So do `timers::act_next` and `timers::act_at`, for functions in Rust.

### When a page is quiet

`run_until_idle` returns as soon as nothing is under way that leads to content:

- **Timers count for two seconds.** A timer, animation frame or idle callback keeps the page busy if it is due less than 2 s after the first of the timers that have started each other. Messages and requests may stand between them (`timers::Cause`), and the time that a request takes does not count. Content that appears in steps is waited for, and a loop that polls a server or draws for ever is not. Later runs of an interval never count. Pages that wait for a challenge are the exception (`InternalPageState.keep_long_timers_refed`).
- **Requests count for five seconds** (`fetch_ext::LONG_POLL_EXEMPT_AGE`), since servers let some of them hang until they have news. So do modules, `import()`, and the scripts and style sheets that scripts have added. What is asked for ends with its page, so the next one does not wait for it.
- **Workers, sockets and event streams count for 250 ms**, from their start on and however much they have to say.
- **Who looks for an answer sees it.** When something has come that counted, the timers that are due within the next 250 ms count as well. So a loop that looks for an answer from time to time gets to show it. If it asks for the next thing then, such as a second library, this happens once more (`timers::Looks`), but not for ever: a page that asks a server whenever it looks is ready after a few looks.
- **Eight seconds are the limit** for a page that does not come to rest at all.

What did not count goes on all the same while something else waits for the page.

### Subsystems that use the queue

Several subsystems deliver through `timers::schedule_macrotask`:

- **`ResizeObserver` & `IntersectionObserver`** (`webidl/observers/mod.rs`) — Initial observation delivery runs on a macrotask so `.observe()` inside a React `useLayoutEffect` / commit phase never re-enters synchronously in the same microtask checkpoint (preventing React Error #327).
- **`window.postMessage` & `MessagePort` / `MessageChannel`** (`webidl/messaging/`, `window_env/`) — Delivers structured-cloned `MessageEvent`s asynchronously across tasks and realms.
- **W3C MSE (`MediaSource` / `SourceBuffer` / `SourceBufferList`)** (`webidl/media_rtc/`) — Fires trusted `sourceopen`, `sourceended`, `sourceclose`, `addsourcebuffer`, `removesourcebuffer`, `updatestart` → `update` → `updateend`, and `abort` events in strict FIFO task order with generation / `op_seq` guards.

`Page::reset_for_reuse` empties the clock and the queue (`timers::reset_for_reuse`) and ends the workers, connections and requests of the old document.

### Messages from outside (`js_runtime/deliveries.rs`)

What workers, WebSockets and event streams send, and the answers to requests, reach the page in tasks of their own, and not through a chain of promises:

- **No message depends on the one before.** A listener that had to be ended, because it ran for too long, does not silence those after it.
- **They belong to a window.** When the page navigates, the frame leaves or the tab closes, its workers are stopped and its servers hear that the page has gone away (close code 1001), as from Chrome.
- **Requests end when nobody wants them any more.** `fetch()`, `XMLHttpRequest` and images share one way to the network, to `data:` and to `blob:` addresses (`fetch_ext::Request`). `abort()`, a `timeout` and the end of the page close the connection.
- **Event streams are read while they arrive** (`webidl/net_apis/event_stream.rs`). When one ends, the page hears of it and the stream begins again where it was, after the time that the server has asked for.
- **A page that stands still gets no flood.** Up to 32 messages of a sender are on their way to the scripts, and up to 16 MB wait behind them. Then the server of a socket has to wait, and a worker stands still at its next `postMessage()`.

---

## Dynamic SPA Script Loader (`webidl/dom/spa_loader/`)

Applications put scripts, modules and style sheets into the page while they run. The loader takes care of these, and of those in a document that a client writes with `document.open()`, `write()` and `close()`:

- **All of them are loaded at once**, through the client of the page and the `SubresourceCache` that its tabs share. A module is loaded with everything that it imports while the ones before it still run.
- **What runs in order stands in a line** (`ordered_queue.rs`): the scripts with `async = false` as they were added, and the scripts and sheets of a written document as in its markup. Each runs in a task of its own. An `async` script runs as soon as it is there, in a written document after the scripts before it, as the parser of a browser gets to it only then. A module is done when it has run as far as its first `await`.
- **Scripts only wait for sheets that count**, and not for one that is for print, is an alternate one or has another `type`.
- **An endless script costs the others time, but not their turn.** The watchdog ends it, and what is behind it runs in the next turn of the event loop.
- **`load` comes when they are there** (`progress.rs`), also those that the added scripts have added themselves. None of them is waited for longer than five seconds. However many there are, `load` comes a second and a half before the navigation has to answer, or after half of its time if that is less than three seconds. So an application that begins with `load` is on the page that the caller gets.
- **Policies hold for all of them**: `script-src-elem` and `style-src-elem` for addresses; nonces, hashes, `'strict-dynamic'` and `'unsafe-inline'` for inline modules (`net/csp/inline.rs`).

Scripts that come in through `document.write()` of a running script run before it goes on. How deep they may be nested is limited (`MAX_SYNC_EVAL_DEPTH = 4`, `MAX_LOAD_DEPTH = 64`).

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
- **Every script has a limit**: 30 s for `evaluate` and all its variants unless the caller sets another one, and 10 s for what still runs when the time of `run_until_idle` is over (250 ms once a script of the page had to be ended). A request that blocks the page, such as a synchronous `XMLHttpRequest`, ends with its script. Scripts also run where nobody thinks of them, such as a getter of the page that `scroll` reads, or a listener for messages of another tab. Those that have no deadline of their own are ended after 30 to 35 s (`ScriptLimit`): a runtime notes when it starts a script, which costs no lock, and the watchdog looks at these notes every 5 s. Closing a tab or an engine ends the scripts that are left, so an endless loop in a page never keeps a thread.
- **`V8ActionGuard`**: Scoped RAII wrapper used by discrete interactions (`click`, `type_text`, `scroll`, `hover`, `press`, `select_option`, `set_input_files`) and iframe operations. It always stops the watcher and calls `cancel_terminate_execution()` on both normal return and async future cancellation/drop without poisoning `InternalPageState.js_terminated`.

### Profiling (`event_loop/profile.rs`)

Set `CHROMIA_EVENT_LOOP_PROFILE=1` (and optionally `CHROMIA_EVENT_LOOP_PROFILE_LABEL`) to record per-tick wall-clock microseconds and `deno_core` activity (pending async ops, timers, open resources) and print a summary histogram at exit. Zero overhead when unset (cached via `OnceLock`).

---

## See Also

- [architecture/js-runtime.md](js-runtime.md) — V8 158 runtime, Zero-JS WebIDL, and `InternalPageState`
- [architecture/networking.md](networking.md) — Single-flight H2 pool and `SubresourceCache` powering dynamic scripts
- [reference/configuration.md](../reference/configuration.md) — Navigation & build budget environment variables
