# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project aims to
follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **A benchmark** (`benchmarks/compare/`) that measures memory, CPU time and latency of Chromia, Chrome, Lightpanda and Obscura on the same pages. The results are in `docs/reference/performance.md`.

### Performance
- **Less work for each page**: every WebIDL interface is created only when a script first reads it, style sheets are parsed when something asks for a style, a document is parsed and classified once, and a DOM node takes 80 bytes instead of 216. V8 uses compressed pointers on macOS and Linux x64, so the heaps of a process share 4 GB there (default limit of a page: 2 GB). Build without the Cargo feature `pointer-compression` for a process that needs more.
- **Compiled scripts are kept**: pages of a session start from the code that V8 compiled for an earlier one, and so do the modules that they begin with. All sessions share it once three of them have brought the script.
- **Many pages at once** no longer wait for each other. 20 tabs that open together are ready after 39 ms instead of 68, and 20 new sessions after 52 instead of 98.
- **Idle pages give back memory** after two seconds and take no CPU time. Workers sleep until a message arrives, all timers of a page wait in one clock, and one thread watches the deadlines of all pages.
- **Pages are ready sooner**: requests and imports that hang, polling timers, endless animations and sockets with a lot to say no longer hold up a navigation for 16 s, and for ten more with each module script. A page, new or used again, waits five seconds for a request, two for timers that start each other, also where a module awaits them or where messages and requests stand between them, 250 ms for a worker or a socket, and eight for everything. An application that needs longer is complete with `wait_for_selector` or `wait_for_function`. Waits end when the condition is met instead of at the next poll.
- **Clients over the DevTools Protocol** on Linux no longer wait 80 ms with each navigation: small messages of the server leave at once, and so do those of a page's `WebSocket`.
- **Messages**: an exchange with a worker takes 0.04 ms instead of 14, and a page hears 20,000 messages of a WebSocket in 0.15 s instead of 0.5.
- **Navigations without the page**: who reads only parts of a page need not get all of it. `include_html` and `include_text` of a navigation, `includeHtml` and `includeText` in Node, leave its HTML and its text out of the answer, and the engine does not write them out.
- **Long lists**: `tr:nth-child(even)` in a table of 10,000 rows takes 4 ms instead of 680, and emptying a list of 100,000 items 12 ms instead of 760.
- **Style sheets** are parsed in half the time: the 2.6 MB of a page of GitHub take 49 ms instead of 101. A declaration that a sheet repeats is read and kept once, and a page that gets one more sheet no longer parses the others again when they are too large for the cache. All pages share the selectors of a sheet.
- **Pages with `:has()`** are laid out in parts like all others: a change restyles only the elements whose style may depend on it. A page with a rule such as `.a:has(+ .b)` was laid out anew after each change. To insert an element into a repository page of GitHub and to ask for a box takes 0.16 ms instead of 6. It does not matter whether the selector stands in another one, as Tailwind writes it: `:has(:is(.column > :not(:empty)))`.
- **Cheap text**: reading `innerText`, the text of a page or of an element takes one walk over the tree with an index of the few rules that matter for text. To load and read an article of 220,000 characters takes 18 ms of CPU time instead of 110, a page with 3,000 CSS rules 18 instead of 264.
- **Cheap extraction**: `extract` reads all texts that it is asked for in one walk. 500 cards with five fields each take 3.4 ms instead of 4.4.

### Security
- Pages could write to the standard output of `chromia-mcp`, and so send answers in the name of the server.
- The sanitizer of the preview let scripts and event handlers through that were hidden in end tags and comments.
- `EventSource` connected past the proxy of its session, and with the headers and the TLS handshake of another browser.
- A program that uses the library and has two pages on one thread sent the requests of the older one with the cookies and through the proxy of the newer one. Each page asks with its own client now. The servers and the SDKs were never concerned, as each of their tabs has a thread of its own.
- An answer with a made-up `Content-Length` ended the whole process, and one with an endless line in the place of the size of a chunk filled its memory.
- The V8 snapshot cache trusted any file with the right name in the shared directory for temporary files, and could be one of an older version.
- One style sheet with endless nesting, or with a cascade layer whose name has very many parts, ended the whole process. CSS nests up to 100 levels now, and what is deeper is left out.
- The cache of style sheets told a page from the time a sheet took whether another session had loaded it. All sessions share a sheet once three of them have brought it. The limit of 16 MB holds for the memory that sheets take, and no longer for the length of their text.
- A selector with many parts kept a core busy for ever, and neither a timeout nor the end of the session stopped it. Matching takes linear time now, and ends with the script that asks.

