(() => {
  const out = {};
  const t = (name, f) => { let v; try { v = f(); } catch (e) { v = 'throws ' + e.name; } out[name] = v === undefined ? 'undefined' : typeof v === 'string' ? v : JSON.stringify(v); };
  const SVG = 'http://www.w3.org/2000/svg', XLINK = 'http://www.w3.org/1999/xlink', XML = 'http://www.w3.org/XML/1998/namespace';
  const use2 = () => { const u = document.createElementNS(SVG, 'use'); u.setAttributeNS(XLINK, 'xlink:href', '#a'); return u; };
  const list = (u) => [...u.attributes].map((a) => `${a.name}|${a.localName}|${a.namespaceURI}|${a.value}`);
  t('setAttributeNode of a plain xlink:href beside the namespaced one', () => {
    const u = use2(); const n = u.getAttributeNode('xlink:href');
    const a = document.createAttribute('xlink:href'); a.value = '#b';
    const old = u.setAttributeNode(a);
    return [old === null, old === n, n.ownerElement === u, a.ownerElement === u, u.attributes.length, list(u)];
  });
  t('setNamedItem the same', () => {
    const u = use2(); const n = u.getAttributeNode('xlink:href');
    const a = document.createAttribute('xlink:href'); a.value = '#b';
    const old = u.attributes.setNamedItem(a);
    return [old === null, n.ownerElement === u, a.ownerElement === u, u.attributes.length, n.value, a.value];
  });
  t('setAttributeNodeNS the same', () => {
    const u = use2(); const n = u.getAttributeNode('xlink:href');
    const a = document.createAttribute('xlink:href'); a.value = '#b';
    const old = u.setAttributeNodeNS(a);
    return [old === null, n.ownerElement === u, a.ownerElement === u, u.attributes.length, n.value, a.value];
  });
  t('setAttributeNS(null) beside the namespaced one', () => { const u = use2(); u.setAttributeNS(null, 'xlink:href', '#b'); return list(u); });
  t('setAttribute changes the namespaced one', () => { const u = use2(); u.setAttribute('xlink:href', '#b'); return list(u); });
  t('reverse: namespaced beside plain', () => { const u = document.createElementNS(SVG, 'use'); u.setAttribute('xlink:href', '#p'); u.setAttributeNS(XLINK, 'xlink:href', '#n'); return list(u); });
  t('reverse: read', () => { const u = document.createElementNS(SVG, 'use'); u.setAttribute('xlink:href', '#p'); u.setAttributeNS(XLINK, 'xlink:href', '#n'); return [u.getAttribute('xlink:href'), u.getAttributeNS(XLINK, 'href'), u.getAttributeNS(null, 'xlink:href')]; });
  t('reverse: nodes', () => { const u = document.createElementNS(SVG, 'use'); u.setAttribute('xlink:href', '#p'); u.setAttributeNS(XLINK, 'xlink:href', '#n'); const [a, b] = u.attributes; return [a === b, a.value, b.value, u.getAttributeNode('xlink:href') === a, u.getAttributeNodeNS(XLINK, 'href') === b]; });
  t('reverse: change through nodes', () => { const u = document.createElementNS(SVG, 'use'); u.setAttribute('xlink:href', '#p'); u.setAttributeNS(XLINK, 'xlink:href', '#n'); const [a, b] = u.attributes; b.value = '#N'; a.value = '#P'; return list(u); });
  t('reverse: remove', () => { const u = document.createElementNS(SVG, 'use'); u.setAttribute('xlink:href', '#p'); u.setAttributeNS(XLINK, 'xlink:href', '#n'); u.removeAttribute('xlink:href'); return list(u); });
  t('reverse: removeAttributeNode of the second', () => { const u = document.createElementNS(SVG, 'use'); u.setAttribute('xlink:href', '#p'); u.setAttributeNS(XLINK, 'xlink:href', '#n'); u.removeAttributeNode(u.attributes[1]); return list(u); });
  t('reverse: removeAttributeNode of the first', () => { const u = document.createElementNS(SVG, 'use'); u.setAttribute('xlink:href', '#p'); u.setAttributeNS(XLINK, 'xlink:href', '#n'); u.removeAttributeNode(u.attributes[0]); return list(u); });
  t('removeAttributeNode of the second after a plain one was added', () => { const u = use2(); u.setAttributeNS(null, 'xlink:href', '#b'); u.removeAttributeNode(u.attributes[1]); return list(u); });
  t('removeAttributeNode of the first after a plain one was added', () => { const u = use2(); u.setAttributeNS(null, 'xlink:href', '#b'); u.removeAttributeNode(u.attributes[0]); return list(u); });
  t('Attr value of both', () => { const u = use2(); u.setAttributeNS(null, 'xlink:href', '#b'); const [a, b] = u.attributes; return [a.value, b.value, a.namespaceURI, b && b.namespaceURI]; });
  t('setAttributeNS with other prefix', () => { const u = use2(); u.setAttributeNS(XLINK, 'x:href', '#b'); return list(u); });
  t('setAttributeNS other prefix first', () => { const u = document.createElementNS(SVG, 'use'); u.setAttributeNS(XLINK, 'x:href', '#b'); return [list(u), u.getAttribute('x:href'), u.getAttribute('xlink:href'), u.outerHTML]; });
  t('toggleAttribute plain', () => { const u = use2(); const r = u.toggleAttribute('xlink:href'); return [r, list(u)]; });
  t('xml:lang createAttribute', () => { const p = document.createElement('p'); p.setAttributeNS(XML, 'xml:lang', 'en'); const a = document.createAttribute('xml:lang'); a.value = 'fr'; const old = p.setAttributeNode(a); return [old === null, list(p)]; });
  const look = (u, old) => ({ old: old && old.value, count: u.attributes.length, viaMap: [...u.attributes].map((a) => a.value), viaNS: [u.getAttributeNS(XLINK, 'href'), u.getAttributeNS(null, 'xlink:href')], html: u.outerHTML });
  t('setAttributeNode(createAttribute(xlink:href))', () => { const u = document.createElementNS(SVG, 'use'); u.setAttributeNS(XLINK, 'xlink:href', '#a'); const a = document.createAttribute('xlink:href'); a.value = '#b'; const old = u.setAttributeNode(a); return look(u, old); });
  t('the same, Attr read before', () => { const u = document.createElementNS(SVG, 'use'); u.setAttributeNS(XLINK, 'xlink:href', '#a'); u.attributes[0].value; const a = document.createAttribute('xlink:href'); a.value = '#b'; const old = u.setAttributeNode(a); return look(u, old); });
  t('then change through the new Attr', () => { const u = document.createElementNS(SVG, 'use'); u.setAttributeNS(XLINK, 'xlink:href', '#a'); const a = document.createAttribute('xlink:href'); a.value = '#b'; u.setAttributeNode(a); a.value = '#c'; return look(u, null); });
  t('parsed svg', () => { const d = document.createElement('div'); d.innerHTML = '<svg><use xlink:href="#a"></use></svg>'; const u = d.querySelector('use'); const a = document.createAttribute('xlink:href'); a.value = '#b'; const old = u.setAttributeNode(a); return look(u, old); });
  t('xml:lang', () => { const p = document.createElement('p'); p.setAttributeNS(XML, 'xml:lang', 'en'); const a = document.createAttribute('xml:lang'); a.value = 'fr'; const old = p.setAttributeNode(a); return look(p, old); });
  return JSON.stringify(out);
})()
