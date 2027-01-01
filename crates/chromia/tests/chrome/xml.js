(() => {
  const out = {};
  const run = (name, f) => { let v; try { v = f(); } catch (e) { v = `${e.name}: ${e.message}`; } out[name] = v === undefined ? 'undefined' : v; };
  const ns = u => ({ 'http://www.w3.org/1999/xhtml': 'html', 'http://www.w3.org/2000/svg': 'svg', 'http://www.w3.org/2000/xmlns/': 'xmlns', 'http://www.w3.org/XML/1998/namespace': 'xml', 'http://www.w3.org/1999/xlink': 'xlink' })[u] || u || '-';
  const tree = n => n.nodeType === 1 ? `${ns(n.namespaceURI)}|${n.nodeName}|${n.localName}|${n.prefix}[${Array.from(n.attributes, a => `${ns(a.namespaceURI)}|${a.name}|${a.localName}=${JSON.stringify(a.value)}`).join(' ')}](${Array.from(n.childNodes, tree).join(' ')})`
    : n.nodeType === 10 ? `<!${n.name},${n.publicId},${n.systemId}>` : `${n.nodeType}:${n.nodeName}:${JSON.stringify(n.data)}`;
  const parse = (src, type = 'text/xml') => new DOMParser().parseFromString(src, type);
  const docs = {
    plain: '<r a="1" b=\'2\'><i/>t<j></j></r>',
    namespaces: '<r xmlns="urn:d" xmlns:p="urn:p" p:a="1" a="2"><p:i p:x="3"><k xmlns=""/></p:i><m xmlns:p="urn:q"><p:n/></m></r>',
    'xml prefix': '<r xml:lang="en" xml:space="preserve"> <i xml:id="q"/> </r>',
    'undeclared prefix': '<r><p:i/></r>',
    'undeclared attribute prefix': '<r p:a="1"/>',
    'undeclared, later tags': '<r><p:i>x</p:i><j/></r>',
    'two colons': '<r xmlns:p="urn:p"><p:a:b/></r>',
    'empty prefix': '<:a/>',
    unclosed: '<a>', 'unclosed inside': '<a><b>x</a>', mismatch: '<a><b>x</c></a>', empty: '', 'only space': '  ', 'only text': 'abc', 'text after': '<a/>x', 'two roots': '<a/><b/>', 'text before': 'x<a/>',
    'space around': ' \n<a/>\n ', 'declaration': '<?xml version="1.0" encoding="utf-8"?>\n<a/>', 'space before declaration': '\n<?xml version="1.0"?><a/>',
    'comment outside': '<!-- a --><a/><!-- b -->', 'processing instruction': '<?xml-stylesheet href="a.css" type="text/css"?><a><?php echo 1 ?><?x?></a>',
    cdata: '<a>x<![CDATA[<b>&amp;]]>y</a>', doctype: '<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"><html xmlns="http://www.w3.org/1999/xhtml"><head/><body>&nbsp;&copy;</body></html>',
    'doctype with entities': '<!DOCTYPE r [<!ENTITY e "value"><!ELEMENT r ANY>]><r a="&e;">&e;</r>', 'system doctype': '<!DOCTYPE r SYSTEM "a.dtd"><r/>',
    entities: '<a b="&lt;&#65;&#x42;&quot;&apos;">&lt;&gt;&amp;&#169;&#x1F600;</a>', 'unknown entity': '<a>x&nbsp;y</a>', 'bare ampersand': '<a>x & y</a>', 'ampersand without semicolon': '<a>&amp</a>',
    'duplicate attribute': '<a b="1" b="2"/>', 'attribute without value': '<a b/>', 'attribute without quotes': '<a b=1/>', 'angle in attribute': '<a b="<"/>', 'attributes without space': '<a b="1"c="2"/>',
    'newlines': '<a b="1\n2\t3">x\r\ny\rz</a>', 'case': '<Aa><aA/></Aa>', 'name characters': '<a-b.c_d é="1"/>', 'bad name': '<1a/>', 'space in tag': '< a/>', 'space in end tag': '<a></a  >',
    'cdata end in text': '<a>]]></a>', 'dashes in comment': '<a><!-- a -- b --></a>', 'control character': '<a>\u0001</a>', 'xmlns prefix': '<a xmlns:xmlns="urn:x"/>', 'empty declaration': '<a xmlns:p=""/>', 'default undeclared': '<a xmlns="urn:a"><b xmlns=""><c/></b></a>',
    rss: '<?xml version="1.0"?><rss version="2.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:content="http://purl.org/rss/1.0/modules/content/"><channel><title>T</title><item><title>A</title><link>http://a</link><dc:creator>me</dc:creator><content:encoded><![CDATA[<p>hi</p>]]></content:encoded></item></channel></rss>',
    template: '<html xmlns="http://www.w3.org/1999/xhtml"><template><b/></template><noscript><i/></noscript><script>a&lt;b</script><img/><p/></html>',
  };
  for (const [name, src] of Object.entries(docs)) run(name, () => { const d = parse(src); return [Array.from(d.childNodes, tree).join(' '), d.contentType, new XMLSerializer().serializeToString(d)]; });
  for (const type of ['application/xml', 'application/xhtml+xml', 'image/svg+xml'])
    for (const src of ['<svg><g/></svg>', '<html xmlns="http://www.w3.org/1999/xhtml"><body>&nbsp;</body></html>', '<svg xmlns="http://www.w3.org/2000/svg"><clipPath/></svg>', '<a>']) run(`${type} ${src}`, () => { const d = parse(src, type); return [Array.from(d.childNodes, tree).join(' '), d.contentType]; });
  run('innerHTML in xml', () => { const d = parse('<r xmlns="urn:d" xmlns:p="urn:p"><i/></r>'); const i = d.documentElement.firstChild; i.innerHTML = '<a b="1"/><p:c/>text<!--x-->'; return [Array.from(i.childNodes, tree).join(' '), i.innerHTML, i.outerHTML]; });
  run('bad innerHTML in xml', () => { const d = parse('<r><i/></r>'); const i = d.documentElement.firstChild; i.innerHTML = '<a>'; return i.innerHTML; });
  run('undeclared innerHTML in xml', () => { const d = parse('<r><i/></r>'); const i = d.documentElement.firstChild; i.innerHTML = '<q:a/>'; return i.innerHTML; });
  run('outerHTML in xml', () => { const d = parse('<r xmlns="urn:d"><i/></r>'); d.documentElement.firstChild.outerHTML = '<a/><b/>'; return new XMLSerializer().serializeToString(d); });
  run('insertAdjacentHTML in xml', () => { const d = parse('<r xmlns="urn:d"><i/></r>'); d.documentElement.firstChild.insertAdjacentHTML('beforeend', '<a/>'); return new XMLSerializer().serializeToString(d); });
  run('fragment in xml', () => { const d = parse('<r xmlns="urn:d"><i/></r>'); const r = d.createRange(); r.selectNodeContents(d.documentElement); return tree(r.createContextualFragment('<a/>x').firstChild); });
  run('clone of an xml document', () => { const d = parse('<r><template><b/></template></r>'), c = d.cloneNode(true); return [c.contentType, c.constructor.name, new XMLSerializer().serializeToString(c), d.cloneNode(false).contentType]; });
  run('clone with template', () => { const d = parse('<html xmlns="http://www.w3.org/1999/xhtml"><template><b/></template></html>'); const t = d.documentElement.firstChild; return [t.childNodes.length, t.content && t.content.childNodes.length, new XMLSerializer().serializeToString(t.cloneNode(true)), t.constructor.name]; });
  run('createElement in xml', () => { const d = parse('<r/>'), e = d.createElement('Foo:Bar'); const x = parse('<r/>', 'application/xhtml+xml').createElement('Div'); const s = parse('<svg xmlns="http://www.w3.org/2000/svg"/>', 'image/svg+xml').createElement('g'); return [e, x, s].map(e => [e.tagName, e.localName, e.prefix, ns(e.namespaceURI), e.constructor.name]); });
  run('attributes in xml', () => { const e = parse('<r/>').documentElement; e.setAttribute('Ab', '1'); e.setAttribute('ab', '2'); return [e.outerHTML, e.getAttribute('AB'), e.getAttribute('Ab'), e.hasAttribute('ab')]; });
  run('lookups in xml', () => { const d = parse('<r xmlns:p="urn:p" id="q"><Item xml:id="x" class="c"/><p:item class="C"/><item/></r>'); return [d.querySelectorAll('item').length, d.querySelectorAll('Item').length, d.getElementsByTagName('item').length, d.getElementsByTagName('p:item').length, d.getElementsByTagNameNS('urn:p', 'item').length, d.getElementsByTagNameNS('*', 'item').length, d.getElementsByTagNameNS(null, 'item').length, d.getElementsByTagNameNS('', 'item').length, d.getElementsByClassName('c').length, d.getElementById('q') === d.documentElement, d.getElementById('x'), d.querySelectorAll('#x').length, d.querySelectorAll('.c').length, d.querySelectorAll('.C').length, d.documentElement.getElementsByTagNameNS(null, 'item').length, d.documentElement.getElementsByTagNameNS('urn:p', '*').length, d.documentElement.getElementsByTagName('p:item').length]; });
  run('doc properties', () => { const d = parse('<html xmlns="http://www.w3.org/1999/xhtml"><head><title>t</title></head><body/></html>', 'application/xhtml+xml'); return [d.title, !!d.body, !!d.head, d.constructor.name, d.compatMode, d.characterSet, d.URL, d.readyState]; });
  return JSON.stringify(out, null, 1);
})()