### Fixed
- **One page no longer ends or blocks the others**: scripts that never end or that use up their memory are stopped wherever they run, and so are workers and connections whose page is gone. A listener that is ended no longer silences its worker or socket for good, and synchronous requests end with their script. A page goes on when one of its frames was stopped. Pages with 100,000 nested elements, a list of 150,000 items or a rejected promise in a frame no longer end the process.
- **Tabs of a session no longer wait for each other for ever**: a module that a page had asked for could get the next turn for the cookies while the page stood still between two commands. Then no tab of the session answered any more.
- **Challenge look-alikes**: a plain "403 Forbidden" page kept a core busy until the timeout. It is returned after 0.24 s.
- **Changes of a document as in Chrome**: markup is parsed for the element that it is written into, declared shadow trees and XML are supported, and every way to change a tree informs observers, custom elements and waiting scripts, in the order of the standard. What a script in the head writes with `document.write()` is shown in the body, and what an `async` or deferred script writes goes nowhere unless it opens the document first. `TreeWalker` and `NodeIterator` follow the standard, which sanitizers such as DOMPurify rely on.
- **Documents that a client writes**, as `page.setContent()` of Playwright does, run their scripts and modules in the order of Chrome, each when the style sheets before it count. The client hears when the document is opened, parsed and loaded, and of shadow trees and templates in `DOM.describeNode`.
- **Scripts that scripts add**: the `load` event of the page waits for them, also when they add further ones as RequireJS does, but for none of them longer than five seconds. It comes early enough for an application that begins with it. Modules with `async = false` are loaded side by side, and one that throws hears `load`, since it was loaded. What stands behind a script that never ends still runs. A `<link>` is loaded when it has become one of a style sheet, and an alternate one or one for print holds nothing up.
- **Requests of scripts**: `fetch()`, `XMLHttpRequest` and images get binary answers as the server has sent them. Until now every byte that is no text was lost. `abort()`, a `timeout` and the end of the page end a request, which otherwise went on until the server had answered. The end of the page also ends the loading of its modules, for which the next page of a pool used to wait. A failed `fetch()` has the message that applications compare, `Failed to fetch`, and one that the `Content-Security-Policy` refuses fails instead of giving an empty answer. Images are held to `img-src`, and have the size of their file in every format.
- **Event streams** give their events while they go on, begin again where they were when the connection is lost, and take nothing for a stream that is none, as in Chrome. Until now a page heard of all events at once when the stream had ended.
- **Inline modules that scripts add** run under a `Content-Security-Policy` where a nonce, a hash, `'strict-dynamic'` or `'unsafe-inline'` allows them. Until now only a policy that names `data:` did.
- **State that scripts attach to elements** (properties, `on…` handlers, fields of custom elements) survives a garbage collection.
- **Addresses as in Chrome**: `<base href>`, `popstate` and `hashchange`, `history.back()`, `location.hash`, `document.baseURI`.
- **Timers as in Chrome**: each callback is a task with its own microtasks, nested timers wait at least 4 ms, and all animation frames of a window come together.
- **Modules**: `blob:` and JSON modules, imports in workers, Chrome's error messages, an import map for each page.
- **Waiting**: `wait_for` took a function that throws, or an `async` one, for true. What `navigate` waits for may be on the page to which the first one leads, also if that takes longer than a moment. Pages with a large head and a short body were returned without what their scripts had done.
- **The page stays** when it leads to a download or to an answer without content. It sees the cookies that came with it, and can still lead elsewhere. It also stays when nobody answers, and when the address is none of a document, as `mailto:` or `javascript:void(0)`.
- **WebSockets** end when the server has answered, with its code and reason. A server that closes gets an answer, and one whose page goes away the code 1001. While a page stands still, 16 MB of messages from each socket and worker wait for it at most.
- **Messages** of workers, sockets, event streams, ports and channels are trusted events, and a worker gets its first one when the microtasks of its script have run.
- **Layout** missed what scripts changed in an element that they had taken out of the page and put back at the same place, and what a class or a state above an element means in selectors such as `nav:not(.open) .menu`, `[class*="wide"] p`, `details:open p` or `:lang(de) p`.
- **Selectors as in Chrome**: rules with `:before` and `:after` were dropped together with all others of their list, such as `*, *:before, *:after { box-sizing: border-box }`. `:has(> x)`, `:lang()`, `:dir()`, `&`, lists with unknown parts in `:is()` and namespaces were wrong, and selectors such as `p]` were valid. All 558 selectors compared give the answers of Chrome 159, in queries and in style sheets.
- **Style sheets with mistakes** lose only what is wrong, as in Chrome. One `*zoom: 1`, a stray `;` or a surplus `}` took all following rules with it.
- **Borders and lengths**: a `border` with a part that is none, such as `1px solid 3`, is left out instead of taking away the one before it. One whose width is a variable, as in Bootstrap, counts as 1px wide and no longer as 3, and in `border-width: 0 0 var(--width)` each side gets its own part. `1e999px` is a very long length and no mistake, and `100dvh`, `100svh` and the like are as long as `100vh`.
- **Computed values**: `margin: 0` gives `0px`, a transparent color `rgba(0, 0, 0, 0)`, and `margin: 0 auto` the pixels that the layout uses.
- **Extraction** reads elements, attributes and visible texts from the document itself. Until now it called functions such as `querySelector()` that a page can replace, so scripts could notice it and answer in its place. Markup, values and boxes are still asked of the elements.
- **Text as a person sees it**: `innerText`, the text of pages, of extracted fields and of located elements leave out what style sheets hide, show the content of shadow trees in its place, and have the lines of Chrome. `offsetParent` follows the standard. In a `style` attribute, `!important` wins over a later declaration.

### Changed
- `Page::url()` returns a `String`, and the address that scripts have set.
- `HttpClient::cookies()` and `SharedSession` hold a `std::sync::Mutex`, and `set_cookie_str_sync` and `set_shared_cookie_sync` always succeed, so they return nothing.
- `navigate_with_options` and `tab_navigate_with_options` of the hosts take `NavigateOptions` in the place of four values.
- `stylesheet_collector::{find_stylesheets, collect_head_resources}` and `iframe::find_iframes` take the address of the page and return absolute addresses. `ChildIframe::{from_url, from_srcdoc}` take a limit for the scripts of the frame.
- `css_parser`: a `QualifiedRule` holds the tokens of its selectors as `prelude`, and a `Declaration` its `text`.
- `css_selectors`: clones of a `Selector` share its parts, so `Selector::new` takes an `Arc`. `SimpleSelector::Attribute` holds a box, and `PseudoClass` has no `from_ident`. `nth` is private.
- Gone, as nothing used them any more: `module_loader::{set_document_url, current_document_url, register_import_map_json}`, `internal_state::{base_url, set_base_url, pending_scripts}`, `BrowserJsRuntime::set_pending_scripts`, `WebIdlStore::capture_deno_core_fn` and the ops of the old timers, of `fetch()`, `XMLHttpRequest` and cookies.
- `fetch_ext::FetchState` is shared by the runtime of a page and the loader of its modules: `client()` and `set_client()` replace its field, and `with_profile` and `init_fetch_client` are gone, as is the public `module_loader::BrowserModuleLoader`.
- `script_runner::DecodedDataUri` holds the bytes of its `body`.

## [0.3.4] - 2027-01-01

> Deep engine fast-boot, incremental CSS/DOM/layout, and streaming network overhaul delivering `3.27×` faster local navigation, `3.02×` faster 20-tab concurrency (`238.9 pages/sec`, `5.17×` faster than Chrome 159), `6.65×` faster heavy SPA scroll loops than Chrome 159, `3.17×` lower Wikipedia CPU, and a permanent zero-dependency benchmark regression harness.

### Added
- **Permanent In-Repo Benchmark Regression Harness (`benchmarks/`) & Nightly CI Guard**: Added zero-dependency Python stdlib benchmark suite (`benchmarks/chromia_bench.py`) supporting `chromia-only` and `compare-chrome` modes, Scenarios A–E, hardware-annotated `benchmarks/baseline_v0.3.3.json`, Markdown delta reporting with `--fail-on-regression <pct>`, and `nightly` branch CI gating in `.github/workflows/ci.yml`.

