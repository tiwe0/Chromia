// `TreeWalker`, `NodeIterator` and `DOMImplementation`.
(async () => {
  const out = {};
  const T = (title, run) => {
    try { out[title] = run(); } catch (e) { out[title] = `${e.name}: ${e.message}`; }
  };
  const el = (html) => { const e = document.createElement('div'); e.innerHTML = html; return e; };
  const name = (n) => n && (n.id || n.data || n.nodeName);
  const TREE = '<section id="a"><p id="a1"><b id="a1x"></b>one</p><p id="a2"></p></section><!--note--><section id="b"><p id="b1">two</p></section>';
  const all = (step) => { const seen = []; for (let n; (n = step()) && seen.length < 99;) seen.push(name(n)); return seen.join(' '); };
  const { FILTER_ACCEPT: YES, FILTER_REJECT: NO, FILTER_SKIP: SKIP, SHOW_ELEMENT, SHOW_COMMENT, SHOW_TEXT } = NodeFilter;

  // What the objects are.
  for (const type of [TreeWalker, NodeIterator, DOMImplementation]) {
    T(`members of ${type.name}`, () => Object.entries(Object.getOwnPropertyDescriptors(type.prototype)).map(([key, d]) => `${key} ${typeof d.value}${d.value && d.value.length >= 0 ? d.value.length : ''} ${d.get ? 'get' : ''}${d.set ? 'set' : ''} ${d.enumerable}`));
    T(`new ${type.name}`, () => new type());
  }
  const page = document.implementation.createHTMLDocument('title');
  const walker = document.createTreeWalker(page), iterator = document.createNodeIterator(page);
  T('kinds', () => [walker, iterator, document.implementation].map((o) => `${o} ${Object.getOwnPropertyNames(o)}`));
  T('instances', () => [walker instanceof TreeWalker, iterator instanceof NodeIterator, document.implementation instanceof DOMImplementation, document.implementation === document.implementation]);
  T('wrong this', () => TreeWalker.prototype.nextNode.call(iterator));
  T('wrong this of a getter', () => Object.getOwnPropertyDescriptor(NodeIterator.prototype, 'root').get.call(walker));
  T('hasFeature', () => document.implementation.hasFeature('a', 'b'));

  // Arguments.
  for (const method of ['createTreeWalker', 'createNodeIterator']) {
    const cases = {
      'nothing': [], 'null': [null], 'a text': ['div'], 'only the root': [page],
      'undefined': [page, undefined, undefined], 'null for all': [page, null, null], 'zero': [page, 0],
      'minus one': [page, -1], 'large': [page, 2 ** 32 + 5], 'text as a number': [page, '4'], 'an object': [page, {}],
      'function': [page, 1, () => 1], 'object': [page, 1, { acceptNode: () => 1 }], 'object without the method': [page, 1, {}],
      'number as a filter': [page, 1, 5], 'text as a filter': [page, 1, 'x'], 'false as a filter': [page, 1, false],
    };
    for (const [title, args] of Object.entries(cases)) {
      T(`${method} ${title}`, () => {
        const made = document[method](...args);
        return [made.root === args[0], made.whatToShow, typeof made.filter, made.filter === args[2], name(made.nextNode())];
      });
    }
  }
  T('read only', () => { 'use strict'; const w = document.createTreeWalker(document.body); w.root = document; w.whatToShow = 3; w.filter = 1; return [w.root === document.body, w.whatToShow, w.filter]; });
  for (const value of [null, undefined, 5, {}]) T(`currentNode = ${value}`, () => { const w = document.createTreeWalker(document.body); w.currentNode = value; return name(w.currentNode); });

  // Filters.
  const answers = { true: true, false: false, undefined, null: null, 0: 0, 1: 1, 2: 2, 3: 3, 4: 4, '"1"': '1', '"2"': '2', 65537: 65537, 1.9: 1.9, NaN, object: { valueOf: () => 1 } };
  for (const [title, answer] of Object.entries(answers)) {
    T(`filter that returns ${title}`, () => {
      const filter = (n) => (n.id === 'a' ? answer : YES);
      const w = document.createTreeWalker(el(TREE), SHOW_ELEMENT, filter), i = document.createNodeIterator(el(TREE), SHOW_ELEMENT, filter);
      const first = document.createTreeWalker(el(TREE), SHOW_ELEMENT, filter), last = document.createTreeWalker(el(TREE), SHOW_ELEMENT, filter);
      last.lastChild();
      return [all(() => w.nextNode()), all(() => w.previousNode()), all(() => i.nextNode()), name(first.firstChild()), name(last.previousSibling())];
    });
  }
  T('filter gets', () => { const got = []; const f = function (...args) { got.push([this === window, args.length, name(args[0])]); return YES; }; document.createTreeWalker(el('<i></i>'), 1, f).nextNode(); return got; });
  T('acceptNode gets', () => { const got = []; let reads = 0; const f = { get acceptNode() { reads += 1; return function (...args) { got.push([this === f, args.length]); return YES; }; } }; const w = document.createTreeWalker(el('<i></i><b></b>'), 1, f); w.nextNode(); w.nextNode(); return [got, reads]; });
  T('acceptNode that is none', () => document.createTreeWalker(el('<i></i>'), 1, { acceptNode: 5 }).nextNode());
  T('acceptNode of an iterator that is none', () => document.createNodeIterator(el('<i></i>'), 1, {}).nextNode());
  T('acceptNode set later', () => { const f = {}; const w = document.createTreeWalker(el('<i></i>'), 1, f); f.acceptNode = () => YES; return name(w.nextNode()); });
  T('kinds that are not shown do not reach the filter', () => { const got = []; const w = document.createTreeWalker(el(TREE), SHOW_COMMENT, (n) => { got.push(name(n)); return SKIP; }); w.nextNode(); return got; });
  T('filter that throws', () => { const e = new Error('no'); const w = document.createTreeWalker(el(TREE), 1, () => { throw e; }); const seen = []; for (const k of [1, 2]) try { w.nextNode(); } catch (x) { seen.push(x === e); } return [seen, name(w.currentNode)]; });
  T('filter that throws in an iterator', () => { let n = 0; const i = document.createNodeIterator(el(TREE), 1, () => { if (++n === 2) throw new Error('no'); return YES; }); const seen = []; for (const k of [1, 2, 3]) try { seen.push(name(i.nextNode())); } catch (x) { seen.push(x.message); } return [seen, name(i.referenceNode), i.pointerBeforeReferenceNode]; });
  for (const method of ['createTreeWalker', 'createNodeIterator']) {
    T(`${method}: filter that asks again`, () => { const seen = []; const t = document[method](el(TREE), 1, () => { try { t.nextNode(); } catch (e) { seen.push(`${e.name}: ${e.message}`, e.code); } return YES; }); return [name(t.nextNode()), name(t.nextNode()), seen.slice(0, 2)]; });
  }
  T('filter that moves the walker', () => { const r = el(TREE); const w = document.createTreeWalker(r, 1, (n) => { if (n.id === 'a1') w.currentNode = r.querySelector('#b'); return n.id === 'a1' ? SKIP : YES; }); return [name(w.nextNode()), name(w.nextNode()), name(w.nextNode())]; });

  // A walker outside of its root.
  T('outside of the root', () => { const other = el('<i id="x"><u id="y"></u></i><b id="z"></b>'); const r = []; for (const step of ['nextNode', 'previousNode', 'firstChild', 'lastChild', 'nextSibling', 'previousSibling', 'parentNode']) for (const from of [other, other.firstChild, other.lastChild]) { const w = document.createTreeWalker(document.body, 1); w.currentNode = from; r.push(`${step} ${name(from)}: ${name(w[step]())}`); } return r; });
  T('above the root', () => { const d = el(TREE); const r = []; for (const step of ['nextNode', 'previousNode', 'nextSibling', 'parentNode']) { const w = document.createTreeWalker(d.firstChild, 1); w.currentNode = d; r.push(`${step}: ${name(w[step]())}`); } return r; });
  T('templates and shadow trees are left out', () => { const d = el('<template><i></i></template><p></p>'); d.lastChild.attachShadow({ mode: 'open' }).innerHTML = '<u></u>'; return [all(((w) => () => w.nextNode())(document.createTreeWalker(d))), all(((w) => () => w.nextNode())(document.createTreeWalker(d.lastChild.shadowRoot)))]; });
  T('document with a doctype', () => { const d = document.implementation.createHTMLDocument('t'); const show = (what) => { const i = document.createNodeIterator(d, what); return all(() => i.nextNode()); }; return [show(0xffffffff), show(512), show(256), show(4)]; });

  // Scripts that remove and add nodes on the way.
  const list = (n) => el(Array.from({ length: n }, (_, k) => `<i id="${k + 1}"></i>`).join(''));
  const where = (i) => `${name(i.referenceNode)} ${i.pointerBeforeReferenceNode}`;
  T('iterator that removes', () => { const r = list(5); const i = document.createNodeIterator(r, 1); i.nextNode(); for (let n; (n = i.nextNode());) n.remove(); return [r.children.length, where(i)]; });
  T('iterator that removes comments', () => { const r = el('<!--1--><!--2-->text<!--3--><!--4-->'); const i = document.createNodeIterator(r, SHOW_COMMENT); for (let n; (n = i.nextNode());) n.remove(); return r.innerHTML; });
  T('iterator that adds', () => { const r = list(2), i = document.createNodeIterator(r, 1), seen = []; for (let n; (n = i.nextNode()) && seen.length < 20;) { seen.push(name(n)); if (n.id) n.before(document.createElement('u')); } return seen; });
  T('iterator that adds behind', () => { const r = list(2), i = document.createNodeIterator(r, 1), seen = []; for (let n; (n = i.nextNode()) && seen.length < 9;) { seen.push(name(n)); if (n.id) n.after(document.createElement('u')); } return seen; });
  const ways = {
    remove: (n) => n.remove(), removeChild: (n) => n.parentNode.removeChild(n), replaceWith: (n) => n.replaceWith('new'), 'innerHTML of the parent': (n) => { n.parentNode.innerHTML = '<s></s>'; },
    'textContent of the parent': (n) => { n.parentNode.textContent = 'new'; }, 'append elsewhere': (n) => el('').append(n), 'append to the same': (n) => n.parentNode.append(n), 'moveBefore': (n) => { const p = n.parentNode; p.moveBefore(n, p.firstChild); }, adoptNode: (n) => document.implementation.createHTMLDocument('').adoptNode(n), outerHTML: (n) => { n.outerHTML = '<s></s><s></s>'; }, 'range': (n) => { const r = document.createRange(); r.selectNode(n); r.deleteContents(); },
  };
  for (const [way, go] of Object.entries(ways)) {
    for (const back of [false, true]) {
      T(`${way} at the reference${back ? ', on the way back' : ''}`, () => {
        const d = document.createElement('div'); d.innerHTML = TREE; document.body.append(d);
        const seen = [];
        for (const id of ['a', 'a1', 'a2', 'b', 'b1']) {
          const r = el(TREE); document.body.append(r);
          const i = document.createNodeIterator(r); while (name(i.nextNode()) !== id);
          if (back) i.previousNode();
          go(r.querySelector(`#${id}`));
          seen.push(`${id}: ${where(i)} > ${name(i.nextNode())}`);
          r.remove();
        }
        d.remove();
        return seen;
      });
    }
  }
  T('the root leaves', () => { const d = el(TREE), a = d.firstChild, i = document.createNodeIterator(a); i.nextNode(); i.nextNode(); a.remove(); return [where(i), name(i.nextNode())]; });
  T('a parent of the root leaves', () => { const d = el(TREE), i = document.createNodeIterator(d.querySelector('#a1')); i.nextNode(); i.nextNode(); d.firstChild.remove(); return [where(i), name(i.nextNode())]; });
  T('detach', () => { const i = document.createNodeIterator(el(TREE), 1); i.nextNode(); return [String(i.detach()), name(i.nextNode())]; });
  T('filter that removes what it gets', () => { const r = list(4); const i = document.createNodeIterator(r, 1, (n) => { if (n.id === '2' || n.id === '3') n.remove(); return n.id === '2' ? SKIP : YES; }); const seen = []; for (let n; (n = i.nextNode()) && seen.length < 9;) seen.push(name(n), where(i)); return [seen, r.innerHTML]; });
  T('filter that removes the rest', () => { const r = list(4); const i = document.createNodeIterator(r, 1, (n) => { if (n.id === '2') r.textContent = ''; return SKIP; }); return [name(i.nextNode()), where(i)]; });

  // How libraries use them.
  T('a template with holes', () => {
    const w = document.createTreeWalker(document, SHOW_ELEMENT | SHOW_COMMENT), t = document.createElement('template');
    t.innerHTML = '<p>Price: <b><!--?--></b></p><p><!--?--></p>';
    const parts = [], found = []; let n, k = 0;
    w.currentNode = t.content;
    while ((n = w.nextNode()) !== null) { if (n.nodeType === 8) parts.push(k); k++; }
    const copy = document.importNode(t.content, true); w.currentNode = copy; n = w.nextNode(); k = 0;
    while (n !== null && parts.length > found.length) { if (parts.includes(k)) found.push(n); n = w.nextNode(); k++; }
    found.forEach((c, j) => c.replaceWith(String(j + 1)));
    w.currentNode = document;
    return [parts, el('').appendChild(copy.firstChild).outerHTML];
  });
  T('a sanitizer', () => {
    const d = document.implementation.createHTMLDocument(''); d.body.innerHTML = '<x-a>1<img src=x onerror=a()></x-a><iframe srcdoc="<script>a()</script>"></iframe><svg><script>b()</script><a href="javascript:c()">2</a></svg><p onclick="d()">3</p>';
    const i = d.createNodeIterator(d.body, SHOW_ELEMENT | SHOW_COMMENT | SHOW_TEXT, null), bad = /^(x-a|iframe|script)$/i;
    for (let n; (n = i.nextNode());) { if (bad.test(n.nodeName)) { if (n.nodeName === 'X-A') for (const c of [...n.childNodes].reverse()) n.parentNode.insertBefore(c.cloneNode(true), n.nextSibling); n.remove(); continue; } for (const a of [...(n.attributes || [])]) if (/^on|^href$/.test(a.name)) n.removeAttribute(a.name); }
    return d.body.innerHTML;
  });

  // Random trees, filters and steps. Every walk is one string.
  let seed = 7;
  const random = (n) => { seed = (Math.imul(seed, 1103515245) + 12345) >>> 0; return (seed >>> 8) % n; };
  const grow = (size) => { const root = document.createElement('div'); root.id = '0'; const nodes = [root]; for (let k = 1; k < size; k++) { const parent = nodes[random(nodes.length)]; const kind = random(5); const n = kind ? document.createElement('i') : kind === 0 && random(2) ? document.createComment(`c${k}`) : document.createTextNode(`t${k}`); if (n.nodeType === 1) { n.id = String(k); nodes.push(n); } parent.insertBefore(n, parent.childNodes[random(parent.childNodes.length + 1)] || null); } return [root, nodes]; };
  const filters = (n) => [null, (x) => 1 + ((x.id || 1) * 7 + n) % 3, (x) => (((x.id || 1) * 5 + n) % 4 ? YES : NO), (x) => (((x.id || 1) * 5 + n) % 3 ? YES : SKIP), { acceptNode: (x) => 1 + ((x.id || 1) * 3 + n) % 3 }];
  const STEPS = ['nextNode', 'previousNode', 'firstChild', 'lastChild', 'nextSibling', 'previousSibling', 'parentNode'];
  for (let round = 0; round < 40; round++) {
    T(`random walk ${round}`, () => {
      const [root, nodes] = grow(5 + random(30)), filter = filters(round)[round % 5];
      const w = document.createTreeWalker(random(3) ? root : nodes[random(nodes.length)], random(3) ? 0xffffffff : 1 + random(200), filter), seen = [];
      for (let k = 0; k < 60; k++) { if (!random(9)) w.currentNode = nodes[random(nodes.length)]; const step = STEPS[random(7)]; seen.push(name(w[step]()) || '-'); }
      return seen.join(' ');
    });
    T(`random iterator ${round}`, () => {
      const [root, nodes] = grow(5 + random(30)), its = [0, 1, 2].map((k) => document.createNodeIterator(k ? nodes[random(nodes.length)] : root, random(3) ? 0xffffffff : 1 + random(200), filters(round)[(round + k) % 5])), seen = [];
      for (let k = 0; k < 60; k++) {
        const i = its[random(3)];
        if (!random(4)) { const n = nodes[random(nodes.length)], to = nodes[random(nodes.length)]; if (random(2)) n.remove(); else if (!n.contains(to)) to.insertBefore(n, to.childNodes[random(to.childNodes.length + 1)] || null); }
        seen.push(`${name(random(3) ? i.nextNode() : i.previousNode()) || '-'}:${name(i.referenceNode)}${i.pointerBeforeReferenceNode ? '<' : ''}`);
      }
      return seen.join(' ');
    });
  }
  return JSON.stringify(out);
})()
