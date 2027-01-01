// Copies of form controls, scripts that were made in other places than the
// page, and rare ways to move nodes.
(async () => {
  const out = {}, log = [];
  window.ran = (x = 'script') => log.push(x);
  customElements.define('c-e', class extends HTMLElement {
    connectedCallback() { log.push('in'); }
    disconnectedCallback() { log.push('out'); }
  });
  const name = (n) => n.nodeName;
  const show = (records) => records.map((r) => `${name(r.target)} +${[...r.addedNodes].map(name)} -${[...r.removedNodes].map(name)}`).join(', ');
  const el = (tag, text) => { const e = document.createElement(tag); if (text) e.textContent = text; return e; };
  const pause = (ms) => new Promise((done) => setTimeout(done, ms));
  const T = async (title, html, change) => {
    const d = el('div');
    document.body.append(d);
    d.innerHTML = html;
    log.length = 0;
    const records = [];
    const m = new MutationObserver((some) => records.push(...some));
    m.observe(document, { childList: true, subtree: true });
    try { const r = await change(d.firstElementChild, d); if (r !== undefined) log.push(String(r)); } catch (e) { log.push(`${e.name}: ${e.message}`); }
    out[title] = [log.join(' '), show([...records, ...m.takeRecords()]), d.innerHTML];
    m.disconnect();
    d.remove();
  };

  // Copies.
  const input = (type, set) => { const i = el('input'); i.type = type; set(i); return i; };
  const state = (e) => [e.value, e.checked, e.indeterminate, e.defaultValue].join('|');
  for (const way of ['cloneNode', 'importNode', 'importNode of the parent']) {
    const copy = (e) => {
      if (way === 'cloneNode') return e.cloneNode();
      if (way === 'importNode') return document.importNode(e);
      const p = el('p');
      p.append(e);
      return document.importNode(p, true).firstChild;
    };
    await T(`${way}: typed text`, '', () => state(copy(input('text', (i) => { i.value = 'typed'; }))));
    await T(`${way}: text that was not typed`, '', () => { const c = copy(input('text', (i) => { i.defaultValue = 'a'; })); c.defaultValue = 'b'; return state(c); });
    await T(`${way}: typed text stays`, '', () => { const c = copy(input('text', (i) => { i.value = 'a'; })); c.defaultValue = 'b'; return state(c); });
    await T(`${way}: checkbox`, '', () => { const c = copy(input('checkbox', (i) => { i.checked = true; i.indeterminate = true; })); const s = state(c); c.defaultChecked = false; return `${s} ${c.checked}`; });
    await T(`${way}: checkbox by attribute`, '', () => { const c = copy(input('checkbox', (i) => { i.defaultChecked = true; })); const s = state(c); c.defaultChecked = false; return `${s} ${c.checked}`; });
    await T(`${way}: unchecked`, '', () => state(copy(input('checkbox', (i) => { i.defaultChecked = true; i.checked = false; }))));
    await T(`${way}: textarea`, '', () => { const t = el('textarea', 'a'); t.value = 'typed'; const c = copy(t); return `${c.value} ${c.textContent} ${c.defaultValue}`; });
    await T(`${way}: textarea deep`, '', () => { const t = el('textarea', 'a'); t.value = 'typed'; const c = way === 'cloneNode' ? t.cloneNode(true) : document.importNode(t, true); return `${c.value} ${c.textContent}`; });
    await T(`${way}: option`, '', () => { const o = new Option('a'); o.selected = true; return copy(o).selected; });
    await T(`${way}: select`, '', () => { const s = el('select'); s.add(new Option('a')); s.add(new Option('b')); s.selectedIndex = 1; const c = way === 'cloneNode' ? s.cloneNode(true) : document.importNode(s, true); return c.selectedIndex; });
    await T(`${way}: validity`, '', () => copy(input('text', (i) => { i.setCustomValidity('no'); })).validationMessage);
    await T(`${way}: selection`, '', () => { const c = copy(input('text', (i) => { i.value = 'typed'; i.setSelectionRange(1, 3); })); return `${c.selectionStart} ${c.selectionEnd}`; });
  }

  // Scripts.
  const other = document.implementation.createHTMLDocument('');
  const svg = 'http://www.w3.org/2000/svg';
  const range = document.createRange();
  await T('script in another document, then here', '<p></p>', (p) => { const s = el('script', 'ran()'); other.body.append(s); p.append(s); });
  await T('script of another document', '<p></p>', (p) => { const s = other.createElement('script'); s.textContent = 'ran()'; p.append(s); });
  await T('empty script in another document, then here', '<p></p>', (p) => { const s = el('script'); other.body.append(s); p.append(s); s.textContent = 'ran()'; });
  await T('script of a DOMParser', '<p></p>', (p) => { const s = new DOMParser().parseFromString('<script>ran()</scr' + 'ipt>', 'text/html').querySelector('script'); p.append(s); });
  await T('script of a DOMParser, copied', '<p></p>', (p) => { const s = new DOMParser().parseFromString('<script>ran()</scr' + 'ipt>', 'text/html').querySelector('script'); p.append(document.importNode(s, true)); });
  await T('script of a template', '<p></p>', (p) => { const t = el('template'); t.innerHTML = '<script>ran()</scr' + 'ipt>'; p.append(t.content); });
  await T('script of a template, copied', '<p></p>', (p) => { const t = el('template'); t.innerHTML = '<script>ran()</scr' + 'ipt>'; p.append(document.importNode(t.content, true)); });
  await T('script put into a template', '<p></p>', (p) => { const t = el('template'); t.content.append(el('script', 'ran()')); p.append(t.content); });
  await T('script of a fragment', '<p></p>', (p) => p.append(range.createContextualFragment('<script>ran()</scr' + 'ipt>')));
  await T('script of a fragment in a template', '<p></p>', (p) => { const f = range.createContextualFragment('<template><script>ran()</scr' + 'ipt></template>'); p.append(f.firstChild.content); });
  await T('svg script of a fragment', '<p></p>', (p) => p.append(range.createContextualFragment('<svg><script>ran()</scr' + 'ipt></svg>')));
  await T('svg script', '<p></p>', (p) => { const s = document.createElementNS(svg, 'script'); s.textContent = 'ran()'; p.append(s); });
  await T('svg script of innerHTML', '<p></p>', (p) => { p.innerHTML = '<svg><script>ran()</scr' + 'ipt></svg>'; });
  await T('svg script of innerHTML, copied', '<p></p>', (p) => { const d = el('div'); d.innerHTML = '<svg><script>ran()</scr' + 'ipt></svg>'; p.append(d.cloneNode(true)); });
  await T('script that ran, copied', '<p></p>', (p) => { const s = el('script', 'ran()'); p.append(s); p.append(s.cloneNode(true)); });
  await T('script of innerHTML, copied', '<p></p>', (p) => { const d = el('div'); d.innerHTML = '<script>ran()</scr' + 'ipt>'; p.append(d.cloneNode(true)); });
  const listen = (s) => { s.onerror = () => log.push('error'); s.onload = () => log.push('load'); return s; };
  await T('src empty', '<p></p>', async (p) => { const s = listen(el('script')); p.append(s); s.src = ''; await pause(30); });
  await T('src empty, then text', '<p></p>', async (p) => { const s = listen(el('script')); p.append(s); s.src = ''; s.text = 'ran()'; await pause(30); });
  await T('src empty and text, before', '<p></p>', async (p) => { const s = listen(el('script', 'ran()')); s.src = ''; p.append(s); await pause(30); });
  await T('src empty, then a real one', '<p></p>', async (p) => { const s = listen(el('script')); p.append(s); s.src = ''; s.src = 'data:text/javascript,ran()'; await pause(60); });
  await T('src empty at first, then a real one', '<p></p>', async (p) => { const s = listen(el('script')); s.src = ''; p.append(s); s.src = 'data:text/javascript,ran()'; await pause(60); });
  await T('src empty, removed, then text', '<p></p>', async (p) => { const s = listen(el('script')); p.append(s); s.src = ''; s.removeAttribute('src'); s.text = 'ran()'; await pause(30); });
  await T('src of blanks', '<p></p>', async (p) => { const s = listen(el('script')); p.append(s); s.src = ' '; await pause(60); });
  await T('text, then type', '<p></p>', async (p) => { const s = el('script', 'ran()'); s.type = 'text/x'; p.append(s); s.type = ''; await pause(30); });
  await T('comment in a script', '<p></p>', (p) => { const s = el('script'); p.append(s); s.append(document.createComment('ran()')); s.append('ran()'); });
  await T('script of two texts', '<p></p>', (p) => { const s = el('script'); s.append('ran(', '1)'); p.append(s); });
  await T('texts put into a script one by one', '<p></p>', (p) => { const s = el('script'); p.append(s); s.append('ran(1);', 'ran(2)'); });
  await T('data of a text in a script', '<p></p>', (p) => { const s = el('script'); const t = document.createTextNode(''); s.append(t); p.append(s); t.data = 'ran()'; });

  // Rare ways to move.
  const attempt = async (title, change) => {
    log.length = 0;
    try { const r = await change(); if (r !== undefined) log.push(String(r)); } catch (e) { log.push(`${e.name}: ${e.message}`); }
    out[title] = log.join(' ');
  };
  const fragment = () => document.createDocumentFragment();
  await attempt('empty fragment into itself', () => { const f = fragment(); f.append(f); });
  await attempt('empty fragment into itself by appendChild', () => { const f = fragment(); f.appendChild(f); });
  await attempt('fragment into itself', () => { const f = fragment(); f.append('x'); f.append(f); });
  await attempt('fragment before itself', () => { const f = fragment(); f.insertBefore(f, null); });
  await attempt('fragment: replaceChildren(itself)', () => { const f = fragment(); f.replaceChildren(f); });
  await attempt('failed replaceWith', () => { const a = el('a'), b = el('b'), x = el('x'); a.append(b); try { b.replaceWith(x, a); } catch (e) { log.push(e.name); } return [a.outerHTML, String(x.parentNode), String(a.parentNode), String(b.parentNode && name(b.parentNode))]; });
  await attempt('failed append', () => { const a = el('a'), b = el('b'), x = el('x'); a.append(b); try { b.append(x, a); } catch (e) { log.push(e.name); } return [a.outerHTML, String(x.parentNode && name(x.parentNode))]; });
  await attempt('failed before', () => { const a = el('a'), b = el('b'), x = el('x'); a.append(b); try { b.before(x, a); } catch (e) { log.push(e.name); } return [a.outerHTML, String(x.parentNode && name(x.parentNode))]; });
  const failing = [
    ['append', (b, ...nodes) => b.append(...nodes)], ['prepend', (b, ...nodes) => b.prepend(...nodes)],
    ['replaceChildren', (b, ...nodes) => b.replaceChildren(...nodes)], ['before', (b, ...nodes) => b.before(...nodes)],
    ['after', (b, ...nodes) => b.after(...nodes)], ['replaceWith', (b, ...nodes) => b.replaceWith(...nodes)],
  ];
  for (const [method, call] of failing) {
    await T(`failed ${method}(x, ancestor) in the page`, '<p><a><b><u></u></b></a><i></i></p>', (p) => call(p.querySelector('b'), p.querySelector('i'), 'text', p));
  }
  await T('document.append(two elements)', '<p><a></a><b></b></p>', (p) => document.append(p.firstChild, p.lastChild));
  await T('append(x, doctype)', '<p><a></a><b></b></p>', (p) => p.firstChild.append(p.lastChild, document.doctype));
  await T('append(fragment, x)', '<p></p>', (p) => { const f = fragment(); f.append(el('a'), el('b')); p.append(f, el('i')); });
  await T('append(fragment) with its parent', '<p></p>', (p) => { const f = fragment(); f.append(p); p.append(f); });
  await T('replaceChildren(own child)', '<p><b></b><i></i></p>', (p) => p.replaceChildren(p.lastChild));
  await T('replaceChildren()', '<p><b></b><i></i></p>', (p) => p.replaceChildren());
  await T('replaceWith(itself)', '<p><b></b><i></i></p>', (p) => p.firstChild.replaceWith(p.firstChild));
  await T('replaceWith(itself, text)', '<p><b></b><i></i></p>', (p) => p.firstChild.replaceWith(p.firstChild, 'x'));
  await T('replaceWith(next)', '<p><b></b><i></i></p>', (p) => p.firstChild.replaceWith(p.lastChild));
  await T('before(itself)', '<p><b></b><i></i></p>', (p) => p.lastChild.before(p.lastChild));
  await T('after(next)', '<p><b></b><i></i></p>', (p) => p.firstChild.after(p.lastChild));
  await T('insertBefore(x, x)', '<p><b></b><i></i></p>', (p) => name(p.insertBefore(p.firstChild, p.firstChild)));
  await T('replaceChild(x, x)', '<p><b></b><i></i></p>', (p) => name(p.replaceChild(p.firstChild, p.firstChild)));
  await T('moveBefore(x, x)', '<p><b></b><i></i></p>', (p) => p.moveBefore(p.firstChild, p.firstChild));
  await T('moveBefore(x, next)', '<p><b></b><i></i></p>', (p) => p.moveBefore(p.firstChild, p.lastChild));
  await T('moveBefore(last, null)', '<p><b></b><i></i></p>', (p) => p.moveBefore(p.lastChild, null));
  await T('moveBefore(first, null)', '<p><b></b><i></i></p>', (p) => p.moveBefore(p.firstChild, null));
  await attempt('adoptNode(shadow root)', () => document.adoptNode(el('div').attachShadow({ mode: 'open' })));
  await attempt('adoptNode(document)', () => document.adoptNode(other));
  await attempt('adoptNode()', () => document.adoptNode());
  await attempt('adoptNode(text)', () => document.adoptNode('x'));
  await attempt('importNode(shadow root)', () => document.importNode(el('div').attachShadow({ mode: 'open' })));
  await attempt('importNode(document)', () => document.importNode(other));
  await attempt('createDocument(null, x, element)', () => { const e = el('i'); document.body.append(e); try { document.implementation.createDocument(null, 'x', e); } finally { log.push(e.isConnected); e.remove(); } });
  await attempt('createDocument(null, x, doctype)', () => { const t = document.implementation.createDocumentType('a', '', ''); const d = document.implementation.createDocument(null, 'x', t); return [d.doctype === t, t.ownerDocument === d, d.childNodes.length]; });
  await attempt('createDocument(null, x, doctype of the page)', () => { const t = other.doctype; const d = document.implementation.createDocument(null, 'x', t); return [d.doctype === t, String(other.doctype), d.childNodes.length]; });
  const math = (markup) => { const d = el('div'); d.innerHTML = markup; return d.innerHTML; };
  await attempt('annotation-xml', () => math('<math><annotation-xml><p>x</p></annotation-xml></math>'));
  await attempt('annotation-xml html', () => math('<math><annotation-xml encoding="text/html"><p>x</p></annotation-xml></math>'));
  await attempt('annotation-xml xhtml', () => math('<math><annotation-xml encoding="Application/XHTML+xml"><p>x</p></annotation-xml></math>'));
  await attempt('annotation-xml svg', () => math('<math><annotation-xml encoding="text/html"><svg><a/></svg></annotation-xml></math>'));
  await attempt('in annotation-xml html', () => { const d = el('div'); d.innerHTML = '<math><annotation-xml encoding="text/html"></annotation-xml></math>'; const a = d.firstChild.firstChild; a.innerHTML = '<p>x</p><svg><p>y</p></svg>'; return [a.innerHTML, a.firstChild.namespaceURI]; });
  return JSON.stringify(out);
})()