### Performance
- **Deep V8 Fast-Boot via Lazy WebIDL Installation**: Deferred 347 rarely-touched WebIDL interface groups (353 entries) behind spec-compliant V8 lazy data properties (`SetLazyDataProperty`) with full descriptor, prototype, `[SecureContext]`, Worker, and stealth parity, dropping release `BrowserJsRuntime` cold-boot to `3.30 ms` median (`1.81 ms` lazy install + `1.62 ms` `JsRuntime::new`) and cutting cold-to-first-page latency by `32.4%` (`80.86 ms → 54.66 ms`).
- **Per-Stylesheet LRU CSS Cache & Compiled `getComputedStyle` Fast-Path**: Added bounded content-hashed `SheetCache` (eliminating repeated whole-document CSS reparsing across mutations and navigations) and a lazy full-property bucketed `CompiledCssomIndex` + epoch-validated `ComputedStyleCache` with unified CSS Cascade Level 5 `@layer` ordering across document and `adoptedStyleSheets`.
- **Single-Pass HTML CSP Parse & Live Chunk-Streaming `<head>` Preload**: Eliminated duplicate `csp_parse_html` full-document parses on cold and warm navigation, added chunk-boundary-safe `HtmlPreloadScanner`, and wired live HTTP/1.1 & HTTP/2 decompressed chunk streaming (`StreamingPreloadController`) so `<link rel="preconnect">`, stylesheets, scripts, and `modulepreload`s fire with strict `<head>`-complete CSP enforcement and zero duplicate wire hits while HTML is still downloading.
- **Profile-Scoped BoringSSL TLS Session Tickets & V8 Bytecode Cache**: Wired single-use RFC 5077/8446 TLS session resumption strictly scoped per `HttpClient`/`ConnectionPool` (zero cross-profile/proxy leakage) and a bounded `v8::ScriptCompiler::CachedData` LRU cache for classic scripts and ES modules (`CHROMIA_NO_CODE_CACHE=1` opt-out).
- **Direct OOF Incremental Layout & Indexed DOM/Selector Queries**: Added lazy rank-ordered `DomQueryIndex` (`#id`, tag, class, and fast-path selector narrowing), direct out-of-flow (`position: absolute|fixed`) incremental attach/detach in `LayoutEngine`, granular `Node.normalize()` / `BecameHidden` invalidation, and O(depth) detached-element `getBoundingClientRect()`/`getClientRects()` short-circuits.

### Verified Impact
- **Local Benchmarks (`chromia-server` vs `v0.3.3` / Chrome 159)**: Static nav (`B1`) `30.96 ms → 9.47 ms` (`3.27×` vs `v0.3.3`, `1.84×` faster than Chrome 159); heavy SPA nav + 20× scroll/mutation/`gBCR` (`B2`) `142.38 ms → 102.44 ms` (`6.65×` faster than Chrome 159, step p50 `3.27 ms` = `10.21×` faster); 500-card native `/extract` (`B3`) `22.66 ms → 5.71 ms` (`3.97×` faster); 20 concurrent tabs (`D`, `33,720` live nodes) `252.54 ms → 83.71 ms` (`238.92 p/s`, `3.02×` faster than `v0.3.3`, `5.17×` faster than Chrome 159 at `200.90 MB` Peak PSS = `3.21×` less memory).
- **Real Web & Heavy SPA**: Wikipedia (`C3`) CPU dropped `950 ms → 300 ms` (`3.17×` less than `v0.3.3`, `2.10×` less than Chrome 159) and Peak PSS `188.99 MB → 158.40 MB`; live logged-in SPA (`E`) nav dropped `22.33 s → 9.74 s` (`1,640 ms` CPU = `2.49×` less than Chrome 159) and single `700 px` scroll dropped `141.39 ms → 22.68 ms` (`6.23×` faster than `v0.3.3`, `2.13×` faster than Chrome 159).

## [0.3.3] - 2027-01-01

> Major native page-load, layout, Canvas 2D, and RPC latency release delivering `29×` faster live `POST /evaluate_json` RPC on logged-in `x.com/home` (`55.16 ms → 1.89 ms`), `26.6×` faster Canvas 2D `fillText`, `4.8×` faster heavy SPA scroll loops than Chrome 159, and a permanent zero-overhead opt-in profiler (`CHROMIA_PROFILE`).

### Added
- **Permanent Zero-Overhead `CHROMIA_PROFILE` Profiler**: Opt-in `CHROMIA_PROFILE=1|text|json|cpu|full|json+cpu` instrumentation capturing page-load phases, V8 ops, event-loop ticks, and network timings alongside a built-in V8 1 kHz `CpuProfiler` (zero runtime overhead when disabled).

### Performance
- **Zero-Sleep Inter-Script Drain & Parallel Resource Prefetch**: Replaced inter-script sleeps with zero-sleep ready-draining and added parallel `<link rel="preconnect">`, `modulepreload`, and `preload` prefetching backed by an ABA-safe per-`HttpClient` cache.
- **Thread-Local Canvas 2D Text Cache**: Cached Skia/rustybuzz/fontdb text shaping and typeface lookups per thread, accelerating Canvas 2D `fillText` by `26.6×`.
- **OOF-Aware `<body>` Incremental Layout & Scoped Ancestor Invalidation**: Extended incremental layout reconciliation to handle out-of-flow `<body>` descendants and scoped ancestor structural/sibling invalidations, accelerating live `x.com/home` DOM mutation + `getBoundingClientRect()` by `21.5×` (`8.60 ms → 0.40 ms`, down to `0.25 ms` with RPC fixes).
- **Lean Pointer Motion & Challenge-Only Ambient Humanize**: Switched pointer movement to 1:1 `fire_move_pair` dispatch and restricted ambient ~42 Hz humanization exclusively to challenge states.
- **Zero-Sleep `drain_ready()` Post-Command Flush & Condvar `V8DeadlineWatcher`**: Replaced the unconditional `50 ms` post-command/cross-tab `run_until_idle` sleep with zero-sleep `drain_ready()` microtask/cross-tab flushing and replaced the `20 ms` `V8DeadlineWatcher` polling loop with a `Condvar` wakeup (`~10 µs` teardown), cutting live `x.com/home` `POST /evaluate_json` RPC from `55.16 ms` to `1.89 ms` (`29.2×` faster) and heavy SPA 20-step scroll loops from `556.8 ms` to `142.4 ms` (`4.78×` faster than Chrome 159).

## [0.3.2] - 2026-12-31

