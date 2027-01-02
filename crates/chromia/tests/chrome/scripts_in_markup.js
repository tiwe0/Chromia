(async () => {
  window.ran = []; window.log = x => ran.push(x);
  const S = (x, a = '') => `<script${a}>log(${JSON.stringify(x)})</scr` + 'ipt>';
  const wait = ms => new Promise(r => setTimeout(r, ms));
  const body = document.body, div = h => { const d = document.createElement('div'); d.innerHTML = h; return d; };
  const steps = {
    'innerHTML': () => { div(S('1')); body.insertAdjacentHTML('beforeend', S('1b')); const d = document.createElement('div'); body.append(d); d.innerHTML = S('1c'); },
    'innerHTML then append': () => body.append(div(S('2'))),
    'innerHTML, clone, append': () => body.append(div(S('3')).cloneNode(true)),
    'contextual fragment': () => body.append(document.createRange().createContextualFragment(S('4'))),
    'contextual fragment, clone': () => body.append(document.createRange().createContextualFragment(S('5')).cloneNode(true)),
    'template.innerHTML, clone': () => { const t = document.createElement('template'); t.innerHTML = S('6'); body.append(t.content.cloneNode(true)); },
    'template.innerHTML, importNode': () => { const t = document.createElement('template'); t.innerHTML = S('7'); body.append(document.importNode(t.content, true)); },
    'template.innerHTML, move': () => { const t = document.createElement('template'); t.innerHTML = S('8'); body.append(t.content); },
    'template of the page, clone': () => body.append(document.getElementById('t1').content.cloneNode(true)),
    'template of the page, move': () => body.append(document.getElementById('t1').content),
    'createElement': () => { const s = document.createElement('script'); s.textContent = "log('11')"; body.append(s); body.append(s); body.append(s.cloneNode(true)); },
    'empty, then text': () => { const s = document.createElement('script'); body.append(s); s.textContent = "log('12')"; },
    'empty from innerHTML, then text': () => { const d = div('<script></scr' + 'ipt>'); body.append(d); d.firstChild.textContent = "log('13')"; },
    'DOMParser, adopt': () => { const d = new DOMParser().parseFromString(S('14'), 'text/html'); body.append(d.querySelector('script')); },
    'createHTMLDocument, innerHTML': () => { const d = document.implementation.createHTMLDocument(''); d.body.innerHTML = S('15'); body.append(d.body.firstChild); },
    'setHTMLUnsafe': () => { const d = document.createElement('div'); body.append(d); d.setHTMLUnsafe(S('16')); },
    'outerHTML': () => { const d = div('<p></p>'); body.append(d); d.firstChild.outerHTML = S('17'); },
    'attribute': () => { const s = document.createElement('script'); s.setAttribute('type', 'text/plain'); s.textContent = "log('18')"; body.append(s); s.type = ''; s.append(' '); },
    'shadow root': () => { const d = document.createElement('div'); body.append(d); d.attachShadow({ mode: 'open' }).innerHTML = S('19'); d.shadowRoot.append(document.createRange().createContextualFragment(S('19b'))); },
    'link by innerHTML': () => { const d = document.createElement('div'); body.append(d); d.innerHTML = '<link rel=stylesheet href="data:text/css,body{--linked:1}">'; },
    'style by innerHTML': () => { const d = document.createElement('div'); body.append(d); d.innerHTML = '<style>body{--styled:1}</style>'; },
    'image by innerHTML': () => div('<img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" onload="log(\'img\')" onerror="log(\'img error\')">'),
  };
  const out = {};
  for (const [name, f] of Object.entries(steps)) { ran.length = 0; try { f(); } catch (e) { ran.push(String(e)); } await wait(30); out[name] = ran.slice(); }
  const style = getComputedStyle(document.body); out.linked = style.getPropertyValue('--linked'); out.styled = style.getPropertyValue('--styled');
  return JSON.stringify(out, null, 1);
})()
