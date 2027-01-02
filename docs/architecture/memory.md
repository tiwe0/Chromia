# Memory Footprint & Resource Bounds (`0.2.1`)

> **Language**: English | [简体中文](../zh-CN/architecture/memory.md)

Chromia renders pages in **tens of megabytes** inside a single Rust process rather than spawning Chromium's multi-process tree (browser + per-site renderers + GPU + utility processes), giving roughly **~15× lower peak RSS** than headless Chrome on the same workload.

Every long-lived subsystem in `0.2.1` enforces explicit, deterministic memory bounds so multi-tab instances and pooled workers stay flat under continuous load.

---

## Measured: Chromia vs. Headless Chrome

Peak resident set size (RSS), **5-run median**, same machine, warm binary cache. Chromia is measured via single-process `VmHWM`; Chrome is measured as the **summed RSS across its full process tree**:

| Page | Chromia | Headless Chrome 147 | Advantage |
|---|--:|--:|--:|
| `example.com` (528 B) | **49 MB** | 1,028 MB | **21.0× lighter** |
| `en.wikipedia.org` (~230 KB) | **63 MB** | 1,111 MB | **17.6× lighter** |
| `x.com` (heavy SPA) | **87 MB** | 1,302 MB | **15.0× lighter** |
| `nytimes.com` | **133 MB** | 1,743 MB | **13.1× lighter** |

Across the 126-site anti-bot corpus, Chromia's **median per-page RSS is ~79 MB** (p90 ~126 MB). On a 16 GB host, that translates from a handful of Chrome tabs to dozens of concurrent Chromia pages.

*(Historical point-in-time measurement on one Linux host; absolute RSS varies with page weight and Chrome version, while the ~15× single-process advantage is architectural.)*

---

## V8 Heap Limits & Startup Snapshots

### Per-Isolate V8 Heap (`js_runtime/heap.rs`)

| Environment Variable | Default | Effect |
|---|---:|---|
| `CHROMIA_HEAP_MAX_MB` | `2048` | Limit of the heap of a page (`DEFAULT_HEAP_MAX_MB`). A page that reaches it is stopped alone, and the other pages go on. |
| `CHROMIA_HEAP_INITIAL_MB` | `512` | Size of a heap before its first full garbage collection (`DEFAULT_HEAP_INITIAL_MB`). |