> Browser-grade incremental layout and selector engine overhaul delivering `35×` faster single-mutation layout rebuilds and `6.5×–9.3×` faster humanized scrolling on heavy virtualized SPAs (bringing logged-in `x.com/home` humanized scrolls well under 1 second with zero stalls).

### Performance
- **Compiled Bucketed Layout Rule Index & Ancestor Bloom Pre-Filtering**: Replaced linear stylesheet scans with a compiled rule index partitioned by ID, class, tag, attribute, universal, and parent-anchored direct-child buckets stored in a flat contiguous `bucket_entries` arena with unified single-probe `KeySlot` lookups, an exact 256-bit `AncestorMask` with an overflow-safe secondary Bloom filter (`0%` false negatives), and zero-dependency `FxBuildHasher` / `DenseBitSet` / dense `NodeId` `Vec` tables in `LayoutEngine`.
- **Zero-Allocation Direct `ResolvedTaffyStyle` Pipeline**: Resolved matched stylesheet and inline declarations directly into `ResolvedTaffyStyle` during single-pass tree traversal with LIFO pre-collected parent candidates, eliminating intermediate `HashMap<PropertyId, CssValue>` allocations.
- **Persistent `BudgetedLayoutTree` & Incremental Dirty-Subtree Restyle**: Retained Taffy layout trees across DOM mutations with slot recycling, associative layout cache invalidation, Blink-style `StyleInvalidationFlags` (covering compound-anchored `:has()`, sibling, structural, `:empty`, and ancestor-mask dependencies), dirty-subtree incremental restyle in `LayoutEngine`, and granular WebIDL DOM/CSSOM dirty hooks (`style_epoch` O(1) stylesheet tracking plus selective paint-only, attribute, `classList`, text, child-list, and move invalidation).
- **Zero-Allocation `:has()` & Deferred Complex Pseudo-Class Matching**: Evaluated `:has()` with zero-allocation descendant traversal and deferred complex `:not()` / `:is()` / `:where()` checks behind fast local checks with early-exit child/of-type pseudo-classes.

### Verified Impact
- Live logged-in `https://x.com/home` (`6,801` CSS rules, `3,600+` DOM nodes): single DOM mutation + `getBoundingClientRect()` dropped from `438.4 ms` to `12.4 ms` (`35.4×` faster); 12-step humanized scrolls dropped from `4,996 ms` / `7,100 ms` (and `>10 s` timeouts) to `770 ms` / `761 ms` (`6.5×–9.3×` faster, `0` slow `>= 50 ms` calls).

## [0.3.1] - 2026-12-31

> Scroll & layout hotfix eliminating the post-scroll `getBoundingClientRect()` / CSSOM stall on heavy SPAs, adding clip-aware CSSOM View `scrollHeight` / `scrollWidth` overflow computation, and fixing warm-reuse `window.onerror` restoration and cross-OS test server stability.

### Performance
- **O(1) `position: fixed` Subtree Tracking (`LayoutEngine`)**: Tracked `fixed_subtree_nodes` and `fixed_taffy_nodes` directly inside `LayoutEngine` during tree construction and returned fixed-subtree membership alongside element geometry, eliminating V8 `getComputedStyle` ancestor walks on every `getBoundingClientRect()`, `getClientRects()`, and `scrollIntoView()` call when `scrollY > 0` (cutting post-scroll `getBoundingClientRect()` on heavy SPAs such as X.com from `323 ms` to `< 0.1 ms` per call and turning humanized multi-step scrolls from 10 s timeouts into `516–804 ms`).
- **Property-First CSSOM Rule Filtering & Stylesheet Source Caching**: Checked `rule.declarations.get(property)` ahead of selector matching with specificity pruning in `style_engine`, and cached parsed stylesheet rule sets in `DomState` keyed by stylesheet sources and `MediaEnv` so non-stylesheet DOM mutations during scrolling no longer re-parse multi-thousand-rule stylesheets.

### Fixed
- **Clip-Aware CSSOM View `scrollHeight` / `scrollWidth`**: Computed full overflowing descendant bounds for `scrollHeight`, `scrollWidth`, and `max_scroll_y` while honoring per-axis `overflow: hidden | clip | scroll | auto` clipping on descendants and preserving `<body>` viewport scroll propagation, ensuring `scroll(to_bottom=True)` and scrollable bounds work accurately on `height: 100%` SPAs.
- **Warm-Reuse `window.onerror` Handler Restoration**: Fixed `stealth_cleanup` global reset so engine-installed baseline `on*` handlers (such as `window.onerror`) are restored cleanly across `Page::reset_for_reuse()` even when cleared to `null` by prior page cleanup.
- **Toolchain & Cross-OS CI Stability**: Resolved new Rust 1.101 Clippy lints (`needless_bool`, `collapsible_match`) and configured accepted local test-server sockets to blocking mode with explicit write shutdowns for macOS and Windows reliability.

## [0.3.0] - 2026-12-31

> Native V8 `evaluate_json`, fluent `Locator` & ABA-proof `ElementHandle`, zero-eval batch structured `extract`, strict V8 `OwnedIsolate` LIFO teardown, Tailwind CSS v4 & DOM layout fixes, and full Chrome 160 WebIDL / CSSOM / WebGL 2.0 / anti-bot detector parity across Rust, REST/WS, MCP, Python, and Node.js.

### Added
- **Native V8 `evaluate_json`**: In-memory V8 JSON evaluation using `v8::Private` slots with zero global or `Symbol.for` footprint, full Promise awaiting, and deadline-watcher preemption across Rust, REST/WS, MCP, Python, and Node.js.
- **Fluent `Locator` & ABA-Proof `ElementHandle`**: Stateless CSS/nth/filter locators (`count`, `inspect`, `scroll_into_view`, `click`, `hover`, `type`, `press`, `select_option`, `wait_for`, `resolve_handle`) and DOM-generation-validated `ElementHandle`s with strict-mode (`409 strict_mode_violation`) and stale-element (`409 stale_element`) enforcement across all surfaces.
- **Zero-Eval Batch Structured `extract`**: Single-shot declarative extraction of text, HTML, attributes, properties, and nested item lists directly from the Arena DOM without V8 evaluation overhead.
- **Cross-Surface Control Plane & SDK Parity**: Expanded REST `/api/v1` (85 paths / 95 operations, OpenAPI 3.1.0), WebSocket JSON-RPC (68 methods, Draft 2020-12 schema), MCP server (`chromia-mcp`, 16 tools), Python SDK (`chromia`), and Node.js N-API SDK (`chromia-browser`) to expose `evaluate_json`, `extract`, `Locator`, and `ElementHandle`.
- **Chrome 160 CSS, CSSOM & ES Module Support**:
  - Full 69-key `CSS` namespace (`CSS.registerProperty`, `CSS.escape`, spec-compliant 1-arg/2-arg `CSS.supports` with `selector()`/`font-tech()`/`font-format()`, Typed OM unit factories returning `CSSUnitValue`, `[SameObject]` `CSS.highlights`, and `CSS.paintWorklet`).
  - CSSOM `@layer` (`CSSLayerBlockRule` / `CSSLayerStatementRule`) and `@property` (`CSSPropertyRule`) rules, live `document.adoptedStyleSheets`, 456 Chrome Blink computed-style properties with 42 resolved CSS System Colors, and per-runtime `<script type="importmap">` (`imports` and `scopes`) ES module resolution.
