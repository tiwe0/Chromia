(() => {
  const out = {};
  const t = (name, f) => {
    try { out[name] = JSON.stringify(f()); } catch (e) { out[name] = `throws ${e.name}`; }
  };
  const XHTML = 'http://www.w3.org/1999/xhtml', SVG = 'http://www.w3.org/2000/svg', XMLNS = 'http://www.w3.org/2000/xmlns/';
  const write = (node) => new XMLSerializer().serializeToString(node);
  const read = (markup, type = 'application/xhtml+xml') => new DOMParser().parseFromString(markup, type);
  const page = (body = '<body/>') => read(`<html xmlns="${XHTML}"><head/>${body}</html>`);
  const kind = (node) => `${node.nodeName} ${node.namespaceURI} ${node.constructor.name}`;

  // Namespaces that scripts write as attributes.
  t('xmlns by setAttribute', () => {
    const d = document.implementation.createDocument(null, 'urlset');
    d.documentElement.setAttribute('xmlns', 'http://www.sitemaps.org/schemas/sitemap/0.9');
    d.documentElement.append(d.createElement('url'));
    return write(d);
  });
  t('xmlns by setAttributeNS', () => {
    const d = document.implementation.createDocument(null, 'urlset');
    d.documentElement.setAttributeNS(XMLNS, 'xmlns', 'urn:x');
    d.documentElement.append(d.createElement('url'));
    return write(d);
  });
  t('xmlns of the same namespace', () => {
    const d = read('<svg viewBox="0 0 1 1"/>', 'image/svg+xml');
    d.documentElement.setAttribute('xmlns', SVG);
    return [write(d), d.documentElement.outerHTML];
  });
  t('xmlns of an element with a namespace', () => {
    const d = document.implementation.createDocument('urn:a', 'a');
    d.documentElement.setAttribute('xmlns', 'urn:b');
    const inner = d.documentElement.appendChild(d.createElementNS('urn:a', 'inner'));
    inner.setAttribute('xmlns', 'urn:c');
    return write(d);
  });
  for (const method of ['setAttribute', 'setAttributeNS']) {
    t(`xmlns:p by ${method}`, () => {
      const d = document.implementation.createDocument('urn:x', 'p:a');
      const set = (el, name, value) => method === 'setAttribute' ? el.setAttribute(name, value) : el.setAttributeNS(XMLNS, name, value);
      set(d.documentElement, 'xmlns:p', 'urn:x');
      const other = d.documentElement.appendChild(d.createElementNS('urn:y', 'p:b'));
      set(other, 'xmlns:p', 'urn:z');
      d.documentElement.appendChild(d.createElementNS('urn:x', 'p:c'));
      return write(d);
    });
  }
  t('xmlns:p in an HTML document', () => {
    const e = document.createElement('div');
    e.setAttribute('xmlns:p', 'urn:x');
    const inner = e.appendChild(document.createElementNS('urn:x', 'p:a'));
    inner.setAttribute('xmlns:p', 'urn:x');
    return write(e);
  });

  // The names of types in selectors.
  const svg = '<svg><linearGradient/><foreignObject/><clipPath/></svg>';
  const types = ['lineargradient', 'LINEARGRADIENT', 'linearGradient', 'foreignobject', 'clippath', 'SVG', 'svg', 'svg > foreignobject', 'svg :not(clippath)'];
  const count = (root) => types.map((s) => `${s} ${root.querySelectorAll(s).length}`);
  t('types in an HTML document', () => {
    const e = document.createElement('div');
    e.innerHTML = svg;
    const inner = e.firstChild.firstChild;
    return [count(e), inner.matches('lineargradient'), inner.closest('SVG') === e.firstChild, !!e.querySelector('DIV svg')];
  });
  t('types in an XML document', () => {
    const e = read(`<div xmlns="${XHTML}"><P/>${svg.replace('<svg', `<svg xmlns="${SVG}"`)}</div>`).documentElement;
    const inner = e.lastChild.firstChild;
    return [count(e), inner.matches('lineargradient'), inner.matches('linearGradient'), inner.closest('SVG') === null, e.querySelectorAll('p').length, e.querySelectorAll('P').length];
  });
  t('types of elements from an XML document', () => {
    const e = document.createElement('div');
    e.append(document.importNode(read(svg.replace('<svg', `<svg xmlns="${SVG}"`)).documentElement, true));
    return count(e);
  });
  t('types in capitals made by a script', () => {
    const e = document.createElement('div');
    e.append(document.createElementNS(XHTML, 'B'), document.createElementNS('urn:x', 'B'), document.createElementNS(null, 'B'));
    return ['b', 'B'].map((s) => [...e.querySelectorAll(s)].map((n) => n.namespaceURI));
  });
  t('types in a style sheet', () => {
    const style = document.createElement('style');
    style.textContent = 'foreignobject { color: rgb(1, 2, 3) } SVG { color: rgb(4, 5, 6) }';
    const e = document.createElement('div');
    e.innerHTML = svg;
    document.head.append(style);
    document.body.append(e);
    const colors = [e.firstChild, e.querySelector('foreignObject')].map((n) => getComputedStyle(n).color);
    style.remove();
    e.remove();
    return colors;
  });

  // Markup in XML documents.
  t('innerHTML of a script', () => {
    const d = page(), s = d.body.appendChild(d.createElement('script'));
    s.innerHTML = 'if (a && b < c) {}';
    return [s.childNodes.length, s.text, s.outerHTML];
  });
  t('innerHTML of a style in SVG', () => {
    const d = read(`<svg xmlns="${SVG}"><style/></svg>`, 'image/svg+xml'), s = d.querySelector('style');
    s.innerHTML = 'a { content: "<b>x</b>" } &:hover {}';
    const all = [s.childNodes.length, s.textContent];
    s.innerHTML = '';
    return all.concat(s.childNodes.length);
  });
  t('insertAdjacentHTML beside a script', () => {
    const d = page('<body><script/></body>'), s = d.querySelector('script');
    s.insertAdjacentHTML('beforeend', 'a < b');
    s.insertAdjacentHTML('afterend', '<b>x</b>');
    return [s.childNodes.length, d.body.innerHTML];
  });
  t('markup in the root element', () => {
    const d = page(), root = d.documentElement;
    root.insertAdjacentHTML('beforeend', '<div>x</div>');
    d.head.insertAdjacentHTML('afterend', '<p>x</p>');
    return [kind(root.lastChild), kind(d.head.nextSibling)];
  });
  t('markup in the root element with prefixes', () => {
    const d = read(`<html xmlns="${XHTML}" xmlns:p="urn:x"><head/><body/></html>`);
    d.documentElement.insertAdjacentHTML('beforeend', '<p:a/>');
    return kind(d.documentElement.lastChild);
  });
  t('markup in a fragment', () => {
    return ['text/xml', 'image/svg+xml'].map((type) => {
      const d = read(`<a xmlns="urn:x"/>`, type), f = d.createDocumentFragment();
      const inner = f.appendChild(d.createElementNS('urn:x', 'i'));
      inner.insertAdjacentHTML('afterend', '<u/>');
      const added = kind(f.lastChild);
      f.lastChild.outerHTML = '<s/>';
      return [added, kind(f.lastChild)];
    });
  });
  t('createContextualFragment without an element', () => {
    return [
      [page(), 'html'], [read('<a xmlns="urn:x"/>', 'text/xml'), 'a'], [read(`<svg xmlns="${SVG}"/>`, 'image/svg+xml'), 'svg'],
      [read('<a xmlns="urn:x"/>', 'image/svg+xml'), 'a'],
    ].map(([d, name]) => {
      const range = d.createRange();
      range.setStart(d, 0);
      const first = kind(range.createContextualFragment('<u/>').firstChild);
      range.selectNodeContents(d.documentElement);
      return [d.documentElement.localName === name, first, kind(range.createContextualFragment('<u/>').firstChild)];
    });
  });

  // Attributes.
  t('attributes in the namespace of HTML', () => {
    const e = document.createElement('p');
    e.setAttribute('id', 'plain');
    e.setAttributeNS(XHTML, 'id', 'ns');
    e.setAttributeNS(XHTML, 'x:title', 'v');
    const attr = document.createAttributeNS(XHTML, 'lang');
    e.setAttributeNode(attr);
    return [
      e.id, e.title, e.lang, e.attributes.length, e.getAttribute('id'), e.getAttributeNS(XHTML, 'id'), e.getAttributeNS(null, 'id'),
      e.hasAttributeNS(XHTML, 'title'), e.getAttributeNode('x:title').namespaceURI, attr.namespaceURI, e.outerHTML, write(e),
    ];
  });
  t('attributes in the namespace of HTML by the parser', () => {
    const d = read(`<p xmlns="${XHTML}" xmlns:h="${XHTML}" h:id="ns" id="plain"/>`), p = d.documentElement;
    return [p.id, p.getAttributeNS(XHTML, 'id'), [...p.attributes].map((a) => a.namespaceURI), write(d)];
  });
  t('attributes in capitals', () => {
    const d = page('<body onLoad="1" Ab="2"/>'), b = d.body;
    const all = [b.getAttribute('Ab'), b.getAttribute('ab'), b.hasAttribute('Ab'), !!b.getAttributeNode('Ab'), !!b.attributes.getNamedItem('Ab'), !!b.attributes.Ab, 'Ab' in b.attributes];
    b.removeAttribute('Ab');
    b.setAttribute('Cd', '3');
    all.push(b.toggleAttribute('Ef'), b.toggleAttribute('ef'), b.toggleAttribute('Ef'));
    b.attributes.removeNamedItem('onLoad');
    return all.concat([...b.attributes].map((a) => a.name));
  });
  t('attributes in capitals in an HTML document', () => {
    const e = document.createElement('p'), other = document.createElementNS('urn:x', 'p');
    for (const el of [e, other]) {
      el.setAttribute('Ab', '1');
      el.toggleAttribute('Cd');
    }
    return [e, other].map((el) => [[...el.attributes].map((a) => a.name), el.getAttribute('AB'), el.hasAttribute('Ab'), !!el.getAttributeNode('cD'), !!el.attributes.getNamedItem('CD')]);
  });
  t('attributes in capitals of a detached element', () => {
    const e = page().createElement('p');
    e.setAttribute('Ab', '1');
    const before = e.getAttribute('ab');
    document.adoptNode(e);
    return [before, e.getAttribute('Ab'), e.attributes[0].name];
  });

  // The children of a template are not in its content.
  t('children of a template', () => {
    const e = document.createElement('template');
    e.append(document.createElement('b'));
    const before = [e.outerHTML, e.innerHTML];
    e.content.append(document.createElement('i'));
    return [before, e.outerHTML, e.childNodes.length, write(e)];
  });

  t('annotation-xml', () => {
    return ['text/html', 'TEXT/HTML', 'application/xhtml+xml', 'text/plain', ''].map((type) => {
      const e = document.createElement('div');
      e.innerHTML = `<math><annotation-xml encoding="${type}"><b>x</b><svg/></annotation-xml></math>`;
      return [e.innerHTML, e.querySelector('b').namespaceURI];
    });
  });
  return JSON.stringify(out);
})()
