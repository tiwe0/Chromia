(() => {
  const out = {}, log = [], take = () => log.splice(0);
  const run = (name, f) => { let v; try { v = f(); } catch (e) { v = `${e.name}: ${e.message}`; } out[name] = v === undefined ? 'undefined' : v; take(); };
  const el = (t, h = '') => { const e = document.createElement(t); e.innerHTML = h; return e; };
  const at = e => `${e.id}${e.isConnected ? '' : '-'}`;
  class A extends HTMLElement { static observedAttributes = ['a']; constructor() { super(); log.push('new ' + this.id + ':' + this.attributes.length + ':' + this.childNodes.length); } connectedCallback() { log.push('in ' + at(this) + ':' + this.childNodes.length); } disconnectedCallback() { log.push('out ' + at(this)); } adoptedCallback(o, n) { log.push('adopted ' + at(this) + (o === document) + (n === document)); } attributeChangedCallback(n, o, v, ns) { log.push(`${n} ${o}->${v} ${ns}`); } }
  customElements.define('x-a', A);
  const body = document.body, isA = n => n instanceof A;
  run('createElement', () => [isA(document.createElement('x-a')), take()]);
  run('createElementNS', () => [isA(document.createElementNS('http://www.w3.org/1999/xhtml', 'x-a')), isA(document.createElementNS('http://www.w3.org/2000/svg', 'x-a')), take()]);
  run('constructor', () => [isA(new A()), take()]);
  run('innerHTML, detached', () => { const d = el('div', '<x-a id=1 a=1>t<x-a id=2></x-a></x-a>'); return [isA(d.firstChild), take()]; });
  run('innerHTML, template', () => { const t = el('template', '<x-a id=1 a=1></x-a>'); const r = [isA(t.content.firstChild), take()]; const c = t.content.cloneNode(true); r.push(isA(c.firstChild), take()); const i = document.importNode(t.content, true); r.push(isA(i.firstChild), take()); body.append(i); r.push(take()); body.append(c); r.push(take()); body.append(t.content); r.push(take()); return r; });
  run('innerHTML, adoptNode of a template', () => { const t = el('template', '<x-a id=1></x-a>'); const n = document.adoptNode(t.content.firstChild); return [isA(n), take()]; });
  run('innerHTML, detached node moved into a template', () => { const t = el('template'), d = el('div', '<x-a id=1></x-a>'); take(); t.content.append(d); return take(); });
  run('contextual fragment', () => { const f = document.createRange().createContextualFragment('<x-a id=1></x-a>'); return [isA(f.firstChild), take()]; });
  run('insertAdjacentHTML, detached', () => { const d = el('div'); d.insertAdjacentHTML('beforeend', '<x-a id=1></x-a>'); return [isA(d.firstChild), take()]; });
  run('outerHTML, detached', () => { const d = el('div', '<p></p>'); d.firstChild.outerHTML = '<x-a id=1></x-a>'; return [isA(d.firstChild), take()]; });
  run('other document', () => { const o = document.implementation.createHTMLDocument(''); o.body.innerHTML = '<x-a id=1></x-a>'; const e = o.body.firstChild, r = [isA(e), take()]; body.append(e); r.push(isA(e), take()); o.body.append(e); r.push(take()); const c = o.createElement('x-a'); r.push(isA(c), take()); document.adoptNode(c); r.push(isA(c), take()); return r; });
  run('DOMParser', () => { const o = new DOMParser().parseFromString('<x-a id=1></x-a>', 'text/html'); const e = o.body.firstChild, r = [isA(e), take()]; const i = document.importNode(e, true); r.push(isA(i), take()); body.append(e); r.push(isA(e), take()); return r; });
  run('cloneNode', () => { const d = el('div', '<x-a id=1 a=1></x-a>'); take(); const c = d.cloneNode(true); return [isA(c.firstChild), take()]; });
  run('define late', () => { const d = el('div', '<x-b id=1></x-b>'); body.append(d); const e = el('div', '<x-b id=2></x-b>'), t = el('template', '<x-b id=3></x-b>'); const f = document.createElement('div'); f.attachShadow({ mode: 'closed' }).innerHTML = '<x-b id=4></x-b>'; body.append(f); customElements.define('x-b', class extends A {}); const r = [take(), e.firstChild.constructor.name]; body.append(e); r.push(take()); customElements.upgrade(t.content); r.push(take()); const g = el('div', '<x-c id=5></x-c>'); customElements.define('x-c', class extends A {}); customElements.upgrade(g); r.push(take()); return r; });
  run('upgrade goes into shadow trees', () => { const d = el('div'); d.attachShadow({ mode: 'open' }).innerHTML = '<x-d id=1></x-d>'; customElements.define('x-d', class extends A {}); customElements.upgrade(d); return take(); });
  run('move', () => { const d = el('div', '<x-a id=1></x-a>'); body.append(d); take(); body.append(d); const r = [take()]; d.append(d.firstChild); r.push(take()); body.prepend(d.firstChild); r.push(take()); return r; });
  run('textContent', () => { const d = el('div', '<x-a id=1></x-a><x-a id=2></x-a>'); body.append(d); take(); d.textContent = 'x'; return take(); });
  run('replaceChildren', () => { const d = el('div', '<x-a id=1></x-a><x-a id=2></x-a>'); body.append(d); take(); d.replaceChildren(el('p', '<x-a id=3></x-a>')); return take(); });
  run('replaceWith', () => { const d = el('div', '<x-a id=1></x-a>'); body.append(d); take(); d.firstChild.replaceWith(el('p', '<x-a id=3></x-a>')); return take(); });
  run('a fragment of several', () => { const f = document.createDocumentFragment(); f.append(document.createElement('x-a'), document.createElement('x-a')); f.firstChild.id = 1; f.lastChild.id = 2; f.firstChild.append(document.createElement('x-a')); f.firstChild.firstChild.id = 3; take(); body.append(f); return take(); });
  run('removal in a callback', () => { class R extends HTMLElement { connectedCallback() { log.push('in ' + this.id); document.getElementById('r2')?.remove(); } disconnectedCallback() { log.push('out ' + this.id); } } customElements.define('x-r', R); const d = el('div', '<x-r id=r1></x-r><x-r id=r2></x-r>'); body.append(d); return take(); });
  run('attributes', () => { const e = document.createElement('x-a'); take(); e.setAttribute('a', '1'); e.setAttribute('a', '1'); e.setAttribute('b', '1'); e.removeAttribute('a'); e.removeAttribute('a'); e.setAttributeNS('urn:x', 'x:a', '2'); e.toggleAttribute('a'); return take(); });
  run('parser reads children later', () => { document.body.insertAdjacentHTML('beforeend', '<x-a id=1><b></b><i></i></x-a>'); return take(); });
  return JSON.stringify(out, null, 1);
})()
