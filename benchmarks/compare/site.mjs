// The site that every browser loads. It is served from memory on this machine
// and is the same in every run, so that only the browsers differ.
//
//   /static    a short page, like example.com
//   /article   a long text with links, tables and 1,500 CSS rules, like Wikipedia
//   /shop      a React app that fetches 200 products and renders them

import { readFileSync } from 'node:fs';
import http from 'node:http';
import { createRequire } from 'node:module';
import path from 'node:path';

const require = createRequire(import.meta.url);

/// What a loaded page has to look like in every browser.
export const PAGES = {
  static: { ready: `document.querySelector('h1')?.textContent === 'Example Domain'` },
  article: { ready: `document.querySelectorAll('section > p').length === 480` },
  shop: { ready: `document.querySelectorAll('article.card').length === 200` },
};

const WORDS = (
  'system browser agent layout engine memory request network session document element content policy render ' +
  'script style cache table index market record signal value order price search result article section history ' +
  'region public energy theory process method'
).split(' ');

/// Random numbers that are the same in every run (mulberry32).
function random(seed) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const times = (n, make) => Array.from({ length: n }, (_, i) => make(i));

function words(r, n) {
  const text = times(n, () => WORDS[Math.floor(r() * WORDS.length)]).join(' ');
  return text[0].toUpperCase() + text.slice(1);
}

const STATIC = `<!doctype html><html><head><title>Example Domain</title><meta charset="utf-8">
<style>body{background:#f0f0f2;margin:0;font-family:system-ui,sans-serif}div{width:600px;margin:5em auto;padding:2em}</style>
</head><body><div><h1>Example Domain</h1><p>This domain is for use in illustrative examples in documents.</p>
<p><a href="/article">More information</a></p></div></body></html>`;

function article() {
  const r = random(42);
  const link = () => `<a href="/wiki/${Math.floor(r() * 9999)}" title="${words(r, 3)}">${words(r, 1)}</a>`;
  const paragraph = () =>
    `<p class="c${Math.floor(r() * 600)}">${times(4, () => `${words(r, 14)}. ${link()} `).join('')}</p>`;
  const row = () => `<tr><td>${words(r, 2)}</td><td>${(r() * 1000).toFixed(2)}</td><td>${words(r, 3)}</td></tr>`;
  const contents = times(60, (i) => `<li class="c${i}"><a href="#s${i}">${words(r, 4)}</a></li>`).join('');
  const sections = times(
    60,
    (i) =>
      `<section id="s${i}" class="m${i}"><h2>${words(r, 5)}</h2>${times(8, paragraph).join('')}` +
      (i % 6 ? '' : `<table><tbody>${times(20, row).join('')}</tbody></table>`) +
      '</section>',
  ).join('');
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Reference article</title>
<link rel="stylesheet" href="/article.css"></head><body><nav><ul>${contents}</ul></nav>
<main id="content"><h1>Reference article</h1>${sections}</main></body></html>`;
}

function articleCss() {
  const r = random(7);
  const color = () => Math.floor(r() * 0xffffff).toString(16).padStart(6, '0');
  const rule = (i) =>
    `.m${i % 400} .c${Math.floor(r() * 600)}${r() < 0.3 ? ':hover' : ''}` +
    `{padding:${Math.floor(r() * 8)}px;color:#${color()}}`;
  return `body{font:14px/1.6 sans-serif;margin:0}#content{max-width:960px;margin:0 auto}${times(1500, rule).join('')}`;
}

function products() {
  const r = random(99);
  return times(200, (i) => ({
    id: i + 1,
    name: words(r, 3),
    price: Number((r() * 500).toFixed(2)),
    stock: 1 + Math.floor(r() * 40),
    text: words(r, 16),
  }));
}

const SHOP = `<!doctype html><html><head><meta charset="utf-8"><title>Shop</title><style>
body{font-family:sans-serif;margin:0}.grid{display:grid;grid-template-columns:repeat(4,1fr);gap:16px;padding:16px}
.card{border:1px solid #ddd;padding:12px;display:flex;flex-direction:column}header{display:flex;padding:12px 16px}
</style></head><body><div id="root"></div>
<script src="/react.js"></script><script src="/react-dom.js"></script><script src="/shop.js"></script></body></html>`;

function shop() {
  const e = React.createElement;
  const { useState, useEffect } = React;
  const Card = ({ product, add }) =>
    e(
      'article',
      { className: 'card' },
      e('h3', null, product.name),
      e('p', null, product.text),
      e('span', null, '$' + product.price.toFixed(2)),
      e('button', { onClick: add }, 'Add to cart'),
    );
  function App() {
    const [products, setProducts] = useState([]);
    const [cart, setCart] = useState(0);
    const [query, setQuery] = useState('');
    useEffect(() => {
      fetch('/api/products').then((r) => r.json()).then(setProducts);
    }, []);
    const shown = products.filter((p) => p.name.toLowerCase().includes(query.toLowerCase()));
    return e(
      React.Fragment,
      null,
      e(
        'header',
        null,
        e('h1', null, 'Shop'),
        e('input', { value: query, placeholder: 'Search', onChange: (ev) => setQuery(ev.target.value) }),
        e('strong', { id: 'cart' }, 'Cart: ' + cart),
      ),
      e('div', { className: 'grid' }, shown.map((p) => e(Card, { key: p.id, product: p, add: () => setCart((n) => n + 1) }))),
    );
  }
  ReactDOM.createRoot(document.getElementById('root')).render(e(App));
}

function library(name) {
  const folder = path.dirname(require.resolve(`${name}/package.json`));
  return readFileSync(path.join(folder, `umd/${name}.production.min.js`));
}

/// Start the site. `port` 0 takes a free one.
export async function serve(port = 0) {
  const html = 'text/html; charset=utf-8';
  const js = 'text/javascript; charset=utf-8';
  const files = {
    '/static': [html, STATIC],
    '/article': [html, article()],
    '/article.css': ['text/css', articleCss()],
    '/shop': [html, SHOP],
    '/shop.js': [js, `(${shop})()`],
    '/react.js': [js, library('react')],
    '/react-dom.js': [js, library('react-dom')],
    '/api/products': ['application/json', JSON.stringify(products())],
  };
  const server = http.createServer((request, response) => {
    const file = files[request.url.split('?')[0]];
    if (!file) {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, { 'content-type': file[0], 'content-length': Buffer.byteLength(file[1]) });
    response.end(file[1]);
  });
  await new Promise((done) => server.listen(port, '127.0.0.1', done));
  return { url: `http://127.0.0.1:${server.address().port}`, close: () => server.close() };
}

if (process.argv[1] === import.meta.filename) {
  console.log((await serve(Number(process.argv[2] ?? 8080))).url);
}