- **Chrome 160 Window, Navigation, Document & Navigator APIs**:
  - Native `[SameObject]` `window.navigation` singleton (`Navigation`, `NavigationHistoryEntry`, `NavigationCurrentEntryChangeEvent`, `NavigationTransition`, `NavigationDestination`) synchronized with `history` and `location`, plus iframe `location.ancestorOrigins`.
  - Live DOM-ordered `window.length` & `window[0..N]` via `WindowProperties`, `EventTarget.prototype` inheritance on `window`, `window.onerror`/`ondevicemotion`/`ondeviceorientation`, HTML5 transient/sticky `UserActivation` (`navigator.userActivation.{isActive, hasBeenActive}`), `document.timeline` (`DocumentTimeline`), `document.pictureInPictureEnabled`, `Document.parseHTMLUnsafe`, `Element.prototype.{setHTMLUnsafe, getHTML}`, `[SameObject]` `navigator.storageBuckets`, and AV1 codec support in `HTMLMediaElement.prototype.canPlayType`.

### Fixed
- **Strict V8 `OwnedIsolate` LIFO Teardown**: Enforced strict Last-In-First-Out V8 isolate teardown across `chromia-mcp`, `PagePool`, and `ChildIframe` trees, preventing V8 isolate-stack unwinding crashes during concurrent multi-page and multi-frame lifecycles.
- **Tailwind CSS v4 & DOM Layout Fidelity**: Isolated pseudo-element selectors (`::before`, `::after`, `::placeholder`, `::backdrop`), added `lh` / `rlh` font-relative length units, fixed `<details>` / `<summary>` disclosure and `<fieldset disabled>` form semantics, improved SVG presentation attribute handling, and corrected `Element.prototype.scrollIntoView` geometry.
- **Anti-Bot & Chrome 160 Engine Parity**:
  - Kept V8's built-in `Function.prototype.toString` pristine across Window, iframe, and Worker realms and moved Chrome stack formatting onto `v8::Isolate::set_prepare_stack_trace_callback` (removing `Error.prepareStackTrace` leaks).
  - Isolated `Intl` (`DisplayNames`, `ListFormat`, `Segmenter`, `DurationFormat`) and prototype (`toLocaleString`, `localeCompare`) formatting to the active `StealthProfile` locale across Window, child iframe, and Dedicated/Shared Worker realms under non-English host locales.
  - Added OS-coherent local font validation to `FontFace.prototype.load()`, initialized `document.fonts.size === 0` on blank documents, and switched `Page::content()` to direct zero-V8 Arena DOM serialization.
  - Corrected WebGL 1.0 & 2.0 `getParameter()` enum mappings (`MAX_VARYING_VECTORS`, `MAX_FRAGMENT_UNIFORM_VECTORS`, `DEPTH_BITS`, `STENCIL_BITS`), populated all WebGL 2.0 limits, implemented full WebGL 1.0 `WEBGL_draw_buffers` (returning `null` on WebGL 2.0), and removed desktop iOS `WEBGL_compressed_texture_pvrtc` and deprecated `webkitAudioContext` / `webkitOfflineAudioContext` aliases.
  - Added dynamic `[SameObject]` `performance.{memory, timing, navigation}` with monotonic `0.1 ms` `performance.now()` coarsening, aligned macOS and Linux desktop `outerHeight <= availHeight < screen.height` viewports, and aligned `window.chrome` (`configurable: true`), `chrome.csi()`, and `chrome.loadTimes()` with real Chrome.
  - Implemented Chrome-accurate `history.{pushState, replaceState}` sliding-window flood throttling (200 calls / 10 s silent no-op), `UserActivation`-gated `window.open()` popup blocking, `matchMedia` `dppx` and cumulative `color-gamut` evaluation, and in-place `document.write()` / `writeln()` insertion relative to `document.currentScript`.
  - Fixed detached `<iframe>` returning `null` for `contentWindow`/`contentDocument`, async `load` dispatch for dynamic `<iframe srcdoc>` / `about:blank`, broken/valid `<img>` `error`/`load` lifecycle + `EncodingError` `decode()` rejection, Dedicated/Shared Worker `WorkerGlobalScope.prototype` property placement, and Chrome `PermissionStatus.name` normalization in `navigator.permissions.query()`.

## [0.2.2] - 2026-12-31

> Full 5-platform distribution across Linux `x86_64`/`aarch64`, macOS `arm64`/`x64`, and Windows `x64` for PyPI (`chromia`), npm (`chromia-browser`), and GitHub Release binaries (`chromia-server` + `chromia-mcp`), plus a complete bilingual EN/zh-CN documentation overhaul.

### Added
- **Native Linux `x86_64` & `aarch64` Python Wheels (PyPI)**: Added `manylinux_2_35_x86_64` and `manylinux_2_38_aarch64` `cp38-abi3` wheels built directly against prebuilt V8 158 (`v8_monolithic_for_shared_library=true`) with `auditwheel` + `patchelf` repair, bringing PyPI coverage to all 5 platforms.
- **Native Linux `x64` & `arm64` Node.js Packages (npm)**: Added `chromia-browser-linux-x64-gnu` (glibc 2.35+) and `chromia-browser-linux-arm64-gnu` (glibc 2.39+) optional dependencies with automatic glibc/musl detection, bringing npm OIDC Trusted Publishing to all 6 packages (5 platform binaries + main package).
- **5-Platform Slim Production GitHub Release Binaries**: Upgraded `.github/workflows/release.yml` to build default-feature `chromia-server` and `chromia-mcp` binaries across Linux `x86_64`/`aarch64`, macOS `arm64`/`x64`, and Windows `x64`, packaged with `LICENSE`, `THIRD_PARTY_NOTICES.md`, and deterministic `SHA256SUMS.txt`.
- **Bilingual EN / zh-CN Documentation Overhaul**: Reorganized `docs/` by topic, module, and architecture (`getting-started/`, `guides/`, `architecture/css/`, `reference/`, shared `api/`) with an exact 28 EN ↔ 28 `docs/zh-CN/` mirror and architecture-first terminology.

