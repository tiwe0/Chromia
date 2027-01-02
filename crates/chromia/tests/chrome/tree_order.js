// In which order scripts, frames and custom elements hear of a change.
(() => {
  const out = {};
  let log = [];
  customElements.define('x-a', class extends HTMLElement {
    connectedCallback() { log.push('+' + this.id); this.then?.(); }
    disconnectedCallback() { log.push('-' + this.id); }
  });
  customElements.define('x-late', class extends HTMLElement {
    constructor() { super(); log.push('new'); }
    connectedCallback() { log.push('+late'); }
  });
  const host = document.createElement('div'), other = document.createElement('div');
  document.body.append(host, other);
  const x = (id, ...inside) => {
    const e = document.createElement('x-a');
    e.id = id;
    e.append(...inside);
    return e;
  };
  window.ran = (text) => log.push(text);
  const script = (code) => {
    const e = document.createElement('script');
    e.textContent = code;
    return e;
  };
  const fragment = (...nodes) => {
    const f = document.createDocumentFragment();
    f.append(...nodes);
    return f;
  };
  const probe = (name, prepare, change) => {
    host.replaceChildren();
    other.replaceChildren();
    const given = prepare();
    log = [];
    try {
      change(given);
    } catch (e) {
      log.push(e.name);
    }
    out[name] = log.join(' ');
  };

  probe('append new', () => x(1), (a) => host.append(a));
  probe('append nested', () => x(1, x(2), x(3)), (a) => host.append(a));
  probe('append two', () => [x(1), x(2)], ([a, b]) => host.append(a, b));
  probe('move', () => { other.append(x(1)); return other.firstChild; }, (a) => host.append(a));
  probe('move nested', () => { other.append(x(1, x(2))); return other.firstChild; }, (a) => host.append(a));
  probe('move two', () => { other.append(x(1), x(2)); return [...other.children]; }, (a) => host.append(...a));
  probe('move in the same parent', () => { host.append(x(1), x(2)); return host.firstChild; }, (a) => host.append(a));
  probe('script and elements', () => fragment(x(1), script('ran("s")'), x(2)), (f) => host.append(f));
  probe('two scripts and an element', () => fragment(script('ran("s1")'), x(1), script('ran("s2")')), (f) => host.append(f));
  probe('script in an element', () => x(1, script('ran("s")')), (a) => host.append(a));
  probe('script that removes an element', () => fragment(script('document.getElementById("1")?.remove(); ran("s")'), x(1)), (f) => host.append(f));
  probe('script that adds an element', () => fragment(script('ran("s"); document.getElementById("1").append(Object.assign(document.createElement("x-a"), {id: 2})); ran("e")'), x(1)), (f) => host.append(f));
  probe('elements that are upgraded', () => { const t = document.createElement('template'); t.innerHTML = '<x-late></x-late>'; return fragment(t.content, script('ran("s " + (document.querySelector("x-late").constructor === HTMLElement))')); }, (f) => host.append(f));
  probe('empty script gets a text', () => { const s = script(''); host.append(s); return s; }, (s) => s.append(x(1), 'ran("s")'));

  probe('replaceChild', () => { host.append(x(1)); return x(2); }, (b) => host.replaceChild(b, host.firstChild));
  probe('replaceChild with a moved one', () => { host.append(x(1)); other.append(x(2)); return other.firstChild; }, (b) => host.replaceChild(b, host.firstChild));
  probe('replaceChild with a sibling', () => { host.append(x(1), x(2)); return host.lastChild; }, (b) => host.replaceChild(b, host.firstChild));
  probe('replaceChild with a script', () => { host.append(x(1)); return fragment(script('ran("s")'), x(2)); }, (f) => host.replaceChild(f, host.firstChild));
  probe('replaceWith', () => { host.append(x(1)); return [x(2), x(3)]; }, (b) => host.firstChild.replaceWith(...b));
  probe('replaceWith itself and another', () => { host.append(x(1)); return x(2); }, (b) => host.firstChild.replaceWith(b, host.firstChild));
  probe('replaceChildren', () => { host.append(x(1), x(2)); return x(3); }, (b) => host.replaceChildren(b));
  probe('replaceChildren with some of them', () => { host.append(x(1), x(2), x(3)); return host.children[1]; }, (b) => host.replaceChildren(b));
  probe('replaceChildren with a script', () => { host.append(x(1)); return [script('ran("s")'), x(2)]; }, (b) => host.replaceChildren(...b));
  probe('remove', () => host.append(x(1, x(2)), x(3)), () => host.firstChild.remove());
  probe('before', () => { host.append(x(1)); return x(2); }, (b) => host.firstChild.before(b));

  probe('innerHTML', () => host.append(x(1)), () => { host.innerHTML = '<x-a id=2><x-a id=3></x-a></x-a><x-a id=4></x-a>'; });
  probe('innerHTML with a script', () => host.append(x(1)), () => { host.innerHTML = '<script>ran("s")</' + 'script><x-a id=2></x-a>'; });
  probe('innerHTML outside', () => document.createElement('div'), (d) => { d.innerHTML = '<x-a id=1></x-a><x-late></x-late>'; ran('set'); host.append(d); });
  probe('outerHTML', () => host.append(x(1)), () => { host.firstChild.outerHTML = '<x-a id=2></x-a>'; });
  probe('insertAdjacentHTML', () => host.append(x(1)), () => { host.firstChild.insertAdjacentHTML('beforebegin', '<x-a id=2></x-a>'); });
  probe('textContent', () => host.append(x(1, x(2)), x(3)), () => { host.textContent = ''; });
  probe('innerText', () => host.append(x(1), x(2)), () => { host.innerText = 'a\nb'; });
  probe('range', () => { host.append(x(1), x(2)); return x(3); }, (b) => { const r = document.createRange(); r.selectNode(host.firstChild); r.insertNode(b); });

  probe('a callback that removes the next one', () => { const a = x(1); a.then = () => document.getElementById('2')?.remove(); return [a, x(2)]; }, (b) => host.append(...b));
  probe('a callback that moves the next one', () => { const a = x(1); a.then = () => { const b = document.getElementById('2'); if (b.parentNode === host) other.append(b); }; return [a, x(2)]; }, (b) => host.append(...b));
  probe('a callback that removes itself', () => { const a = x(1); a.then = () => a.remove(); return [a, x(2)]; }, (b) => host.append(...b));
  probe('a callback that adds one', () => { const a = x(1); a.then = () => host.append(x(3)); return [a, x(2)]; }, (b) => host.append(...b));
  probe('a callback that throws', () => { const a = x(1); a.then = () => { addEventListener('error', (e) => { log.push('error'); e.preventDefault(); }, {once: true}); throw 1; }; return [a, x(2)]; }, (b) => host.append(...b));

  probe('frame and script', () => fragment(Object.assign(document.createElement('iframe'), {id: 'f'}), script('ran("s " + !!document.getElementById("f").contentWindow)')), (f) => host.append(f));
  probe('script and frame', () => fragment(script('ran("s " + !!document.getElementById("f").contentWindow)'), Object.assign(document.createElement('iframe'), {id: 'f'})), (f) => host.append(f));
  probe('frame and an element', () => { const a = x(1); a.then = () => ran('frame ' + !!document.getElementById('f').contentWindow); return fragment(a, Object.assign(document.createElement('iframe'), {id: 'f'})); }, (f) => host.append(f));
  probe('frames of a removed element', () => { const a = x(1, document.createElement('iframe')); host.append(a); return a; }, (a) => { a.disconnected = 1; a.remove(); ran('frame ' + !!a.firstChild.contentWindow); });
  host.remove();
  other.remove();
  return JSON.stringify(out);
})()
