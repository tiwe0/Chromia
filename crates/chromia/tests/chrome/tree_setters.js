// Methods and setters of special elements that change the tree: what custom
// elements and mutation observers hear of it, and which scripts run.
(async () => {
  const out = {}, log = [];
  window.ran = () => log.push('script');
  customElements.define('c-e', class extends HTMLElement {
    connectedCallback() { log.push('in'); }
    disconnectedCallback() { log.push('out'); }
  });
  const name = (n) => n.nodeName;
  const show = (records) => records.map((r) => (r.type === 'characterData' ? `${r.oldValue} ~`
    : `${name(r.target)} +${[...r.addedNodes].map(name)} -${[...r.removedNodes].map(name)}`)).join(', ');
  const all = { childList: true, subtree: true, characterData: true, characterDataOldValue: true };
  // Fill a `<div>` in the page, change it, and note callbacks, records and markup.
  const T = (title, html, change) => {
    const d = document.createElement('div');
    document.body.append(d);
    d.innerHTML = html;
    for (const x of d.querySelectorAll('[put]')) { x.append(document.createElement('c-e')); x.removeAttribute('put'); }
    log.length = 0;
    const m = new MutationObserver(() => {});
    m.observe(document, all);
    try { const r = change(d.firstElementChild, d); if (r !== undefined) log.push(String(r)); } catch (e) { log.push(`${e.name}: ${e.message}`); }
    out[title] = [log.join(' '), show(m.takeRecords()), d.innerHTML];
    m.disconnect();
    d.remove();
  };
  const table = '<table><caption put></caption><thead put></thead><tbody><tr><td put></td></tr></tbody><tfoot put></tfoot></table>';
  const el = (tag) => document.createElement(tag);
  document.title = 'start';
  T('textContent', '<p put></p>', (p) => { p.textContent = ''; });
  T('textContent the same', '<p>a</p>', (p) => { p.textContent = 'a'; });
  T('textContent of one text', '<p>a</p>', (p) => { const t = p.firstChild; p.textContent = 'b'; return p.firstChild === t; });
  T('textContent of nothing', '<p></p>', (p) => { p.textContent = ''; });
  T('innerText of one text', '<p>a</p>', (p) => { const t = p.firstChild; p.innerText = 'b'; return p.firstChild === t; });
  T('innerText the same', '<p>a</p>', (p) => { p.innerText = 'a'; });
  T('innerText of one element', '<p><b put></b></p>', (p) => { p.innerText = 'a'; });
  T('innerText of two', '<p put><b put></b></p>', (p) => { p.innerText = 'a'; });
  T('innerText of nothing', '<p></p>', (p) => { p.innerText = ''; });
  T('innerText of one text, empty', '<p>a</p>', (p) => { p.innerText = ''; });
  T('innerText', '<p put></p>', (p) => { p.innerText = ''; });
  T('innerText lines', '<p put>x</p>', (p) => { p.innerText = 'a\nb\r\nc'; });
  T('innerText null', '<p put>x</p>', (p) => { p.innerText = null; });
  T('outerText', '<p>a<b put></b>c</p>', (p) => { p.querySelector('b').outerText = 'x'; });
  T('outerText lines', '<p>a<b put></b><i></i></p>', (p) => { p.querySelector('b').outerText = 'x\ny'; });
  T('outerText empty', '<p>a<b put></b>c</p>', (p) => { p.querySelector('b').outerText = ''; });
  T('outerText without parent', '<p></p>', () => { el('p').outerText = 'x'; });
  T('outerHTML between texts', '<p>a<b put></b>c</p>', (p) => { p.querySelector('b').outerHTML = 'x'; return p.childNodes.length; });
  T('outerHTML of an element between texts', '<p>a<b put></b>c</p>', (p) => { p.querySelector('b').outerHTML = '<i>x</i>'; return p.childNodes.length; });
  T('outerHTML empty', '<p>a<b put></b>c</p>', (p) => { p.querySelector('b').outerHTML = ''; return p.childNodes.length; });
  T('outerHTML text and element', '<p>a<b put></b>c</p>', (p) => { p.querySelector('b').outerHTML = 'x<i></i>y'; return p.childNodes.length; });
  T('adoptNode', '<p put></p>', (p) => document.adoptNode(p) === p);
  T('adoptNode of a script', '<p></p>', () => { const s = el('script'); s.text = 'ran()'; document.adoptNode(s); });
  T('normalize', '<p>a</p>', (p) => { p.append('b', '', el('i'), '', 'c', 'd'); p.normalize(); return p.childNodes.length; });
  for (const index of [0, -1, 1, -2, 5]) T(`table.deleteRow(${index})`, table, (t) => t.deleteRow(index));
  T('table.deleteRow(-1) without rows', '<table></table>', (t) => t.deleteRow(-1));
  for (const index of [0, -1, 1, 3, -2]) T(`table.insertRow(${index})`, table, (t) => name(t.insertRow(index)));
  T('table.insertRow() in an empty table', '<table></table>', (t) => name(t.insertRow()));
  T('table.insertRow() in an empty body', '<table><tbody></tbody><tfoot></tfoot></table>', (t) => name(t.insertRow()));
  T('table.insertRow() after the foot', '<table><tbody></tbody><tfoot><tr></tr></tfoot></table>', (t) => name(t.insertRow()));
  for (const index of [0, -1, 1, -2]) T(`row.deleteCell(${index})`, table, (t) => t.rows[0].deleteCell(index));
  for (const index of [0, -1, 1, 2, -2]) T(`row.insertCell(${index})`, table, (t) => name(t.rows[0].insertCell(index)));
  for (const index of [0, -1, 1, -2]) T(`tbody.deleteRow(${index})`, table, (t) => t.tBodies[0].deleteRow(index));
  for (const index of [0, -1, 1, 2, -2]) T(`tbody.insertRow(${index})`, table, (t) => name(t.tBodies[0].insertRow(index)));
  T('table.deleteCaption', table, (t) => t.deleteCaption());
  T('table.deleteTHead', table, (t) => t.deleteTHead());
  T('table.deleteTFoot', table, (t) => t.deleteTFoot());
  for (const property of ['caption', 'tHead', 'tFoot']) {
    const tag = property.toLowerCase();
    T(`table.${property} = null`, table, (t) => { t[property] = null; });
    T(`table.${property} = new`, table, (t) => { t[property] = el(tag); });
    T(`table.${property} = itself`, table, (t) => { t[property] = t[property]; });
    T(`table.${property} = first`, '<table><colgroup></colgroup><tbody></tbody></table>', (t) => { t[property] = el(tag); });
    T(`table.${property} = wrong`, table, (t) => { t[property] = el(tag === 'thead' ? 'tfoot' : 'thead'); });
    T(`table.${property} = div`, table, (t) => { t[property] = el('div'); });
    T(`table.${property} = text`, table, (t) => { t[property] = 'x'; });
  }
  T('table.tHead = its ancestor', '<table><thead><tr><td><table><thead put></thead></table></td></tr></thead></table>',
    (t) => { t.querySelector('table').tHead = t.tHead; });
  T('table.caption = its ancestor', '<table><caption><table><caption put></caption></table></caption></table>',
    (t) => { t.querySelector('table').caption = t.caption; });
  for (const method of ['createCaption', 'createTHead', 'createTFoot', 'createTBody']) {
    T(`table.${method}`, table, (t) => name(t[method]()));
    T(`table.${method} in an empty table`, '<table></table>', (t) => name(t[method]()));
    T(`table.${method} before others`, '<table><colgroup></colgroup><tbody></tbody><tfoot></tfoot></table>', (t) => name(t[method]()));
  }
  T('option.text', '<select><option put>a</option></select>', (s) => { s.options[0].text = 'x'; });
  T('select.length = 0', '<select><option put>a</option></select>', (s) => { s.length = 0; });
  T('select.length = 3', '<select><option put>a</option></select>', (s) => { s.length = 3; });
  T('select.length = 1', '<select><option put>a</option><optgroup><option put>b</option></optgroup><option>c</option></select>', (s) => { s.length = 1; });
  T('select.length too large', '<select><option>a</option></select>', (s) => { s.length = 100001; return s.length; });
  T('options.length = 0', '<select><option put>a</option></select>', (s) => { s.options.length = 0; });
  T('select.remove(0)', '<select><option put>a</option></select>', (s) => { s.remove(0); });
  T('select.remove(7)', '<select><option put>a</option></select>', (s) => { s.remove(7); });
  T('select.remove()', '<select><option put>a</option></select>', (s) => { s.remove(); });
  T('options.add', '<select></select>', (s) => { s.options.add(new Option('q')); });
  T('options.add before a number', '<select><option>a</option><option>b</option></select>', (s) => { s.options.add(new Option('q'), 1); });
  T('options.add before an element', '<select><option>a</option><option>b</option></select>', (s) => { s.add(new Option('q'), s.options[1]); });
  T('options.add in a group', '<select><optgroup><option>a</option></optgroup></select>', (s) => { s.add(new Option('q'), s.options[0]); });
  T('options.add before a number in a group', '<select><optgroup><option>a</option></optgroup></select>', (s) => { s.add(new Option('q'), 0); });
  T('options.add before no number', '<select><option>a</option></select>', (s) => { s.add(new Option('q'), 9); s.add(new Option('r'), -1); });
  T('options.add selected', '<select><option selected>a</option></select>', (s) => { s.add(new Option('q', 'q', true, true)); return s.selectedIndex; });
  T('options.add before itself', '<select><option put>a</option><option>b</option></select>', (s) => { s.add(s.options[0], 0); });
  T('options.add before a stranger', '<select><option>a</option></select>', (s) => { s.add(new Option('q'), el('option')); });
  T('options.add div', '<select></select>', (s) => { s.add(el('div')); });
  T('options.add its parent', '<optgroup><select></select></optgroup>', (g) => { const s = el('select'); const o = el('optgroup'); o.append(s); s.add(o); });
  T('options[0] =', '<select><option put>a</option></select>', (s) => { s.options[0] = new Option('q'); });
  T('options[2] =', '<select><option put>a</option></select>', (s) => { s.options[2] = new Option('q'); });
  T('options[1] = in a group', '<select><option>a</option><option put>b</option><optgroup><option>c</option></optgroup></select>', (s) => { s.options[1] = new Option('q'); });
  T('options[0] = the next', '<select><option put>a</option><option>b</option></select>', (s) => { s.options[0] = s.options[1]; });
  T('options[100001] =', '<select></select>', (s) => { s.options[100001] = new Option('q'); return s.length; });
  T('options[0] = undefined', '<select><option put>a</option></select>', (s) => { s.options[0] = undefined; });
  T('select[0] =', '<select><option put>a</option></select>', (s) => { s[0] = new Option('q'); });
  T('options[0] = null', '<select><option put>a</option></select>', (s) => { s.options[0] = null; });
  T('options[0] = itself', '<select><option put>a</option></select>', (s) => { s.options[0] = s.options[0]; });
  T('options[0] = div', '<select><option put>a</option></select>', (s) => { s.options[0] = el('div'); });
  T('select[0] = div', '<select><option put>a</option></select>', (s) => { s[0] = el('div'); });
  T('collection: add(div)', '<select></select>', (s) => { s.options.add(el('div')); });
  T('collection: add()', '<select></select>', (s) => { s.options.add(); });
  T('select.add()', '<select></select>', (s) => { s.add(); });
  T('collection: add before a stranger', '<select><option>a</option></select>', (s) => { s.options.add(new Option('q'), el('option')); });
  T('textarea.defaultValue', '<textarea></textarea>', (t) => { t.append(el('c-e')); t.defaultValue = 'x'; });
  T('output.value', '<output put>a</output>', (o) => { o.value = 'x'; });
  T('output.value, the same', '<output put>a</output>', (o) => { o.value = 'a'; });
  T('output.defaultValue', '<output put>a</output>', (o) => { o.defaultValue = 'x'; });
  T('output reset', '<form><output put>a</output></form>', (f) => { f.firstChild.value = 'b'; f.reset(); });
  T('title.text', '<title>a</title>', (t) => { t.text = 'x'; });
  T('a.text', '<a put></a>', (a) => { a.text = 'x'; });
  T('a.text empty', '<a put></a>', (a) => { a.text = ''; });
  T('script.text', '<script type=x put></scr' + 'ipt>', (s) => { s.text = 'x'; });
  T('script.textContent runs', '<p></p>', (p) => { const s = el('script'); p.append(s); s.textContent = 'ran()'; });
  T('script.innerText runs', '<p></p>', (p) => { const s = el('script'); p.append(s); s.innerText = 'ran()'; });
  T('script.text runs', '<p></p>', (p) => { const s = el('script'); p.append(s); s.text = 'ran()'; });
  T('script with a child element', '<p></p>', (p) => { const s = el('script'); const b = el('b'); b.textContent = 'ran();'; s.append(b); p.append(s); return s.textContent; });
  T('script with text and a child element', '<p></p>', (p) => { const s = el('script'); const b = el('b'); b.textContent = 'ran();'; s.append('ran();', b, 'ran()'); p.append(s); });
  T('script with an empty src', '<p></p>', (p) => { const s = el('script'); p.append(s); s.setAttribute('src', ''); s.text = 'ran()'; });
  const read = { script: 'text', title: 'text', a: 'text', option: 'text', textarea: 'value', output: 'value', style: 'textContent' };
  for (const [tag, property] of Object.entries(read)) {
    T(`${tag}.${property} of mixed content`, '<p></p>', (p) => {
      const e = el(tag), b = el('b'), s = el('script');
      e.type = 'x';
      b.textContent = ' in b ';
      s.type = 'x';
      s.textContent = ' in script ';
      e.append(' one \n two ', b, document.createComment('comment'), s, ' three ');
      p.append(e);
      return JSON.stringify([e[property], e.defaultValue]);
    });
  }
  T('document.title is read', '<p></p>', () => {
    const title = document.querySelector('title'), b = el('b');
    b.textContent = ' in b ';
    title.replaceChildren(' \t one \n\f two ', b, ' three\u00a0 ');
    return JSON.stringify(document.title);
  });
  T('document.title of an svg', '<svg><title>in svg</title></svg>', () => { const old = document.querySelector('title'); old.remove(); const title = document.title; document.head.append(old); return title; });
  T('document.title', '<p></p>', () => { document.title = 'new'; });
  T('document.title again', '<p></p>', () => { document.title = 'again'; });
  T('document.title without title', '<p></p>', () => { document.querySelector('title').remove(); document.title = 'third'; });
  const body = async (title, next) => {
    const old = document.body;
    log.length = 0;
    const m = new MutationObserver(() => {});
    m.observe(document, all);
    try { document.body = next; } catch (e) { log.push(`${e.name}: ${e.message}`); }
    const records = show(m.takeRecords());
    m.disconnect();
    await new Promise((done) => setTimeout(done, 20));
    out[title] = [log.join(' '), records, document.body === next];
    if (document.body !== old) document.documentElement.replaceChild(old, document.body);
  };
  const other = document.implementation.createHTMLDocument('');
  other.documentElement.remove();
  T('body of a document without elements', '<p></p>', () => { other.body = el('body'); });
  other.append(el('html'));
  T('body of a document without body', '<p></p>', () => { other.body = el('body'); return other.documentElement.outerHTML; });
  T('title of a document without head', '<p></p>', () => { other.title = 'x'; return other.documentElement.outerHTML; });
  const filled = el('body'), script = el('script');
  script.text = 'ran()';
  filled.append(script, el('c-e'));
  await body('document.body =', filled);
  await body('document.body = itself', document.body);
  await body('document.body = frameset', el('frameset'));
  await body('document.body = div', el('div'));
  await body('document.body = null', null);
  await body('document.body = text', 'x');
  return JSON.stringify(out);
})()