### Changed
- Gated `.github/workflows/release-crates.yml` to PR dry-runs and explicit manual `workflow_dispatch` so `v*` tag releases never fail when `CARGO_REGISTRY_TOKEN` is unset.

## [0.2.1] - 2026-12-30

> Patch release validating end-to-end OIDC Trusted Publishing (with provenance
> attestations) for both npm (`chromia-browser` + 3 platform packages) and PyPI
> (`chromia`).

### Changed
- Synchronized workspace, Python (`chromia`), Node.js (`chromia-browser` +
  platform packages), and OpenAPI/WS schema versions to `0.2.1` for OIDC
  Trusted Publishing validation on npm and PyPI.

## [0.2.0] - 2026-12-30

> First Chromia release on Rust 2024, Chrome 160 / V8 158, Zero-JS native
> WebIDL bindings, multi-tab isolation, full browser automation across
> Rust/REST/WS/MCP/Python/Node.js, formal API schemas, and `MITNC-1.1` licensing.

### Added
- **Engine & Runtime**: Upgraded to Rust 2024, Chrome 160 fingerprints, and V8
  158 (`deno_core`), replacing legacy injected JS shims with Zero-JS native
  WebIDL Rust bindings and full W3C Media Source Extensions (`MediaSource` /
  `SourceBuffer` / `URL.createObjectURL(MediaSource)`) lifecycle support.
- **Multi-Tab Context & Networking**: Isolated multi-tab `BrowserContext`
  (`Tab` / `TabInfo`), parallel async HTTP/2 with request single-flight,
  pure-Rust HTTP interception/capture/mocking + V8-free `request()` (`HttpOnly`
  cookie sharing), and per-instance cross-tab immutable `SubresourceCache`.
- **Full Browser Automation** (across Core, Host, REST `/api/v1`, WebSocket
  JSON-RPC, MCP, Python SDK, and Node.js SDK):
  - Humanized pointer, keyboard & form interactions: native `hover`, `press`
    (shortcuts, modifiers, literal Space `" "`), and `select_option`.
  - WebSocket bypass frame capture, `wait_for_ws_frame`, and URL blocking rules.
  - Native `<input type="file">` `FileList` injection and download stream
    capture (`downloads`, `wait_for_download`, `clear_downloads`).
  - Unified same-origin and cross-origin `<iframe>` enumeration and targeting
    (`frames()`, `frame(...)`, including full interaction and upload parity
    inside frames).
- **SDKs & Developer Experience**:
  - Python SDK (`chromia`, Python 3.8+ `cp38-abi3` wheels via OIDC Trusted
    Publishing) with sync/async facades, typing stubs, `eval_json`, and scoped
    `capture()` / `capture_ws()` context managers.
  - Native Node.js SDK (`chromia-browser`, `napi-rs` CJS/ESM + `.d.ts` + OIDC
    release workflow) with full automation and ergonomic sugar parity.
  - Formal OpenAPI 3.1 control-plane specification (`docs/openapi.yaml`) and
    WebSocket JSON-RPC JSON Schema (`docs/ws-schema.json`), plus bilingual
    `README.md` / `README.zh-CN.md`.

### Changed
- Adopted `MITNC-1.1` (`LicenseRef-MITNC-1.1`) in root `LICENSE` while
  preserving upstream `browser_oxide` attribution and notices verbatim in
  `THIRD_PARTY_NOTICES.md`.

### Fixed
- Eliminated remaining CodeQL `rust/uncontrolled-allocation-size` alerts in
  `net/policy.rs` and `net/capture.rs` by removing redundant `Vec::with_capacity`
  pre-allocations after explicit bounds checks.
- Ensured `python/tests/test_sugar.py` avoids global `sys.path` mutation at
  import time so offline sugar tests coexist cleanly with compiled wheels.

## [0.1.3]

> Lands the `deno_core` 0.408 bump deferred from 0.1.2 — a V8 isolate must now be
> constructed inside an entered tokio runtime or the process aborts — and makes
> the V8 heap ceiling environment-tunable.

