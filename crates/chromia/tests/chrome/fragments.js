(() => {
  const out = {};
  const run = (name, f) => { let v; try { v = f(); } catch (e) { v = `${e.name}: ${e.message}`; } out[name] = v === undefined ? 'undefined' : v; };
  const SVG = 'http://www.w3.org/2000/svg', MATH = 'http://www.w3.org/1998/Math/MathML';
  // Tags and namespaces of everything below a node.
  const short = { 'http://www.w3.org/1999/xhtml': '', [SVG]: 'svg:', [MATH]: 'math:' };
  const tree = node => Array.from((node.content || node).childNodes).map(n =>
    n.nodeType === 3 ? JSON.stringify(n.data) : n.nodeType === 8 ? `<!--${n.data}-->` :
    `${short[n.namespaceURI]}${n.localName}${n.attributes.length ? `[${n.getAttributeNames()}]` : ''}(${tree(n)})`).join(' ');
  const make = (tag, ns) => ns ? document.createElementNS(ns, tag) : document.createElement(tag);
  const all = '<tr><td>1</td></tr><td>2</td><option>3</option><li>4</li><col><circle r="1"></circle><p>5<div>6</div>';
  for (const tag of ['div', 'table', 'tbody', 'thead', 'tr', 'td', 'caption', 'colgroup', 'select', 'optgroup', 'option', 'ul', 'p', 'button', 'a', 'template', 'html', 'head', 'body', 'frameset', 'title', 'textarea', 'style', 'script', 'noscript', 'iframe', 'xmp', 'plaintext', 'noembed', 'form', 'x-card', 'circle'])
    run(`<${tag}>`, () => { const e = make(tag); e.innerHTML = all; return tree(e); });
  for (const [tag, ns] of [['svg', SVG], ['g', SVG], ['foreignObject', SVG], ['title', SVG], ['desc', SVG], ['style', SVG], ['math', MATH], ['mi', MATH], ['annotation-xml', MATH]])
    run(`${short[ns]}${tag}`, () => { const e = make(tag, ns); e.innerHTML = all; return tree(e); });
  run('svg icons', () => { const e = make('svg', SVG); e.innerHTML = '<linearGradient id="g"><stop offset="0"/></linearGradient><clippath><use xlink:href="#a" viewbox="0 0 1 1"/></clippath><text>x</text>'; return [tree(e), e.outerHTML, e.querySelector('stop') instanceof SVGStopElement]; });
  run('cells by rows', () => { const t = make('tbody'); t.innerHTML = '<tr><td>1</td><td>2</td></tr>'; return [t.rows.length, t.rows[0].cells.length, t.outerHTML]; });
  run('text in a table', () => { const d = make('div'); d.innerHTML = '<table>a<tr>b<td>c</td></tr>d</table>'; return tree(d); });
  run('end tags', () => { const d = make('div'); d.innerHTML = '</div></body><p>a</p></br></p>'; return tree(d); });
  run('outerHTML of a row', () => { const t = make('tbody'); t.innerHTML = '<tr id=a></tr><tr id=b></tr>'; t.firstChild.outerHTML = '<tr id=c><td>x</td></tr><tr id=d></tr>'; return tree(t); });
  run('outerHTML of a shape', () => { const s = make('svg', SVG); s.innerHTML = '<g></g>'; s.firstChild.outerHTML = '<circle r="1"></circle>'; return tree(s); });
  run('outerHTML in a fragment', () => { const f = document.createDocumentFragment(); f.append(make('tr')); f.firstChild.outerHTML = '<tr><td>x</td></tr><p>y'; return tree(f); });
  run('outerHTML without a parent', () => { const e = make('p'); e.outerHTML = '<b></b>'; return e.outerHTML; });
  run('insertAdjacentHTML', () => { const t = make('table'); t.innerHTML = '<tbody><tr id=r></tr></tbody>'; const r = t.querySelector('#r'); r.insertAdjacentHTML('beforebegin', '<tr id=before>'); r.insertAdjacentHTML('afterbegin', '<td id=first>'); r.insertAdjacentHTML('beforeend', '<td id=last>'); r.insertAdjacentHTML('afterend', '<tr id=after>'); return t.outerHTML; });
  run('insertAdjacentHTML in html', () => { const h = make('html'); h.insertAdjacentHTML('beforeend', '<head><title>t</title></head><body class=x><p>a'); return tree(h); });
  run('insertAdjacentHTML in select', () => { const s = make('select'); s.insertAdjacentHTML('beforeend', '<option value=1>a<option value=2 selected>b'); return [s.options.length, s.value]; });
  const range = (node, offset) => { const r = document.createRange(); r.setStart(node, offset); return r; };
  run('createContextualFragment', () => { const t = make('tbody'); t.innerHTML = '<tr><td>x</td></tr>'; return [range(document, 0), range(document.body, 0), range(t, 0), range(t.querySelector('td').firstChild, 0), range(make('svg', SVG), 0), range(document.createTextNode('a'), 0), range(document.createDocumentFragment(), 0), range(make('html'), 0)].map(r => { const f = r.createContextualFragment(all); return [f.nodeType, tree(f)]; }); });
  run('shadow root', () => { const h = make('div'); const s = h.attachShadow({ mode: 'open' }); s.innerHTML = all; return tree(s); });
  run('template', () => { const t = make('template'); t.innerHTML = '<tr><td>1</td></tr><td>2</td>'; const u = make('template'); u.innerHTML = '<td>a</td>'; return [tree(t), t.childNodes.length, tree(u), t.outerHTML]; });
  run('template with noscript', () => { const t = make('template'); t.innerHTML = '<noscript><p>x</p></noscript>'; return [tree(t), t.innerHTML]; });
  run('noscript here', () => { const d = make('div'); d.innerHTML = '<noscript><p>x</p></noscript>'; return [tree(d), d.innerHTML]; });
  const other = document.implementation.createHTMLDocument('');
  run('noscript in another document', () => { other.body.innerHTML = '<noscript><p>x</p></noscript>'; const n = other.createElement('noscript'); n.textContent = 'a<b'; return [tree(other.body), other.body.innerHTML, n.outerHTML]; });
  run('noscript in DOMParser', () => { const d = new DOMParser().parseFromString('<head><noscript><link rel=x><img></noscript></head><noscript><img src=a></noscript>', 'text/html'); return [d.documentElement.outerHTML, d.querySelectorAll('img').length]; });
  run('nested form', () => { const f = make('form'); f.innerHTML = '<form id=a><input></form><div><form id=b></form></div>'; const d = make('div'); d.innerHTML = '<form id=a><form id=b><input></form></form>'; const i = f.appendChild(make('p')); i.innerHTML = '<form id=c><b></b></form>'; return [tree(f), tree(d)]; });
  run('setHTMLUnsafe', () => { const t = make('tbody'); t.setHTMLUnsafe('<tr><td>1</td></tr>'); const d = make('div'); d.setHTMLUnsafe('<p><template shadowrootmode=open><b>s</b></template>x</p>'); return [tree(t), tree(d), !!d.firstChild.shadowRoot]; });
  run('names of elements', () => ['svg', 'circle', 'text', 'image', 'set', 'view', 'mi', 'Foo'].map(n => { const e = make(n); return [e.tagName, e.nodeName, e.namespaceURI === 'http://www.w3.org/1999/xhtml', e.constructor.name]; }));
  run('equal', () => { const d = make('div'); d.innerHTML = '<p class="a">x</p>'; const p = make('p'); p.className = 'a'; p.append('x'); return [p.isEqualNode(d.firstChild), d.firstChild.isEqualNode(p)]; });
  run('host in its own tree', () => { const h = make('div'); const s = h.attachShadow({ mode: 'open', serializable: true }); const i = s.appendChild(make('p')); return [() => s.appendChild(h), () => i.append(h), () => s.insertBefore(h, i), () => s.replaceChildren(h), () => s.replaceChild(h, i), () => { const o = make('b'); o.append(h); i.append(o); }].map(f => { try { f(); return 'done'; } catch (e) { return `${e.name}: ${e.message}`; } }).concat(h.getHTML({ serializableShadowRoots: true })); });
  run('template in its own content', () => { const t = make('template'); const i = t.content.appendChild(make('p')); return [() => t.content.appendChild(t), () => i.append(t), () => { const o = make('b'); o.append(t); t.content.prepend(o); }].map(f => { try { f(); return 'done'; } catch (e) { return `${e.name}: ${e.message}`; } }).concat(t.outerHTML); });
  return JSON.stringify(out, null, 1);
})()