On macOS and on Linux x64 with glibc, V8 uses compressed pointers, and the heaps of a process share 4 GB. A new page takes its share before it has a heap, so many that are opened together do not all find the same room. See [configuration](../reference/configuration.md#v8-heap-limits), also for how to switch this off.

### Idle Pages (`host/idle.rs`)

When a page of the server or of the MCP host has waited for its next command for two seconds, it collects garbage and gives back the unused part of its stack. This takes a few milliseconds and is only done again after the page has grown. When the heaps of the process take more than 2 GB, pages do not wait for these two seconds.

### V8 158 Startup Snapshots (`js_runtime/snapshot.rs`)

- **Enabled by default** (`should_use_snapshot() == true`), restoring pre-initialized runtime state instead of re-bootstrapping from scratch.
- Cached on disk keyed by executable size + mtime, Chromia and V8 versions, and op table (`CHROMIA_SNAPSHOT_CACHE`, disable disk cache via `CHROMIA_NO_SNAPSHOT_CACHE`, opt out of snapshots via `CHROMIA_NO_SNAPSHOT=1` or `CHROMIA_USE_SNAPSHOT=0`).

---

## Warm Reuse: `PagePool` & `reset_for_reuse` (`pool.rs`, `webidl/mod.rs`)

`PagePool` reuses warm `Page` isolates across navigations on a thread (skipping isolate creation and bootstrap). Before handing out a pooled page, `PagePool::acquire` calls `page.reset_for_reuse()` followed by `page.reload_html(...)`.

`webidl::reset_for_reuse` clears every per-document transient structure so steady-state heap remains flat instead of growing per navigation:
- Event listeners, all timers, animation frames and idle callbacks, and orphan worker pumps
- `MutationObserver` / `ResizeObserver` / `IntersectionObserver` registries and `Performance` buffers
- DOM wrapper cache, custom element registries, CSSOM computed-style cache, `Selection`, `History`
- `MediaSourceUrlRegistry` + realm `PRIV_MS_BLOB_URLS` map, `FontFaceSet`, `Canvas`/`WebGL`/`WebGPU` transient state, and `humanize` mouse/hover buffers

*Note*: `PagePool` is intended for benign content extraction; challenge-protected origins should use the cold `Page::navigate` path (or multi-tab `InstanceManager`). Because V8 requires `OwnedIsolate` instances created on the same thread to drop cleanly, `BrowserJsRuntime::drop` and `Worker::drop` (`worker_thread.rs`) always call `webidl::dispose_isolate_weak_slots` before isolate disposal.

---

## Hard Memory Bounds Across Engine Subsystems (`0.2.1`)

All capture rings, caches, layout trees, and diagnostic queues enforce strict upper limits verified directly in `crates/chromia/src/`:

| Subsystem | Module | Bounded Capacity / Budget |
|---|---|---|
| **Cross-Tab `SubresourceCache`** | `net/subresource_cache.rs` | **`64 MiB`** total (`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`), **`4 MiB`** max entry (`MAX_SUBRESOURCE_CACHE_ENTRY_BYTES`), **`4,096`** max entries (`MAX_SUBRESOURCE_CACHE_ENTRIES`), O(1) intrusive LRU eviction, `86,400s` max TTL |
| **HTTP `CaptureRing`** | `net/capture_types.rs` | **`128`** max entries (`MAX_CAPTURE_ENTRIES`), **`32 MiB`** total (`MAX_CAPTURE_TOTAL_BYTES`), `2 MiB` default / `16 MiB` hard per-body cap, `64` max rules |
| **WebSocket `WsCaptureRing`** | `net/ws_capture.rs` | **`256`** max frames (`MAX_WS_CAPTURE_ENTRIES`), **`16 MiB`** total (`MAX_WS_CAPTURE_TOTAL_BYTES`), `1 MiB` default / `8 MiB` hard per-frame cap, `64` max rules |
| **`DownloadInterceptor`** | `net/download.rs` | **`32`** max downloads (`MAX_DOWNLOADS`), **`16 MiB`** per file (`MAX_DOWNLOAD_FILE_BYTES`), **`32 MiB`** total (`MAX_DOWNLOAD_TOTAL_BYTES`) |
| **`APIRequestContext`** | `net/api_request.rs` | `16 MiB` max request body, `32 MiB` max response body, `10` max redirects (zero V8 isolate allocation) |
| **`InternalPageState`** | `js_runtime/internal_state.rs` | Bounded `VecDeque`s: `512` script errors, `512` fetch logs, `256` cookie writes, `512` perf resource entries, `256` CSP violations |
| **`BudgetedLayoutTree`** | `layout/budget_tree.rs` | **`64`-entry** associative per-node measurement cache (`MAX_MEASURE_CACHE_ENTRIES`), **`120,000`** max cache-miss steps (`DEFAULT_MAX_LAYOUT_STEPS`), **`120 ms`** max pass wall time (`DEFAULT_MAX_LAYOUT_DURATION`), **`96`** max nesting depth (`MAX_LAYOUT_DEPTH`) — eliminates $O(3^d)$ nested-flex blowups while bounding RAM |

---

## Reproducing Peak RSS Measurements

**Chromia** (single-process `VmHWM` from `/proc/<pid>/status`):

```bash
cargo build --release -p chromia --example thin_probe
target/release/examples/thin_probe https://en.wikipedia.org/wiki/Web_scraping &
pid=$!; peak=0
while kill -0 $pid 2>/dev/null; do
  hwm=$(awk '/VmHWM/{print $2}' /proc/$pid/status 2>/dev/null)
  [ -n "$hwm" ] && [ "$hwm" -gt "$peak" ] && peak=$hwm
  sleep 0.05
done
echo "Chromia peak RSS: $((peak/1024)) MB"
```

**Headless Chrome** (summed `VmRSS` across the full process tree tagged by `--user-data-dir`):

```bash
tag="ch_$$"; udd="/tmp/$tag"
google-chrome --headless=new --disable-gpu --no-sandbox --no-first-run \
  --user-data-dir="$udd" --screenshot="/tmp/$tag.png" \
  https://en.wikipedia.org/wiki/Web_scraping &
peak=0
while pgrep -f "$tag" >/dev/null; do
  sum=0
  for pid in $(pgrep -f "$tag"); do
    r=$(awk '/VmRSS/{print $2}' /proc/$pid/status 2>/dev/null); [ -n "$r" ] && sum=$((sum+r))
  done
  [ "$sum" -gt "$peak" ] && peak=$sum
  sleep 0.05
done
echo "Chrome full-tree peak RSS: $((peak/1024)) MB"; rm -rf "$udd" "/tmp/$tag.png"
```

---

## See Also

- [architecture/overview.md](overview.md) — Engine module overview
- [reference/benchmark.md](../reference/benchmark.md) — Anti-bot pass-rate and cross-tab subresource cache benchmarks
- [reference/configuration.md](../reference/configuration.md) — Heap, snapshot, and timeout budget environment variables
- [architecture/layout.md](layout.md) — `BudgetedLayoutTree` cache & step/depth budgets