### Fixed
- **A V8 isolate constructed outside a tokio runtime aborted the process**
  ([#37](https://github.com/yfedoseev/browser_oxide/issues/37)). `deno_core`
  0.408 captures `tokio::runtime::Handle::try_current()` when it registers an
  isolate and spawns V8's *delayed* foreground tasks — GC memory-reducer work —
  on that handle; with no handle it prints a diagnostic and calls
  `std::process::abort()`. The synchronous constructors
  (`BrowserJsRuntime::new` / `with_profile` / `with_options`) are public API
  callable from a plain `fn main` or a `#[test]`, so they now enter a
  process-lifetime fallback runtime when the caller has none. Applies to both
  the page and worker realms.

  Worth being precise, because it shaped the 0.1.2 release: the abort is
  **not** debug-gated and **not** platform-specific. Release builds passed only
  while V8 happened not to post a delayed task inside the window under test —
  i.e. a latent production abort, which is why the bump was held back from
  0.1.2 rather than shipped. Reproduced on Linux, macOS and Windows.

### Added
- **Environment-tunable V8 heap limits.** The right ceiling is a property of
  the deployment, not of the engine, and the previous hard-coded 4 GB silently
  over-committed small containers.
  - `BROWSER_OXIDE_HEAP_MAX_MB` — default `4096` (4 GB)
  - `BROWSER_OXIDE_HEAP_INITIAL_MB` — default `1024` (1 GB)

  Unparseable or zero values fall back to the defaults with a warning rather
  than failing; an initial above the ceiling is clamped, since V8 rejects that
  pairing. Both are per-**isolate**, so a `PagePool` of N pages can commit up
  to N × the ceiling — see [`docs/CONFIGURATION.md`](docs/CONFIGURATION.md).

### Dependencies
- `deno_core` 0.404 → **0.408** (V8 149.2.0 → 149.4.0), the bump deferred from
  0.1.2.

### Changed
- CI runs `cargo test` with `--nocapture`. Not cosmetic: libtest captures each
  test's output and replays it only on failure, so when a test *aborts* the
  reason dies with it. That is why #37 first surfaced as a bare
  `signal: 6, SIGABRT` with no diagnosis. Any future abort-on-construction
  would otherwise be undiagnosable from CI logs alone.

### Verified
- Canvas fingerprint byte-identical across the V8 bump —
  `examples/canvas_fp_probe.rs` reports `len=17502 fnv1a=5b1d42ee9bdc9713`, the
  same value as 0.1.1 and 0.1.2.
- Real-site regression vs `main`, 15 open sites, both engine paths: zero
  regressions; the warm-reuse fix from 0.1.2 still holds (pool 11/15 → 12/15).
- Full CI matrix green on ubuntu (stable/beta/nightly), macOS and Windows —
  including the debug jobs that previously aborted.

## [0.1.2]

> Fixes an unbounded V8 heap leak in `PagePool` warm reuse that was also silently
> corrupting render output — two real sites returned 9-byte bodies on the second
> page through the pool. Adds `Page::reset_for_reuse()`, refreshes the dependency
> tree, and clears two RUSTSEC advisories.

### Fixed
- **`PagePool` / warm reuse leaked V8 heap without bound**
  ([#33](https://github.com/yfedoseev/browser_oxide/issues/33)). Reusing a
  `Page` across navigations grew V8's live (non-collectable) heap by ~10 MB
  per page, eventually OOMing long batches. Every one of the engine's reapers
  was wired only to `Page::drop`, which a pool by definition never reaches,
  and the bootstrap JS keeps several registries scoped to the `JsRuntime`
  rather than to the document. Now reaped on reuse:
  - all registered event listeners (`__cancelAllListeners()` in
    `event_bootstrap.js`) — `window`-bound listeners were keyed against the
    one object that outlives every navigation, so their closures pinned the
    previous page's entire object graph, and `_nodeListeners` was a strong
    `Map` that was never pruned at all;
  - the DOM node-wrapper cache, scroll state, `MutationObserver` registry,
    and iframe/frame registries (`__resetDomRegistries()`);
  - custom-element definitions (`__resetCustomElements()`);
  - globals the page hung off `window` (`__resetPageGlobals()`), diffed
    against a baseline the engine marks before any page script runs.
- **Warm reuse misfired the previous page's handlers on the new document.**
  `_nodeListeners` and the node-wrapper cache are keyed by `nodeId`, and node
  IDs restart at zero when `replace_dom` swaps the document — so the old
  page's listener for node 42 fired on the new page's node 42, and the new
  page's node could be handed the old page's wrapper (with its expandos).
  Fixed by the same reset.
- **Custom elements could not be re-defined across a warm navigation.**
  `customElements.define()` for a name the *previous* page had registered was
  a silent no-op, so the new page's class never upgraded.
- `Page::navigate_warm` left `__keepLongTimersRefed` set after a challenge
  page, pinning long timers on every subsequent navigation of that `Page`.
- **The CDP protocol server leaked the same way.** `Page.navigate` swaps the
  document with `reload_html` on a `Page` the session keeps alive for its
  whole lifetime, so it accumulated the previous document's state for as long
  as a client stayed connected. It now resets between documents.
- Page-assigned `on*` handlers (`window.onscroll = …`, `document.onclick = …`)
  survived reuse. These already exist as own properties at bootstrap, so a
  key-set diff cannot see the assignment; handler *values* are now snapshotted
  at baseline and restored, which clears page assignments while preserving the
  engine's own `window.onerror` instrumentation.

### Added
- `Page::reset_for_reuse()` — public, bundles every cross-navigation reaper
  (timers, listeners, DOM registries, custom elements, page globals, orphan
  Workers, child iframe isolates). Consumers that hand-roll page reuse — e.g.
  calling `Page::reload_html` on a `Page` they keep alive — should call this
  between documents; `PagePool`, `Page::navigate_warm` and the CDP server
  already do.
- `Page::v8_heap_used_bytes()` and `Page::collect_garbage()` (also on
  `BrowserJsRuntime`) — lets pool operators verify heap health directly.
  Sample after each navigation; a healthy pool stays flat.

### Removed
- Dead `_listeners` registry in `event_bootstrap.js` (declared, never read).

### Dependencies
Closes [#32](https://github.com/yfedoseev/browser_oxide/issues/32) and
supersedes the open Dependabot PRs
([#22](https://github.com/yfedoseev/browser_oxide/pull/22)–[#31](https://github.com/yfedoseev/browser_oxide/pull/31)),
whose commits are cherry-picked here with authorship preserved.

- `deno_core` 0.403 → **0.404**. 0.408 was tried and reverted: it builds and
  passes the full suite in release, but **aborts (SIGABRT) during V8 isolate
  construction in debug builds on Linux** — `basic_js_execution`, which only
  builds a runtime and evaluates `1 + 2`, dies before printing a result. The
  bump needs a debug repro before it can land.
- `taffy` 0.8 → **0.12** (adds safe-alignment keywords).
- `skia-safe` 0.97 → **0.99**, `tokio-tungstenite` 0.27 → **0.30**,
  `webpki-root-certs` 0.26 → **1.0**, `brotli` 7 → **8**, `base64` 0.22 →
  **0.23**, `glow` 0.17 → **0.18** (behind the `webgl-render` feature).
- **`png` deliberately held at 0.17.** 0.18 merges `FilterType` +
  `AdaptiveFilterType` into one `Filter` enum, and while `Compression::Balanced`
  does map back to the same flate2 level, `Filter::Adaptive` is *not*
  equivalent to the `Paeth` + adaptive pair the canvas encoder uses. Measured
  on the standard FingerprintJS canvas sequence, 0.18 emits a 9,646-byte data
  URL where 0.17 emits 17,502 — i.e. a different canvas fingerprint for every
  page. Added `examples/canvas_fp_probe.rs` so this is checkable in one command
  before any future bump.

On [#32](https://github.com/yfedoseev/browser_oxide/issues/32): the reported
`deno_error` conflict is an artifact of how `cargo-outdated` probes. It
synthesizes a manifest requiring the latest of *everything simultaneously*,
which pairs `deno_core` 0.409 (whose own manifest pins `deno_error` **=0.7.1**)
against `deno_error` 0.7.3 — a combination that cannot resolve upstream and
does not exist in this workspace. It will keep recurring in the monthly
`outdated` workflow until `deno_core` catches up with `deno_error`.
- `sha1` and `sha2` 0.10 → **0.11**. These must move together: `sha2` 0.11
  pulls `digest` 0.11, which makes the in-scope `Digest` trait incompatible
  with a `sha1` still on `digest` 0.10.
- `adblock` 0.12 → **0.13** (optional `blocker` feature). Required an API port
  — `Engine::from_filter_set` → `new_with_filter_set`, `Request::new` gained a
  fourth argument, `BlockerResult.matched` → `should_block()`. Ported by
  [@Ran-Mewo](https://github.com/Ran-Mewo) in the SilvR-AI fork; adopted here
  with thanks. The `deny.toml` MPL-2.0 exception is name-based and still
  applies.
- `chrono` 0.4.44 → 0.4.45, `http2` 0.5.17 → 0.5.19, plus `cargo update` across
  the tree for all remaining semver-compatible upgrades.

### Security
Two advisories in the dependency tree are resolved by the `cargo update` above.
Neither is reachable through a public `browser_oxide` API, but both are worth
noting for anyone auditing the tree:

- **`quinn-proto` 0.11.14 → 0.11.16** — [RUSTSEC-2026-0185], remote memory
  exhaustion via unbounded out-of-order stream reassembly. This one sits in the
  HTTP/3 path, so it is reachable from a hostile server on an h3 connection.
- **`crossbeam-epoch` 0.9.18 → 0.9.20** — [RUSTSEC-2026-0204], invalid pointer
  dereference in the `fmt::Pointer` impl for `Atomic`/`Shared`.
- `anyhow` 1.0.102 → 1.0.104 also clears [RUSTSEC-2026-0190] (unsoundness in
  `Error::downcast_mut()`).

`deny.toml`: added documented ignores for [RUSTSEC-2026-0206] (`rustybuzz`) and
[RUSTSEC-2026-0192] (`ttf-parser`) — both *unmaintained* notices rather than
vulnerabilities, on the direct text-shaping stack, with no maintained pure-Rust
replacement. Dropped the now-stale `adler` ignore, which the `deno_core` bump
resolved.

[RUSTSEC-2026-0185]: https://rustsec.org/advisories/RUSTSEC-2026-0185
[RUSTSEC-2026-0204]: https://rustsec.org/advisories/RUSTSEC-2026-0204
[RUSTSEC-2026-0190]: https://rustsec.org/advisories/RUSTSEC-2026-0190
[RUSTSEC-2026-0206]: https://rustsec.org/advisories/RUSTSEC-2026-0206
[RUSTSEC-2026-0192]: https://rustsec.org/advisories/RUSTSEC-2026-0192
- CI actions: `actions/checkout` 4 → 6, `actions/upload-artifact` 4 → 7,
  `codecov/codecov-action` 4 → 7, `taiki-e/install-action` 2.49.40 → 2.81.11,
  `github/codeql-action` 4.36.0 → 4.36.2 (all SHA-pinned).

## [0.1.0] — 2026-06-13

> First open-source release of BrowserOxide — a from-scratch stealth headless
> browser engine in Rust: own HTTP/1+2+3 + BoringSSL TLS stack, V8 via
> deno_core, from-scratch CSS/DOM/layout/canvas, configurable browser-identity
> profiles, and a CDP-compatible debugging surface. Dual-licensed MIT OR Apache-2.0.

### Added
- From-scratch browser engine: HTML parser, arena-allocated DOM + Shadow DOM +
  iframes, CSS parser/selectors/values/cascade, layout, and Canvas 2D / WebGL
  rendering — no Chromium, no fork.
- Stealth networking stack: HTTP/1, HTTP/2, and HTTP/3 with Chrome-identical
  TLS ClientHello + HTTP/2 fingerprint via boring2 (Cloudflare BoringSSL fork).
- Native (not injected) browser fingerprint via configurable stealth profiles
  (Chrome 148 / Firefox 135 / Safari 18 desktop + mobile presets), loadable
  from YAML/JSON.
- JavaScript runtime on V8 (deno_core 0.403) with Web-platform APIs, workers,
  and an event loop.
- `ChallengeSolver` trait + `Page::navigate_with_solvers` hook for embedders;
  no per-vendor bypass code ships in the public crate (see `SCOPE.md`).
- Python bindings (PyO3), published to PyPI as `browser-oxide`.
- MCP server (`browser_oxide_mcp`) for AI assistants.
- CDP-compatible debugging/automation surface (Puppeteer/Playwright drop-in).

### Performance
- Single-process architecture: ~60–135 MB peak RSS per page vs a headless-Chrome
  process tree's 1–2 GB — roughly 15× lighter (see [`docs/MEMORY.md`](docs/MEMORY.md)).
- Warm `PagePool` amortizes V8 isolate + snapshot setup across navigations.

### Notes
- Anti-bot corpus: routed 118/126 commercially-protected sites to a real render
  in a same-machine, same-IP cleanroom run, with zero per-vendor bypass code
  (see [`docs/BENCHMARK.md`](docs/BENCHMARK.md)).
- **Python wheels ship for macOS (Apple Silicon + Intel) and Windows.** The Linux
  wheel is deferred to 0.1.1: the prebuilt V8 uses a local-exec TLS model that
  can't link into a `-shared` CPython extension, and a from-source rebuild isn't
  possible from the crates.io `v8` tarball. The Linux package will land via a
  sidecar (engine binary + thin Python client). The Rust crate and the MCP server
  are unaffected and support Linux, macOS, and Windows.

[Unreleased]: https://github.com/tiwe0/Chromia/compare/v0.3.4...HEAD
[0.3.4]: https://github.com/tiwe0/Chromia/releases/tag/v0.3.4
[0.3.3]: https://github.com/tiwe0/Chromia/releases/tag/v0.3.3
[0.3.2]: https://github.com/tiwe0/Chromia/releases/tag/v0.3.2
[0.3.1]: https://github.com/tiwe0/Chromia/releases/tag/v0.3.1
[0.3.0]: https://github.com/tiwe0/Chromia/releases/tag/v0.3.0
[0.2.2]: https://github.com/tiwe0/Chromia/releases/tag/v0.2.2
[0.2.1]: https://github.com/tiwe0/Chromia/releases/tag/v0.2.1
[0.2.0]: https://github.com/tiwe0/Chromia/releases/tag/v0.2.0
[0.1.0]: https://github.com/yfedoseev/browser_oxide/releases/tag/v0.1.0
