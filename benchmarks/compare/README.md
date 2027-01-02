# Comparison with other browsers

What does it cost to run many agent sessions on one machine? This measures Chromia, Chrome, Lightpanda and Obscura on the same pages, in the same way.

```bash
cargo build --release -p chromia_manager
cd benchmarks/compare && npm install
node run.mjs results/mine.json \
  chromia=../../target/release/chromia-manager \
  chromia-cdp=../../target/release/chromia-manager \
  chrome-shell=/path/to/chrome-headless-shell \
  lightpanda=/path/to/lightpanda \
  obscura=/path/to/obscura
```

Give any number of browsers. `ROUNDS=3` repeats everything in turns and reports medians. It runs on macOS and Linux, needs Node 22 or later, and takes about a minute per browser and round. Close other programs first.

`node report.mjs results/mine.json NAME` draws the figure of the README as `NAME-light.svg` and `NAME-dark.svg`, and prints the table of [performance.md](../../docs/reference/performance.md).

The [workflow](../../.github/workflows/benchmark.yml) does the same on Linux x64, with the versions of the browsers that are written there. The table is in the summary of its run, and the results are an artifact of it.

## Pages

They are served from memory on the same machine, so the network plays no part ([site.mjs](site.mjs)).

| | |
|---|---|
| `static` | a short page, like example.com |
| `article` | 345 KB of HTML with 218 KB of text, links, tables and 1,500 CSS rules. It has no scripts |
| `shop` | a React app that fetches 200 products and renders them |

A page counts as loaded when its content is there, not when the browser says so.

## Numbers

| | |
|---|---|
| `start_ms` | from starting the program to the first loaded page |
| `latency_ms` | a new session with cookies of its own, and one page in it |
| `cpu_ms` | CPU time of all processes for the same, and for the five seconds after it |
| `read_cpu_ms` | CPU time to read `document.body.innerText` of the article afterwards |
| `memory_mb` | memory with that many open sessions, five seconds after the last command |
| `idle_cpu_percent` | CPU use while these sessions wait, in percent of one core |
| `step_ms` | call `click()` on a button of the shop in a script, and read what has changed |
| `crawl.seconds` | each of the three pages 100 times, 25 at a time, each in a new session |

Memory is what the system would get back if the browser ended: the physical footprint on macOS, the proportional set size on Linux. Adding up the resident size of Chrome's processes would count the memory that they share several times.

Five seconds are enough for Chromia to clean up, which it does after two. Chrome goes on for longer: 20 shops shrink by another tenth within 40 seconds.

On Linux, CPU time includes the helper processes of a browser that have ended. On macOS it does not.

Chromia is driven through its REST API, and as `chromia-cdp` through the Chrome DevTools Protocol, like the others. The arguments of each browser are in [browsers.mjs](browsers.mjs). Lightpanda's server does not load style sheets unless it is told to. It is told to here, because its agent and the other browsers do so as well. `lightpanda-defaults=/path/to/lightpanda` measures it without them.
