// Nodes and custom elements of other documents, and names in XML.
(async () => {
  const out = {};
  const XHTML = 'http://www.w3.org/1999/xhtml';
  const frame = () => { const f = document.createElement('iframe'); document.body.append(f); return f.contentWindow; };

  // Custom elements of a frame.
  for (const [way, make] of Object.entries({
    'innerHTML': (w) => { w.document.body.innerHTML = '<f-b></f-b>'; },
    'createElement': (w) => { w.document.body.append(w.document.createElement('f-b')); },
    'before they are defined': () => {},
    'moveBefore': (w) => { w.document.body.innerHTML = '<p></p><f-b></f-b>'; w.document.body.moveBefore(w.document.querySelector('f-b'), w.document.querySelector('p')); },
  })) {
    const w = frame(), log = [];
    w.log = log;
    if (way === 'before they are defined') w.document.body.innerHTML = '<f-b></f-b>';
    w.eval(`customElements.define('f-b', class extends HTMLElement {
      constructor() { super(); log.push('constructor'); }
      connectedCallback() { log.push('connected'); }
      disconnectedCallback() { log.push('disconnected'); }
    })`);
    make(w);
    w.document.querySelector('f-b').remove();
    out[`frame: ${way}`] = log.slice();
    w.frameElement.remove();
  }

  // To which document nodes belong.
  const log = [], name = (d) => (d === document ? 'page' : 'other');
  customElements.define('x-d', class extends HTMLElement {
    adoptedCallback(a, b) { log.push(`${name(a)} -> ${name(b)}`); }
  });
  const T = (title, run) => { log.length = 0; let r; try { r = run(); } catch (e) { r = e.name; } out[title] = [r, log.slice()]; };
  const other = document.implementation.createHTMLDocument('');
  const e = new (customElements.get('x-d'))();
  other.body.append(e);
  for (const method of ['append', 'prepend', 'replaceChildren']) T(`${method}(element, text) in another document`, () => { other.body[method](e, 'text'); return e.ownerDocument === other; });
  T('before(element, text) in another document', () => { const p = other.createElement('p'); other.body.append(p); p.before(e, 'text'); return e.ownerDocument === other; });
  T('append(element, text) in the page', () => { document.body.append(e, 'text'); return e.ownerDocument === document; });
  T('append(text, element, document) fails', () => { const b = other.createElement('b'); other.body.append(b); try { other.body.append('t', b, document); } catch {} return b.ownerDocument === other; });
  const w = frame(), inFrame = w.document;
  T('out of a fragment of a frame', () => { const r = inFrame.createRange(); r.selectNode(inFrame.body); const i = r.createContextualFragment('<i></i>').firstChild, before = i.ownerDocument === inFrame; i.remove(); return [before, i.ownerDocument === inFrame]; });
  T('out of a tree of another document', () => { const p = other.createElement('p'), i = other.createElement('i'); p.append(i); i.remove(); return i.ownerDocument === other; });
  T('innerHTML of a node of a frame', () => { const r = inFrame.createRange(); r.selectNode(inFrame.body); const i = r.createContextualFragment('<i></i>').firstChild; i.remove(); i.innerHTML = '<x-d></x-d>'; return i.firstChild instanceof customElements.get('x-d'); });

  // Names in selectors.
  const xml = new DOMParser().parseFromString(`<html xmlns="${XHTML}"><p data-X="1" Title="t" id="p"/><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1" id="s"><linearGradient id="g"/></svg><p ID="one" CLASS="c1"/></html>`, 'application/xhtml+xml');
  const html = new DOMParser().parseFromString('<p DATA-X="1" Title="t" id="p"></p><svg viewBox="0 0 1 1" id="s"><linearGradient id="g"/></svg><p ID="one" CLASS="c1"></p>', 'text/html');
  html.getElementById('p').setAttributeNS(null, 'Camel', '1');
  for (const [kind, d] of Object.entries({ xml, html })) {
    for (const s of ['[data-x]', '[data-X]', '[DATA-X]', '[title]', '[Title]', '[viewbox]', '[viewBox]', '[camel]', '[Camel]', 'lineargradient', 'linearGradient', 'P', 'p', '#one', '.c1', '[id=one]', '[ID=one]']) {
      const found = d.querySelector(s);
      out[`${kind} ${s}`] = found && (found.id || found.nodeName);
    }
    out[`${kind} getElementById`] = Boolean(d.getElementById('one'));
    out[`${kind} getElementsByClassName`] = d.getElementsByClassName('c1').length;
  }
  return JSON.stringify(out);
})()
