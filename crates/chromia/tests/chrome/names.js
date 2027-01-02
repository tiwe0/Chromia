(() => {
  const out = {};
  const t = (name, f) => { let v; try { v = f(); } catch (e) { v = `${e.name}: ${e.message}`; } out[name] = v === undefined ? 'undefined' : v; };
  const SVG = 'http://www.w3.org/2000/svg', XLINK = 'http://www.w3.org/1999/xlink', XML = 'http://www.w3.org/XML/1998/namespace', XMLNS = 'http://www.w3.org/2000/xmlns/', HTML = 'http://www.w3.org/1999/xhtml';
  const cases = [[null, 'a:b'], ['', 'a:b'], ['urn:x', 'xml:b'], [XML, 'xml:b'], ['urn:x', 'xmlns'], ['urn:x', 'xmlns:b'], [XMLNS, 'b'], [XMLNS, 'xmlns'], [XMLNS, 'xmlns:b'], ['urn:x', ':b'], ['urn:x', 'a:'], ['urn:x', 'a:b:c'], ['urn:x', ''], ['urn:x', 'a b'], [null, 'b'], [XLINK, 'href'], [XLINK, 'x:href'], [undefined, 'b'], ['urn:x', '1a'], ['urn:x', 'a:1']];
  for (const [ns, q] of cases) {
    const k = `${ns && ns.replace(/^http:\/\/www.w3.org\//, '')} ${q}`;
    t('set ' + k, () => { const e = document.createElement('p'); e.setAttributeNS(ns, q, 'v'); const a = e.attributes[0]; return [a.name, a.prefix, a.localName, a.namespaceURI, e.outerHTML, e.getAttribute(q)]; });
    t('createAttribute ' + k, () => { const a = document.createAttributeNS(ns, q); return [a.name, a.prefix, a.localName, a.namespaceURI]; });
    t('createElement ' + k, () => { const e = document.createElementNS(ns, q); return [e.nodeName, e.tagName, e.prefix, e.localName, e.namespaceURI, e.outerHTML, new XMLSerializer().serializeToString(e), e.constructor.name]; });
    t('createDocument ' + k, () => { const e = document.implementation.createDocument(ns, q).documentElement; return e && [e.nodeName, e.tagName, e.prefix, e.localName, e.namespaceURI]; });
  }
  t('html with prefix', () => { const e = document.createElementNS(HTML, 'h:div'); document.body.append(e); const r = [e.tagName, e.nodeName, e.localName, e.outerHTML, document.querySelectorAll('div').length, document.getElementsByTagName('div').length, document.getElementsByTagName('h:div').length, document.getElementsByTagNameNS(HTML, 'div').length, e.constructor.name]; e.remove(); return r; });
  t('svg with prefix', () => { const s = document.createElementNS(SVG, 'svg:svg'); const c = s.appendChild(document.createElementNS(SVG, 'svg:circle')); return [s.outerHTML, new XMLSerializer().serializeToString(s), s.querySelectorAll('circle').length, s.getElementsByTagName('circle').length, s.getElementsByTagName('svg:circle').length, c.tagName, c.constructor.name]; });
  const feed = '<rss xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:media="urn:media" version="2.0"><channel><item><title>t</title><dc:creator>Ann</dc:creator><media:content media:url="u" type="x"/></item></channel></rss>';
  const d = new DOMParser().parseFromString(feed, 'text/xml');
  t('feed names', () => [...d.querySelectorAll('item > *')].map(e => [e.nodeName, e.prefix, e.localName, e.namespaceURI, e.textContent]));
  t('feed attributes', () => [...d.querySelector('content').attributes].map(a => [a.name, a.prefix, a.localName, a.namespaceURI, a.value]));
  t('feed root attributes', () => [...d.documentElement.attributes].map(a => [a.name, a.prefix, a.localName, a.namespaceURI, a.value]));
  t('feed find', () => ['creator', 'dc:creator', 'content', 'media:content'].map(n => d.getElementsByTagName(n).length));
  t('feed find NS', () => [d.getElementsByTagNameNS('http://purl.org/dc/elements/1.1/', 'creator').length, d.getElementsByTagNameNS('*', 'creator').length, d.getElementsByTagNameNS(null, 'title').length, d.documentElement.getElementsByTagNameNS(null, 'title').length]);
  t('feed select', () => ['creator', 'dc\\:creator', 'title', '*|creator', '[url]', '[media\\:url]', '[type]'].map(s => { try { return d.querySelectorAll(s).length; } catch (e) { return e.name; } }));
  t('feed write', () => new XMLSerializer().serializeToString(d));
  t('feed write part', () => new XMLSerializer().serializeToString(d.querySelector('creator')));
  t('feed write part 2', () => new XMLSerializer().serializeToString(d.querySelector('item')));
  t('feed outer', () => d.querySelector('content').outerHTML);
  t('feed get', () => { const c = d.querySelector('content'); return [c.getAttribute('media:url'), c.getAttribute('url'), c.getAttributeNS('urn:media', 'url'), c.hasAttribute('media:url'), c.getAttributeNames()]; });
  t('undeclared prefix', () => { const x = new DOMParser().parseFromString('<a><p:b/></a>', 'text/xml'); return x.documentElement.nodeName === 'a' ? [x.querySelector('*').nodeName] : 'error document'; });
  t('undeclared attribute prefix', () => { const x = new DOMParser().parseFromString('<a p:b="1"/>', 'text/xml'); return x.querySelector('parsererror') ? 'error document' : x.documentElement.outerHTML; });
  t('redeclared', () => { const x = new DOMParser().parseFromString('<p:a xmlns:p="urn:1"><p:b xmlns:p="urn:2"><p:c/></p:b><p:d/></p:a>', 'text/xml'); return [...x.querySelectorAll('*')].map(e => [e.nodeName, e.namespaceURI]).concat(new XMLSerializer().serializeToString(x)); });
  t('default with prefix', () => { const x = new DOMParser().parseFromString('<a xmlns="urn:1" xmlns:p="urn:1"><p:b/><c xmlns=""><d/></c></a>', 'text/xml'); return [...x.querySelectorAll('*')].map(e => [e.nodeName, e.prefix, e.namespaceURI]).concat(new XMLSerializer().serializeToString(x)); });
  t('moved out', () => { const x = new DOMParser().parseFromString('<a xmlns="urn:1" xmlns:p="urn:2"><p:b p:c="1" e="2"/></a>', 'text/xml'); const b = x.documentElement.firstChild; b.remove(); return new XMLSerializer().serializeToString(b); });
  t('made by script', () => { const x = document.implementation.createDocument('urn:1', 'r'); const e = x.createElementNS('urn:2', 'q:e'); e.setAttributeNS('urn:3', 'w:a', '1'); e.setAttributeNS('urn:3', 'b', '2'); e.setAttributeNS(XLINK, 'href', '#'); e.setAttributeNS('urn:4', 'n', '3'); x.documentElement.append(e); return new XMLSerializer().serializeToString(x); });
  t('same prefix twice', () => { const x = document.implementation.createDocument('urn:1', 'p:r'); const e = x.createElementNS('urn:2', 'p:e'); e.append(x.createElementNS('urn:1', 'p:f')); x.documentElement.append(e); return new XMLSerializer().serializeToString(x); });
  t('lookup', () => { const c = d.querySelector('creator'); return [c.lookupNamespaceURI('dc'), c.lookupNamespaceURI('media'), c.lookupNamespaceURI(null), c.lookupPrefix('urn:media'), c.isDefaultNamespace(null), d.lookupNamespaceURI('dc')]; });
  t('clone', () => d.querySelector('creator').cloneNode(true).nodeName);
  t('import', () => { const n = document.importNode(d.querySelector('item'), true); const div = document.createElement('div'); div.append(n); return div.innerHTML; });
  return JSON.stringify(out, null, 1);
})()
