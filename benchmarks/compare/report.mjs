// What the README and the docs show, from the results of `run.mjs`:
//
//   node report.mjs results/NAME.json ../../assets/benchmark
//
// writes the figure to ../../assets/benchmark-light.svg and -dark.svg, and prints
// the table of docs/reference/performance.md. With `zh` as a third argument it
// prints that of docs/zh-CN.
//
// The figure has one row for each browser and one column for each question that
// decides what agents cost: how much memory do open sessions need, how much CPU
// time does a page take, and how long do many pages take. Each column has a
// scale of its own, and every bar starts at zero.

import { readFileSync, writeFileSync } from 'node:fs';

/// In the order of the table. Browsers that were not measured are left out.
const BROWSERS = [
  ['chromia', 'Chromia'],
  ['chromia-cdp', 'Chromia (CDP)'],
  ['lightpanda', 'Lightpanda'],
  ['obscura', 'Obscura'],
  ['chrome-shell', 'Chrome headless shell'],
];

const COLUMNS = [
  {
    title: 'Memory of 50 open sessions',
    value: (browser) => browser.pages.shop.memory_mb[50],
    write: (mb) => `${Math.round(mb).toLocaleString('en-US')} MB`,
  },
  {
    title: 'CPU time to load a page',
    value: (browser) => browser.pages.shop.cpu_ms,
    write: (ms) => `${Math.round(ms)} ms`,
  },
  {
    title: '300 pages, 25 at a time',
    value: (browser) => browser.crawl.seconds,
    write: (seconds) => `${seconds.toFixed(1)} s`,
  },
];

/// The colors of GitHub's pages, and one strong color for Chromia.
const THEMES = {
  light: {
    text: '#1f2328',
    line: '#d1d9e0',
    ours: ['#e36209', '#b34700'],
    other: ['#b6bec8', '#8c959f'],
  },
  dark: {
    text: '#f0f6fc',
    line: '#3d444d',
    ours: ['#f0883e', '#ffb380'],
    other: ['#575f6a', '#7d8590'],
  },
};

// Lengths in pixels. 830 is the width of the text on GitHub.
const WIDTH = 830;
const NAMES = 156;
const GAP = 34;
const TOP = 34;
const ROW = 32;
const BAR = 18;
/// Room for the number behind the longest bar.
const NUMBER = 66;
const FONT =
  "-apple-system, BlinkMacSystemFont, 'Segoe UI', 'Noto Sans', Helvetica, Arial, sans-serif";

function figure(browsers, { text, line, ours, other }) {
  const rows = BROWSERS.filter(([key]) => browsers[key] && key !== 'chromia-cdp');
  const columnWidth = (WIDTH - NAMES - GAP * (COLUMNS.length - 1)) / COLUMNS.length;
  const height = TOP + rows.length * ROW + 2;
  const middle = (i) => TOP + i * ROW + ROW / 2;
  const marks = rows.map(
    ([key, name], i) =>
      `<text x="0" y="${middle(i)}" ${key === 'chromia' ? 'font-weight="600"' : ''}>${name}</text>`,
  );

  COLUMNS.forEach(({ title, value, write }, column) => {
    const left = NAMES + column * (columnWidth + GAP);
    const values = rows.map(([key]) => value(browsers[key]));
    const scale = (columnWidth - NUMBER) / Math.max(...values);
    marks.push(`<text x="${round(left)}" y="12" font-weight="600">${title}</text>`);
    rows.forEach(([key], i) => {
      const [fill, edge] = key === 'chromia' ? ours : other;
      const width = Math.max(values[i] * scale, 2);
      marks.push(
        `<path d="${bar(left, middle(i) - BAR / 2, width)}" fill="${fill}" stroke="${edge}"/>`,
        `<text x="${round(left + width + 7)}" y="${middle(i)}" ${key === 'chromia' ? 'font-weight="600"' : ''}>${write(values[i])}</text>`,
      );
    });
    marks.push(`<path d="M${round(left)} ${TOP - 2}V${height - 2}" stroke="${line}"/>`);
  });

  return `<svg xmlns="http://www.w3.org/2000/svg" width="${WIDTH}" height="${height}" viewBox="0 0 ${WIDTH} ${height}">
<g font-family="${FONT}" font-size="13" fill="${text}" dominant-baseline="central">
${marks.join('\n')}
</g>
</svg>
`;
}

