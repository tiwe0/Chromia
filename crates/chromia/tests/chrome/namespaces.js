(() => {
  const out = {};
  const t = (name, f) => { let v; try { v = f(); } catch (e) { v = 'throws ' + e.name; } out[name] = v === undefined ? 'undefined' : typeof v === 'string' ? v : JSON.stringify(v); };
  const SVG = 'http://www.w3.org/2000/svg', XLINK = 'http://www.w3.org/1999/xlink', MATH = 'http://www.w3.org/1998/Math/MathML', XML = 'http://www.w3.org/XML/1998/namespace';
  const ser = (n) => new XMLSerializer().serializeToString(n);
  const xml = (s, type = 'text/xml') => new DOMParser().parseFromString(s, type);
  // 3
  t('3 svg innerHTML', () => { const s = document.createElementNS(SVG, 'svg'); s.innerHTML = '<circle r="1"></circle><g><path d="M0"></path></g>'; return ser(s); });
  t('3 svg insertAdjacentHTML', () => { const s = document.createElementNS(SVG, 'svg'); s.insertAdjacentHTML('beforeend', '<circle r="1"></circle>'); return ser(s); });
  t('3 svg outerHTML', () => { const s = document.createElementNS(SVG, 'svg'); s.appendChild(document.createElementNS(SVG, 'g')); s.firstChild.outerHTML = '<circle r="1"></circle>'; return ser(s); });
  t('3 svg namespaceURI', () => { const s = document.createElementNS(SVG, 'svg'); s.innerHTML = '<circle r="1"></circle>'; return s.firstChild.namespaceURI; });
  t('3 math innerHTML', () => { const s = document.createElementNS(MATH, 'math'); s.innerHTML = '<mi>x</mi>'; return ser(s); });
  t('3 div innerHTML with svg', () => { const d = document.createElement('div'); d.innerHTML = '<svg viewBox="0 0 1 1"><circle r="1"></circle></svg>'; return ser(d.firstChild); });
  // 4
  t('4 getElementById a', () => xml('<r xml:id="a" id="b"/>').getElementById('a') ? 1 : 0);
  t('4 getElementById b', () => xml('<r xml:id="a" id="b"/>').getElementById('b') ? 1 : 0);
  t('4 #b', () => xml('<r xml:id="a" id="b"/>').querySelectorAll('#b').length);
  t('4 .k .l', () => { const d = xml('<r><c xmlns:xlink="http://www.w3.org/1999/xlink" xlink:class="k" class="l"/></r>'); return [d.querySelectorAll('.k').length, d.querySelectorAll('.l').length, d.getElementsByClassName('k').length, d.getElementsByClassName('l').length]; });
  t('4 classList.add', () => { const d = xml('<r><c xmlns:xlink="http://www.w3.org/1999/xlink" xlink:class="k" class="l"/></r>'); const c = d.documentElement.firstChild; c.classList.add('z'); return ser(c); });
  t('4 el.id', () => xml('<r xml:id="a" id="b"/>').documentElement.id);
  // 5
  t('5 NS null', () => xml('<r><item/></r>').getElementsByTagNameNS(null, 'item').length);
  t('5 NS empty', () => xml('<r><item/></r>').getElementsByTagNameNS('', 'item').length);
  t('5 element NS null', () => xml('<r><item/></r>').documentElement.getElementsByTagNameNS(null, 'item').length);
  t('5 html doc NS null', () => { const d = new DOMParser().parseFromString('<p>a<p>b', 'text/html'); return d.getElementsByTagNameNS(null, 'p').length; });
  t('5 html doc NS html', () => { const d = new DOMParser().parseFromString('<p>a<p>b', 'text/html'); return d.getElementsByTagNameNS('http://www.w3.org/1999/xhtml', 'p').length; });
  // 6
  const use = () => { const u = document.createElementNS(SVG, 'use'); u.setAttributeNS(XLINK, 'href', '#a'); return u; };
  t('6 getAttribute', () => use().getAttribute('href'));
  t('6 hasAttribute', () => use().hasAttribute('href'));
  t('6 removeAttribute', () => { const u = use(); u.removeAttribute('href'); return u.attributes.length; });
  t('6 setAttribute', () => { const u = use(); u.setAttribute('href', '#b'); return u.outerHTML; });
  t('6 selector', () => { const u = use(); return [u.matches('[href]'), u.matches('[xlink\\:href]')]; });
  t('6 attr name', () => { const u = use(); return [u.attributes[0].name, u.attributes[0].localName, u.attributes[0].prefix, u.attributes[0].namespaceURI]; });
  t('6 lang', () => { const u = document.createElement('p'); u.setAttributeNS(XML, 'lang', 'en'); return [u.getAttribute('lang'), u.outerHTML]; });
  // 7
  const use2 = () => { const u = document.createElementNS(SVG, 'use'); u.setAttributeNS(XLINK, 'xlink:href', '#a'); return u; };
  t('7 getAttributeNS null', () => use2().getAttributeNS(null, 'xlink:href'));
  t('7 hasAttributeNS null', () => use2().hasAttributeNS(null, 'xlink:href'));
  t('7 getAttributeNodeNS null', () => String(use2().getAttributeNodeNS(null, 'xlink:href')));
  t('7 getNamedItemNS null', () => String(use2().attributes.getNamedItemNS(null, 'xlink:href')));
  t('7 removeAttributeNS null', () => { const u = use2(); u.removeAttributeNS(null, 'xlink:href'); return u.attributes.length; });
  t('7 removeNamedItemNS null', () => { const u = use2(); u.attributes.removeNamedItemNS(null, 'xlink:href'); return u.attributes.length; });
  // 10
  t('10 names rss', () => { const e = xml('<rss/>').documentElement; return [e.nodeName, e.tagName, e.localName]; });
  t('10 names Text', () => { const e = xml('<Text/>').documentElement; return [e.nodeName, e.tagName, e.localName]; });
  t('10 names item', () => { const e = xml('<item/>').documentElement; return [e.nodeName, e.tagName, e.localName]; });
  t('10 names svg text in svg document', () => { const e = xml('<svg xmlns="http://www.w3.org/2000/svg"><text/></svg>', 'image/svg+xml').documentElement.firstChild; return [e.nodeName, e.tagName, e.localName]; });
  return JSON.stringify(out);
})()
