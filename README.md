<p align="center"><img src="assets/logo.png" alt="" width="88"></p>

<h1 align="center">Chromia</h1>

<p align="center">A browser engine for AI agents, written in Rust.<br>It runs the JavaScript of real web pages and leaves out the drawing.</p>

<p align="center">
  <a href="https://github.com/tiwe0/Chromia/actions/workflows/ci.yml"><img src="https://github.com/tiwe0/Chromia/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://pypi.org/project/chromia/"><img src="https://img.shields.io/pypi/v/chromia?label=PyPI" alt="PyPI"></a>
  <a href="https://www.npmjs.com/package/chromia-browser"><img src="https://img.shields.io/npm/v/chromia-browser?label=npm" alt="npm"></a>
</p>

<p align="center"><a href="#start">Start</a> · <a href="docs/README.md">Docs</a> · <a href="docs/reference/performance.md">Performance</a> · <a href="README.zh-CN.md">简体中文</a></p>

An agent opens a page, reads it, clicks, and waits for its model. It never looks at the page, so Chromia does not draw it: there are no layers and no pixels, and no process for each session. It keeps what web apps need: HTML, the DOM, style sheets, V8, and Chrome's behavior on the network.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/benchmark-dark.svg">
    <img src="assets/benchmark-light.svg" width="830" alt="Bar charts of Chromia, Lightpanda, Obscura and Chrome: memory of 50 open sessions, CPU time per page, and time for 300 pages.">
  </picture>
</p>

Memory and CPU time are for loading a React shop with 200 products. Medians of three runs on Linux x64. [All numbers, also from a Mac and where Chromia is slower](docs/reference/performance.md).

## Start

**In an agent**, as an MCP server. There are [builds](https://github.com/tiwe0/Chromia/releases/latest) for macOS, Linux and Windows:

```bash
url=https://github.com/tiwe0/Chromia/releases/latest/download
curl -L $url/chromia-mcp-aarch64-apple-darwin.tar.gz | tar xz chromia-mcp
claude mcp add chromia -- "$PWD/chromia-mcp"
```

Other clients need the full path of `chromia-mcp` as their command, without arguments. It offers [16 tools](crates/chromia_mcp/README.md) to open pages, read them, click, type, wait, and extract data.

**In Python**, with `pip install chromia`:

```python
from chromia import Browser

with Browser() as browser:
    page = browser.navigate("https://news.ycombinator.com")
    stories = page.extract(
        base_selector=".titleline > a",
        fields={
            "title": {},
            "link": {"kind": "attr", "attribute": "href"},
        },
    )
    print(stories["items"])
```

There is also an `AsyncBrowser`, and [a table for those who come from Playwright](python/README.md#playwright--chromia-cheatsheet).

**In Node.js**, with `npm install chromia-browser`:

```js
import { Browser } from 'chromia-browser';

const browser = await Browser.launch();
const page = await browser.navigate('https://news.ycombinator.com');
const stories = await page.extract({
  baseSelector: '.titleline > a',
  fields: { title: {}, link: { kind: 'attr', attribute: 'href' } },
});
console.log(stories.items);
await browser.close();
```

**As a server** for many sessions, with a REST and a WebSocket API:

```bash
url=https://github.com/tiwe0/Chromia/releases/latest/download
curl -L $url/chromia-manager-aarch64-apple-darwin.tar.gz | tar xz chromia-manager
./chromia-manager --max-instances 100
```

Then, in another terminal:

```bash
api=localhost:8787/api/v1/instances
curl $api --json '{"instance_id": "demo", "preset": "chrome_160_macos"}'
curl $api/demo/navigate --json '{"url": "https://news.ycombinator.com"}'
```

Without a preset, a session gets an identity of its own, with its language and time zone. The [options](crates/chromia_manager/README.md) say more.

**With Playwright or Puppeteer**, which connect to the same server as they do to Chrome:

```js
import { chromium } from 'playwright-core';

const browser = await chromium.connectOverCDP('http://127.0.0.1:8787');
const page = await browser.newPage();
await page.goto('https://news.ycombinator.com');
console.log(await page.locator('.titleline > a').allTextContents());
await browser.close();
```

The [guide](docs/guides/cdp.md) shows the same for Puppeteer, and lists what the protocol covers.

**In Rust**, see the [guide](docs/getting-started/rust.md).

## What it does

- **Runs web apps.** V8 with Chrome's interfaces, style sheets, frames, workers, shadow DOM and custom elements. Tests compare over 3,600 answers with those of Chrome, about the DOM, selectors, text, navigation, modules and timers.
- **Looks like a browser on the network.** The TLS and HTTP/2 handshakes are modelled on Chrome 160, Firefox 135 or Safari 18. What pages can read of the browser fits Chrome best.
- **Acts like a person.** Mouse paths, typing and scrolling have human timing, and pages receive trusted events.
- **Returns data.** Lists and fields in one call, or the visible text of a page.
- **Keeps sessions apart.** Each has its own cookies, storage, cache, proxy and identity. A profile saves all but the cache.
- **Shows the network.** Capture, block or answer requests, and read WebSocket messages and downloads.
- **Stays within limits.** A script that never ends, or that fills its JavaScript heap, is stopped without stopping the others.

## What it does not do

- There are no pictures: no screenshots, PDFs or video, and images in the markup are not loaded.
- Layout is an approximation. Blocks and flex boxes are placed. Grids, floats, tables and elements within a line are not, so their positions are wrong.
- A page stands still between two commands, its timers too.
- All sessions share one process without a sandbox of its own. Use a container for each customer whose pages you do not trust.
- Playwright and Puppeteer can connect, but many of their calls do not work yet, such as those for frames, dialogs and intercepted requests.
- Not every site works. Some web APIs are missing or behave differently from Chrome. Please [report](https://github.com/tiwe0/Chromia/issues) what breaks.
- It contains no solvers for challenges or CAPTCHAs. [Scope](SCOPE.md) says what the project is for.

## Build

Rust 1.91, a C++ compiler, CMake and libclang are needed, on Linux also `libfontconfig1-dev` and `libfreetype6-dev`.

```bash
git clone https://github.com/tiwe0/Chromia && cd Chromia
cargo build --release
cargo test --workspace -- --test-threads=1
```

[Contributing](CONTRIBUTING.md) has the details, and the [architecture](docs/architecture/overview.md) shows where things are.

## License

[AGPL-3.0-or-later](LICENSE), or a [commercial license](COMMERCIAL_LICENSE.md) for products that cannot follow it. Chromia started from [browser_oxide](https://github.com/yfedoseev/browser_oxide) by Yury Fedoseev, whose MIT and Apache-2.0 notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