const round = (length) => Math.round(length * 10) / 10;

/// A bar that starts at the left with square corners and ends with round ones.
function bar(x, y, width) {
  const r = Math.min(3, width / 2);
  const right = round(x + width);
  return (
    `M${round(x)} ${y}H${round(right - r)}a${r} ${r} 0 0 1 ${r} ${r}V${y + BAR - r}` +
    `a${r} ${r} 0 0 1 ${-r} ${r}H${round(x)}`
  );
}

const number = (digits) => (value) =>
  value.toLocaleString('en-US', { minimumFractionDigits: digits, maximumFractionDigits: digits });

/// The groups of the table: `[title, [[row, value, write], ...]]`.
const TABLE = [
  [
    'CPU time for one page, ms',
    [
      ['short page', (browser) => browser.pages.static.cpu_ms, number(1)],
      ['article', (browser) => browser.pages.article.cpu_ms, number(1)],
      ['article, and its text read', ({ pages: { article } }) => article.cpu_ms + article.read_cpu_ms, number(1)],
      ['shop', (browser) => browser.pages.shop.cpu_ms, number(1)],
    ],
  ],
  [
    'Time until its content is there, ms',
    [
      ['short page', (browser) => browser.pages.static.latency_ms, number(1)],
      ['article', (browser) => browser.pages.article.latency_ms, number(1)],
      ['shop', (browser) => browser.pages.shop.latency_ms, number(1)],
    ],
  ],
  [
    'Memory of open sessions, MB',
    [
      ['20 short pages', (browser) => browser.pages.static.memory_mb[20], number(0)],
      ['20 articles', (browser) => browser.pages.article.memory_mb[20], number(0)],
      ['1 shop', (browser) => browser.pages.shop.memory_mb[1], number(0)],
      ['10 shops', (browser) => browser.pages.shop.memory_mb[10], number(0)],
      ['50 shops', (browser) => browser.pages.shop.memory_mb[50], number(0)],
    ],
  ],
  [
    'Other',
    [
      ['start and load a first page, ms', (browser) => browser.start_ms, number(0)],
      ['press a button and read the result, ms', (browser) => browser.step_ms, number(1)],
      ['300 pages, 25 at a time, s', (browser) => browser.crawl.seconds, number(1)],
    ],
  ],
];

/// What the names of the table are in the Chinese documents.
const CHINESE = {
  'CPU time for one page, ms': '单个页面的 CPU 时间（毫秒）',
  'Time until its content is there, ms': '内容出现所需时间（毫秒）',
  'Memory of open sessions, MB': '会话保持打开时的内存（MB）',
  Other: '其他',
  'short page': '短页面',
  article: '文章',
  'article, and its text read': '文章，并读取全文',
  shop: '商店',
  '20 short pages': '20 个短页面',
  '20 articles': '20 篇文章',
  '1 shop': '1 个商店',
  '10 shops': '10 个商店',
  '50 shops': '50 个商店',
  'start and load a first page, ms': '启动并加载第一个页面（毫秒）',
  'press a button and read the result, ms': '点击按钮并读取结果（毫秒）',
  '300 pages, 25 at a time, s': '300 个页面，25 个并行（秒）',
};

function table(browsers, language) {
  const named = (name) => (language === 'zh' ? CHINESE[name] : name);
  const columns = BROWSERS.filter(([key]) => browsers[key]);
  const line = (cells) => `| ${cells.join(' | ')} |`;
  const lines = [line(['', ...columns.map(([, name]) => name)]), line(['---', ...columns.map(() => '--:')])];
  for (const [title, rows] of TABLE) {
    lines.push(line([`**${named(title)}**`, ...columns.map(() => '')]));
    for (const [name, value, write] of rows) {
      lines.push(line([named(name), ...columns.map(([key]) => write(value(browsers[key])))]));
    }
  }
  return lines.join('\n');
}

const [file, out, language] = process.argv.slice(2);
if (!out) throw new Error('usage: node report.mjs RESULTS.json OUT [zh]');
const { browsers } = JSON.parse(readFileSync(file, 'utf8'));
for (const [name, theme] of Object.entries(THEMES)) writeFileSync(`${out}-${name}.svg`, figure(browsers, theme));
console.log(table(browsers, language));
