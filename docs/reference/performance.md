# Performance

> **Language**: English | [简体中文](../zh-CN/reference/performance.md)

An agent looks at a page for a moment and then waits for its model. So two things decide what it costs: the memory of a session that waits, and the CPU time of a page that loads.

<!-- table: node benchmarks/compare/report.mjs benchmarks/compare/results/NAME.json assets/benchmark -->
|  | Chromia | Lightpanda | Obscura | Chrome headless shell |
| --- | --: | --: | --: | --: |
| **CPU time for one page, ms** |  |  |  |  |
| short page | 9.0 | 3.0 | 3.5 | 56.0 |
| article | 15.5 | 8.0 | 26.5 | 96.0 |
| shop | 25.6 | 15.0 | 20.6 | 102.0 |
| **Time until its content is there, ms** |  |  |  |  |
| short page | 3.6 | 3.1 | 5.7 | 32.2 |
| article | 12.3 | 8.5 | 16.8 | 56.3 |
| shop | 11.0 | 12.7 | 16.4 | 45.0 |
| **Memory of open sessions, MB** |  |  |  |  |
| 20 short pages | 55 | 57 | 89 | 439 |
| 20 articles | 83 | 77 | 218 | 809 |
| 1 shop | 18 | 18 | 25 | 64 |
| 10 shops | 54 | 56 | 95 | 401 |
| 50 shops | 212 | 231 | 401 | 1,895 |
| **Other** |  |  |  |  |
| start and load a first page, ms | 23 | 32 | 22 | 130 |
| press a button and read the result, ms | 0.8 | 0.7 | 6.0 | 0.7 |
| 300 pages, 25 at a time, s | 0.8 | 0.6 | 1.0 | 5.9 |
<!-- /table -->

Medians of three runs on an Apple M2 with 8 cores, 16 GB and macOS 15.6, on 1 January 2027: Chromia 0.3.3 with the changes of [#1](https://github.com/tiwe0/Chromia/pull/1), Lightpanda 1.0.11, Obscura 0.3.0, and the headless shell of Chrome 159. The [results](../../benchmarks/compare/results/2027-01-01-apple-m2.json) have every number, and those of Chromia 0.3.3.

Compared with Chrome, Chromia keeps 50 sessions open in a ninth of the memory and loads a page with a quarter to a sixth of the CPU time. Lightpanda needs about as much memory as Chromia, and less CPU time: between a third and 60 % of it.

## What was measured

- The **short page** is like example.com. The **article** has 340 KB of text with links, tables and 1,500 CSS rules, like Wikipedia. The **shop** is a React app that fetches 200 products and renders them.
- All pages come from memory on the same machine, so the network plays no part. A page counts as loaded when its content is there.
- Every page gets a new session with cookies of its own.
- CPU time and memory include all processes of a browser, and the CPU time also what it does in the first five seconds after a page is there, such as collecting garbage. Memory is what the system would get back if the browser ended: the physical footprint on macOS, the proportional set size on Linux. It is read five seconds after the last command. Adding up the resident sizes (RSS) of Chrome's processes would count the memory that they share several times.
- Chromia runs as `chromia-manager` and is driven through its REST API, the others through the Chrome DevTools Protocol.

[benchmarks/compare/](../../benchmarks/compare/README.md) has the programs and says how to repeat this.

## What the numbers leave out

- Chrome also paints, and it can take screenshots. Neither Chromia nor Lightpanda does.
- Real pages wait for the network most of the time, and heavy ones need more of everything than these three.
- They say nothing about which pages work.

## Why it is cheap

- **One process.** Every tab has a thread and a V8 isolate of its own, but no process.
- **Interfaces on demand.** A page sees about 950 interfaces of Chrome, and each is created when a script first uses it.
- **Shared code.** A session keeps the code that V8 compiled for a script, and the next page starts from that. Once three sessions have brought the same script, all of them share one copy.
- **Small heaps.** V8 uses compressed pointers on macOS and on Linux x64, which halves most of a heap.
- **Quiet pages.** After two seconds without a command, a page collects its garbage and gives back unused memory. Then it uses no CPU until the next command.

[Memory](../architecture/memory.md) lists the limits that keep a single page from taking everything.
