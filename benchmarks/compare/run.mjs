// Measure browsers on this machine:
//
//   node run.mjs results/NAME.json chromia=../../target/release/chromia-manager chrome=/path/to/chrome ...
//
// Each argument is a browser of `browsers.mjs` and its program. A name may be
// extended, as in `chrome-shell=...`, to measure several builds of one browser.
// ROUNDS=3 repeats everything, taking turns, so that a busy moment of the
// machine does not hit only one browser. SANDBOX is a command that runs the
// programs, for those that should not reach the network.

import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { KINDS, start } from './browsers.mjs';
import { cpuSeconds, machine, memory, processCount } from './measure.mjs';
import { PAGES, serve } from './site.mjs';

const SANDBOXED = new Set(['lightpanda', 'lightpanda-defaults', 'obscura']);
const STARTS = 3;
const OPEN_SESSIONS = { static: [20], article: [20], shop: [1, 10, 25, 50] };
/// How long the sessions are left alone before their memory is read: browsers
/// clean up when nothing happens.
const SETTLE_MS = 5000;
const IDLE_MS = 5000;
const STEPS = 30;
const CRAWL = { pages: 300, parallel: 25 };

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const round = (value, digits = 2) => Number(value.toFixed(digits));

export function median(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = sorted.length >> 1;
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
}

async function timed(work) {
  const begin = performance.now();
  await work();
  return performance.now() - begin;
}

const kindOf = (name) => KINDS.find((kind) => name === kind || name.startsWith(`${kind}-`));

const launch = (name, program) =>
  start(kindOf(name), program, SANDBOXED.has(kindOf(name)) ? (process.env.SANDBOX?.split(' ') ?? []) : []);

/// From an empty machine to the first loaded page.
async function measureStart(name, program, site) {
  const samples = [];
  for (let i = 0; i < STARTS; i++) {
    let browser;
    samples.push(
      await timed(async () => {
        browser = await launch(name, program);
        await (await browser.open()).load(`${site}/static`, PAGES.static.ready);
      }),
    );
    await browser.stop();
  }
  return round(median(samples));
}

/// Open one session after the other on `page` and leave them all open, like
/// agents that wait for their model.
async function measureSessions(browser, page, counts, url) {
  const { ready } = PAGES[page];
  for (let i = 0; i < 3; i++) {
    const session = await browser.open();
    await session.load(url, ready);
    await session.close();
  }
  const sessions = [];
  const latencies = [];
  const memoryAt = {};
  let cpu = 0;
  for (const count of counts) {
    const before = cpuSeconds(browser.pid);
    while (sessions.length < count) {
      latencies.push(
        await timed(async () => {
          const session = await browser.open();
          await session.load(url, ready);
          sessions.push(session);
        }),
      );
    }
    await sleep(SETTLE_MS);
    cpu += cpuSeconds(browser.pid) - before;
    memoryAt[count] = memory(browser.pid);
  }
  const idleBefore = cpuSeconds(browser.pid);
  await sleep(IDLE_MS);
  const idle = cpuSeconds(browser.pid) - idleBefore;
  return {
    sessions,
    result: {
      latency_ms: round(median(latencies)),
      cpu_ms: round((cpu / latencies.length) * 1000),
      memory_mb: Object.fromEntries(Object.entries(memoryAt).map(([n, bytes]) => [n, round(bytes / 2 ** 20, 1)])),
      idle_cpu_percent: round((idle / IDLE_MS) * 1e5, 1),
      processes: processCount(browser.pid),
    },
  };
}

/// What it costs to read the text of a page that is open, in CPU time.
async function measureReading(browser, sessions) {
  const before = cpuSeconds(browser.pid);
  for (const session of sessions) {
    const length = Number(await session.evaluate('String(document.body.innerText.length)'));
    if (!(length > 100_000)) throw new Error(`only ${length} characters to read`);
  }
  await sleep(SETTLE_MS);
  return round(((cpuSeconds(browser.pid) - before) / sessions.length) * 1000);
}

