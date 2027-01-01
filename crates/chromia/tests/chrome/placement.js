(() => {
  const out = {}, SVG = 'http://www.w3.org/2000/svg';
  const run = (name, f) => { let v; try { v = f(); } catch (e) { v = `${e.name}: ${e.message}`; } out[name] = v === undefined ? 'undefined' : v; };
  const newDoc = () => { const d = document.implementation.createHTMLDocument(''); return d; };
  const nodes = {
    document: () => newDoc(), fragment: () => { const f = document.createDocumentFragment(); f.append('t'); return f; },
    elements: () => { const f = document.createDocumentFragment(); f.append(document.createElement('i'), document.createElement('b')); return f; },
    empty: () => document.createDocumentFragment(),
    shadow: () => document.createElement('div').attachShadow({ mode: 'open' }), element: () => document.createElement('i'), text: () => document.createTextNode('t'),
    comment: () => document.createComment('c'), doctype: () => document.implementation.createDocumentType('html', '', ''),
  };
  const parents = {
    document: () => newDoc(), bare: () => { const d = newDoc(); d.documentElement.remove(); return d; }, 'no doctype': () => { const d = newDoc(); d.doctype.remove(); return d; }, blank: () => { const d = newDoc(); d.replaceChildren(); return d; },
    fragment: () => document.createDocumentFragment(), element: () => document.createElement('p'),
  };
  const show = p => [...p.childNodes].map(n => n.nodeName).join(' ');
  for (const [p, makeParent] of Object.entries(parents)) for (const [n, make] of Object.entries(nodes)) {
    run(`${p} append ${n}`, () => { const a = makeParent(); a.append(make()); return show(a); });
    if (p !== 'fragment' && p !== 'element') {
      run(`${p} prepend ${n}`, () => { const a = makeParent(); a.prepend(make()); return show(a); });
      run(`${p} replaceChildren ${n}`, () => { const a = makeParent(); a.replaceChildren(make()); return show(a); });
      run(`${p} replace first by ${n}`, () => { const a = makeParent(); a.firstChild && a.replaceChild(make(), a.firstChild); return show(a); });
      run(`${p} replace last by ${n}`, () => { const a = makeParent(); a.lastChild && a.replaceChild(make(), a.lastChild); return show(a); });
    }
  }
  for (const parent of ['text', 'comment', 'doctype']) {
    run(`${parent} appendChild`, () => nodes[parent]().appendChild(nodes.element()));
    run(`${parent} insertBefore`, () => nodes[parent]().insertBefore(nodes.element(), null));
    run(`${parent} replaceChild`, () => nodes[parent]().replaceChild(nodes.element(), nodes.element()));
    run(`${parent} removeChild`, () => nodes[parent]().removeChild(nodes.element()));
  }
  const inP = t => { const p = document.createElement('p'); p.append(t); return p; };
  for (const [n, make] of Object.entries(nodes)) {
    for (const m of ['before', 'after', 'replaceWith']) {
      run(`element ${m} ${n}`, () => { const e = nodes.element(), p = inP(e); e[m](make()); return show(p); });
      run(`text ${m} ${n}`, () => { const e = nodes.text(), p = inP(e); e[m](make()); return show(p); });
      run(`root ${m} ${n}`, () => { const d = newDoc(); d.documentElement[m](make()); return show(d); });
      run(`doctype ${m} ${n}`, () => { const d = newDoc(); d.doctype[m](make()); return show(d); });
    }
    run(`appendChild ${n}`, () => { const p = document.createElement('p'); p.appendChild(make()); return show(p); });
    run(`insertBefore ${n}`, () => { const p = document.createElement('p'); p.insertBefore(make(), null); return show(p); });
    run(`replaceChild ${n}`, () => { const e = nodes.element(), p = inP(e); p.replaceChild(make(), e); return show(p); });
    run(`insertNode ${n}`, () => { const p = inP(nodes.element()), r = document.createRange(); r.setStart(p, 0); r.insertNode(make()); return show(p); });
    run(`surroundContents ${n}`, () => { const p = inP(nodes.element()), r = document.createRange(); r.selectNodeContents(p); r.surroundContents(make()); return show(p); });
    run(`insertBefore stranger ${n}`, () => { const p = document.createElement('p'); p.insertBefore(make(), document.createElement('b')); return show(p); });
  }
  for (const where of ['beforebegin', 'afterbegin', 'beforeend', 'afterend']) {
    run(`insertAdjacentElement ${where} alone`, () => { const r = document.createElement('p').insertAdjacentElement(where, nodes.element()); return r && r.nodeName; });
    run(`insertAdjacentElement ${where} root`, () => { const d = newDoc(); const r = d.documentElement.insertAdjacentElement(where, nodes.element()); return [r && r.nodeName, show(d)]; });
    run(`insertAdjacentText ${where} alone`, () => { const e = document.createElement('p'); e.insertAdjacentText(where, 'x'); return e.outerHTML; });
    run(`insertAdjacentText ${where} root`, () => { const d = newDoc(); d.documentElement.insertAdjacentText(where, 'x'); return show(d); });
  }
  run('insertBefore itself', () => { const a = nodes.element(), b = nodes.comment(), p = inP(a); p.append(b); p.insertBefore(a, a); const r = [show(p)]; p.insertBefore(b, b); r.push(show(p)); p.insertBefore(a, b); r.push(show(p)); p.replaceChild(a, a); r.push(show(p)); p.replaceChild(a, b); r.push(show(p)); return r; });
  run('replaceChild stranger', () => document.createElement('p').replaceChild(nodes.element(), nodes.element()));
  run('removeChild stranger', () => document.createElement('p').removeChild(nodes.element()));
  run('replaceChild null', () => document.createElement('p').replaceChild(null, nodes.element()));
  run('replaceChild by null', () => document.createElement('p').replaceChild(nodes.element(), null));
  run('appendChild null', () => document.createElement('p').appendChild(null));
  run('appendChild nothing', () => document.createElement('p').appendChild());
  run('insertBefore one', () => document.createElement('p').insertBefore(nodes.element()));
  run('insertBefore undefined', () => { const p = inP(nodes.comment()); p.insertBefore(nodes.element(), undefined); return show(p); });
  run('insertBefore string', () => document.createElement('p').insertBefore(nodes.element(), 'x'));
  run('insertBefore null first', () => document.createElement('p').insertBefore(null, null));
  run('removeChild null', () => document.createElement('p').removeChild(null));
  run('removeChild nothing', () => document.createElement('p').removeChild());
  run('replaceChild one', () => document.createElement('p').replaceChild(nodes.element()));
  run('append strings', () => { const p = document.createElement('p'); p.append('a', null, undefined, 3, { toString: () => 'o' }); return p.innerHTML; });
  run('append nothing', () => { const p = document.createElement('p'); p.append(); p.prepend(); p.replaceChildren(); return show(p); });
  run('append into document text', () => { const d = newDoc(); d.append('x'); return show(d); });
  return JSON.stringify(out, null, 1);
})()
