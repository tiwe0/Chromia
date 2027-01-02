// Constructors of custom elements that do more than they should, and what
// `attachShadow()` gives them if the markup has declared a shadow tree already.
(() => {
  const out = {};
  addEventListener('error', (e) => e.preventDefault());
  let log = [], number = 0;
  const host = document.createElement('div'), other = document.createElement('div');
  document.body.append(host, other);
  // An element whose constructor does `work`, which may return something else.
  const define = (work, more = {}) => {
    const tag = `c-${++number}`;
    customElements.define(tag, class extends HTMLElement {
      static observedAttributes = ['a'];
      constructor() {
        super();
        log.push('new');
        if (log.length > 20) throw new Error('again and again');
        const result = work?.call(this);
        if (result) return result;
      }
      connectedCallback() { log.push('+'); more.connected?.call(this); }
      disconnectedCallback() { log.push('-'); }
      attributeChangedCallback(name, old, value) { log.push(`${name}=${value}`); }
    });
    return tag;
  };
  const show = (e) => e && [e.constructor.name || 'own', e.matches(':defined') ? 'defined' : 'not defined', e.parentNode === host ? 'in host' : e.parentNode === other ? 'in other' : e.parentNode ? 'elsewhere' : 'nowhere', e.outerHTML.replace(/c-\d+/g, 'c-n')].join(', ');
  const probe = (name, run) => {
    host.replaceChildren(); other.replaceChildren(); log = [];
    let result;
    try { result = run(); } catch (e) { result = `${e.name}: ${e.message}`; }
    const seen = [Array.isArray(result) ? result : [result], log.join(' ')];
    out[name] = JSON.parse(JSON.stringify(seen).replace(/c-\d+/g, 'c-n'));
  };

  // What constructors do, in every way that an element can come to be.
  const works = {
    'nothing': undefined,
    'inserts itself': function () { other.append(this); log.push('end'); },
    'inserts itself twice': function () { other.append(this); host.append(this); },
    'removes itself': function () { this.remove(); },
    'throws': function () { throw new Error('no'); },
    'inserts itself and throws': function () { other.append(this); throw new Error('no'); },
    'returns another element': function () { return document.createElement('p'); },
    'returns an object': function () { return {}; },
    'sets an attribute': function () { this.setAttribute('a', 'mine'); },
    'adds a child': function () { this.append('child'); },
    'makes one of its kind': function () { if (log.length < 3) this.made = document.createElement(this.localName); },
    'parses one of its kind': function () { if (log.length < 3) other.innerHTML = `<${this.localName} a=2></${this.localName}>`; },
  };
  for (const [what, work] of Object.entries(works)) {
    probe(`${what}: createElement`, () => { const e = document.createElement(define(work)); const r = [show(e)]; host.append(e); r.push(show(e)); return r; });
    probe(`${what}: new`, () => { const tag = define(work); const e = new (customElements.get(tag))(); const r = [show(e)]; host.append(e); r.push(show(e)); return r; });
    probe(`${what}: innerHTML`, () => { const tag = define(work); host.innerHTML = `<${tag} a=1></${tag}>`; return [show(host.firstChild), show(other.firstChild)]; });
    probe(`${what}: define`, () => { host.innerHTML = `<c-${number + 1} a=1></c-${number + 1}>`; const e = host.firstChild; define(work); return [show(e)]; });
    probe(`${what}: upgrade`, () => { const tag = define(work); const t = document.createElement('template'); t.innerHTML = `<${tag} a=1></${tag}>`; const e = t.content.firstChild; customElements.upgrade(e); const r = [show(e)]; host.append(e); r.push(show(e)); return r; });
    probe(`${what}: cloneNode`, () => { const tag = define(work); const t = document.createElement('template'); t.innerHTML = `<${tag} a=1></${tag}>`; const e = document.importNode(t.content, true).firstChild; const r = [show(e)]; host.append(e); r.push(show(e)); return r; });
    probe(`${what}: tried again`, () => { const tag = define(work); host.innerHTML = `<${tag} a=1></${tag}>`; const e = host.firstChild ?? other.firstChild; if (!e) return 'gone'; log.push('|'); customElements.upgrade(e); e.remove(); host.append(e); e.setAttribute('a', 2); return [show(e)]; });
  }

  // Pages hide elements until they are defined.
  const look = (e) => [getComputedStyle(e).display, e.offsetHeight > 0, getComputedStyle(e.nextSibling).color, document.querySelectorAll('div > :defined').length];
  const hidden = (run) => {
    const tag = `c-${number + 1}`, style = document.createElement('style');
    style.textContent = `${tag} { display: block } ${tag}:not(:defined) { display: none } ${tag}:not(:defined) + p { color: rgb(255, 0, 0) }`;
    document.head.append(style);
    host.innerHTML = `<${tag}>x</${tag}><p>y</p>`;
    const seen = [look(host.firstChild)];
    try { run(); } catch (e) { seen.push(e.name); }
    seen.push(look(host.firstChild));
    style.remove();
    return seen;
  };
  probe('hidden until defined', () => hidden(() => define()));
  probe('hidden, and the constructor throws', () => hidden(() => define(works.throws)));

  // The same element is asked for twice.
  probe('super() twice', () => { const tag = `c-${++number}`; customElements.define(tag, class extends HTMLElement { constructor() { super(); log.push('new'); new (customElements.get('c-none') ?? Object)(); try { super(); } catch (e) { log.push(e.name); } } }); host.innerHTML = `<${tag}></${tag}>`; return show(host.firstChild); });
  probe('new inside before super()', () => { const tag = `c-${++number}`; let first = true; customElements.define(tag, class X extends HTMLElement { constructor() { if (first) { first = false; new X(); } super(); log.push('new'); } }); host.innerHTML = `<${tag}></${tag}>`; return show(host.firstChild); });
  probe('new inside after super()', () => { const tag = `c-${++number}`; let first = true; customElements.define(tag, class X extends HTMLElement { constructor() { super(); log.push('new'); if (first) { first = false; this.b = new X(); } } }); host.innerHTML = `<${tag}></${tag}>`; return [show(host.firstChild), show(host.firstChild.b), host.firstChild.b === host.firstChild]; });
  probe('parent and child', () => { const inner = define(); const outer = define(function () { log.push(this.firstChild?.matches(':defined')); }); host.innerHTML = `<${outer} a=1><${inner} a=2></${inner}></${outer}>`; return show(host.firstChild); });
  probe('connectedCallback throws', () => { const tag = define(undefined, { connected() { throw new Error('late'); } }); host.innerHTML = `<${tag}></${tag}>`; const e = host.firstChild; other.append(e); return show(e); });

  // Shadow trees that the markup declares.
  const declared = (tag, attrs = 'shadowrootmode=open', rest = '') => `<${tag}><template ${attrs}><b>declared</b><slot></slot></template>light${rest}</${tag}>`;
  const attach = (e, init = { mode: 'open' }) => { try { const r = e.attachShadow(init); return [r === e.shadowRoot, r.mode, r.innerHTML, r.delegatesFocus, r.slotAssignment, r.clonable, r.serializable]; } catch (x) { return `${x.name}: ${x.message}`; } };
  const inside = (e) => [e.shadowRoot && e.shadowRoot.innerHTML, e.innerHTML];
  probe('attachShadow() of a declared one', () => { host.setHTMLUnsafe(declared('p')); const e = host.firstChild, r = e.shadowRoot, b = r.firstChild; return [attach(e), e.shadowRoot === r, b.parentNode, inside(e), attach(e)]; });
  probe('attachShadow() with other options', () => { host.setHTMLUnsafe(declared('p')); return [attach(host.firstChild, { mode: 'open', delegatesFocus: true, slotAssignment: 'manual', clonable: true, serializable: true })]; });
  probe('attachShadow() without the options', () => { host.setHTMLUnsafe(declared('p', 'shadowrootmode=open shadowrootdelegatesfocus shadowrootclonable shadowrootserializable')); return [attach(host.firstChild)]; });
  probe('attachShadow() with another mode', () => { host.setHTMLUnsafe(declared('p')); const e = host.firstChild; return [attach(e, { mode: 'closed' }), inside(e), attach(e)]; });
  probe('attachShadow() of a closed one', () => { host.setHTMLUnsafe(declared('p', 'shadowrootmode=closed')); const e = host.firstChild; return [attach(e), attach(e, { mode: 'closed' }), e.shadowRoot, attach(e, { mode: 'closed' })]; });
  probe('attachShadow() of a copy', () => { host.setHTMLUnsafe(declared('p', 'shadowrootmode=open shadowrootclonable')); const e = host.firstChild.cloneNode(true); return [inside(e), attach(e), inside(e)]; });
  probe('attachShadow() of a copy after attachShadow()', () => { host.setHTMLUnsafe(declared('p', 'shadowrootmode=open shadowrootclonable')); attach(host.firstChild); const e = host.firstChild.cloneNode(true); return [inside(e), attach(e), inside(e)]; });
  probe('attachShadow() of a copy of an own one', () => { const p = document.createElement('p'); p.attachShadow({ mode: 'open', clonable: true }).innerHTML = 'own'; const e = p.cloneNode(true); return [inside(e), attach(e), inside(e)]; });
  probe('changed before attachShadow()', () => { host.setHTMLUnsafe(declared('p')); const e = host.firstChild; e.shadowRoot.append('more'); return [attach(e)]; });
  probe('elements in a declared tree that is emptied', () => { const inner = define(); host.setHTMLUnsafe(`<p><template shadowrootmode=open><${inner}></${inner}></template></p>`); const e = host.firstChild; return [attach(e)]; });
  const own = function () { const old = this.shadowRoot?.innerHTML; const root = this.attachShadow({ mode: 'open' }); log.push(`found ${old}, got ${root.innerHTML}`); root.innerHTML = '<i>own</i>'; };
  probe('constructor, defined before', () => { const tag = define(own); host.setHTMLUnsafe(declared(tag)); const e = host.firstChild; return [inside(e), show(e)]; });
  probe('constructor, defined after', () => { host.setHTMLUnsafe(declared(`c-${number + 1}`)); define(own); const e = host.firstChild; return [inside(e), show(e)]; });
  probe('constructor that keeps the declared one', () => { host.setHTMLUnsafe(declared(`c-${number + 1}`)); define(function () { log.push(this.shadowRoot ? 'keeps' : 'makes'); if (!this.shadowRoot) own.call(this); }); return [inside(host.firstChild)]; });
  probe('closed, defined after', () => { host.setHTMLUnsafe(declared(`c-${number + 1}`, 'shadowrootmode=closed')); define(function () { const root = this.attachShadow({ mode: 'closed' }); log.push(root.innerHTML); root.innerHTML = '<i>own</i>'; }); return [inside(host.firstChild)]; });
  return JSON.stringify(out);
})()