/// One step of an agent: press a button of the shop and read what changed.
async function measureStep(session) {
  const samples = [];
  for (let i = 0; i < STEPS; i++) {
    samples.push(
      await timed(async () => {
        await session.evaluate(`document.querySelector('article.card button').click()`);
        const cart = await session.evaluate(`document.querySelector('#cart').textContent`);
        if (cart !== `Cart: ${i + 1}`) throw new Error(`step ${i + 1} left the cart at "${cart}"`);
      }),
    );
  }
  return round(median(samples));
}

/// Load many pages with several sessions at once, each page in a new session.
async function measureCrawl(browser, site) {
  const names = Object.keys(PAGES);
  let next = 0;
  let failed = 0;
  const work = async () => {
    while (next < CRAWL.pages) {
      const page = names[next % names.length];
      next += 1;
      try {
        const session = await browser.open();
        await session.load(`${site}/${page}?${next}`, PAGES[page].ready);
        await session.close();
      } catch {
        failed += 1;
      }
    }
  };
  const ms = await timed(() => Promise.all(Array.from({ length: CRAWL.parallel }, work)));
  return { ...CRAWL, seconds: round(ms / 1000), failed };
}

async function measure(name, program, site) {
  const result = { start_ms: await measureStart(name, program, site), pages: {} };
  for (const [page, counts] of Object.entries(OPEN_SESSIONS)) {
    const browser = await launch(name, program);
    try {
      result.version = browser.version;
      if (page === 'static') result.empty_mb = round(memory(browser.pid) / 2 ** 20, 1);
      const { sessions, result: numbers } = await measureSessions(browser, page, counts, `${site}/${page}`);
      result.pages[page] = numbers;
      if (page === 'article') numbers.read_cpu_ms = await measureReading(browser, sessions);
      if (page === 'shop') result.step_ms = await measureStep(sessions[0]);
    } finally {
      await browser.stop();
    }
  }
  const browser = await launch(name, program);
  try {
    result.crawl = await measureCrawl(browser, site);
  } finally {
    await browser.stop();
  }
  return result;
}

/// The same shape as each of `rounds`, with the median of every number.
function combine(rounds) {
  const [first] = rounds;
  if (typeof first === 'number') return round(median(rounds));
  if (typeof first !== 'object') return first;
  return Object.fromEntries(Object.keys(first).map((key) => [key, combine(rounds.map((r) => r[key]))]));
}

const [file, ...programs] = process.argv.slice(2);
if (!programs.length) throw new Error('usage: node run.mjs OUT.json BROWSER=PROGRAM ...');
const browsers = programs.map((argument) => {
  const [name, program] = [argument.slice(0, argument.indexOf('=')), argument.slice(argument.indexOf('=') + 1)];
  if (!kindOf(name)) throw new Error(`unknown browser "${name}", known are ${KINDS.join(', ')}`);
  return { name, program, rounds: [] };
});

/// Write down what is known after `rounds` of them.
function save(rounds) {
  const report = {
    date: new Date().toISOString().slice(0, 10),
    machine: machine(),
    rounds,
    browsers: Object.fromEntries(browsers.map(({ name, rounds: all }) => [name, combine(all)])),
  };
  mkdirSync(path.dirname(path.resolve(file)), { recursive: true });
  writeFileSync(file, `${JSON.stringify(report, null, 2)}\n`);
}

const site = await serve();
const rounds = Number(process.env.ROUNDS ?? 1);
for (let i = 1; i <= rounds; i++) {
  for (const browser of browsers) {
    const ms = await timed(async () => browser.rounds.push(await measure(browser.name, browser.program, site.url)));
    console.error(`round ${i} of ${rounds}: ${browser.name} took ${Math.round(ms / 1000)} s`);
  }
  save(i);
}
console.error(`The results are in ${file}.`);
process.exit(0);
