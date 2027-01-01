(() => {
  const out = {};
  const t = (name, f) => { let v; try { v = f(); } catch (e) { v = `${e.name}: ${e.message}`; } out[name] = v === undefined ? 'undefined' : v; };
  const names = ['', '1a', 'a b', 'é', 'a-😍', ':a', '_a', 'a:', ':', 'A:B', 'a=b', 'a/b', 'a>b', 'a<b', '-a', 'a"b', "a'b", '😍', '_a b', '_a=b', 'a\u00a0b', 'foo\x0cbar', 'X', '@click', '[x]', '(y)', '*z'];
  for (const n of names) {
    t('createElement ' + n, () => { const e = document.createElement(n); return [e.localName, e.tagName, e.prefix]; });
    t('createAttribute ' + n, () => { const a = document.createAttribute(n); return [a.name, a.localName, a.prefix]; });
    t('setAttribute ' + n, () => { const e = document.createElement('p'); e.setAttribute(n, 'v'); return [e.attributes[0].name, e.attributes[0].localName, e.attributes[0].prefix]; });
    t('toggleAttribute ' + n, () => { const e = document.createElement('p'); e.toggleAttribute(n); return e.attributes[0].name; });
    t('createDocumentType ' + n, () => document.implementation.createDocumentType(n, '', '').name);
    t('createProcessingInstruction ' + n, () => { const d = document.implementation.createDocument(null, 'r'); return d.createProcessingInstruction(n, 'x').target; });
  }
  return JSON.stringify(out, null, 1);
})()
