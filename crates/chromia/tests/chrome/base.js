// What relative addresses are relative to, with and without `<base>`.
(async () => {
  const out = {};
  const head = document.head;
  const probe = (name) => {
    const a = document.createElement('a'); a.href = 'x';
    const img = document.createElement('img'); img.setAttribute('src', 'i.png');
    const form = document.createElement('form'); form.setAttribute('action', 'go');
    const bare = document.createElement('form');
    const here = location.origin;
    const short = (u) => String(u).replaceAll(here, '');
    const request = (url) => { try { return short(new Request(url).url); } catch (e) { return e.message; } };
    let socket = '';
    try { const e = new EventSource('es'); socket = e.url; e.close(); } catch (e) { socket = e.name; }
    out[name] = {
      baseURI: short(document.baseURI), a: short(a.href), img: short(img.src), form: short(form.action), bare: short(bare.action),
      request: request('r'), empty: request(''), es: short(socket),
      empty_a: (() => { const e = document.createElement('a'); e.setAttribute('href', ''); return short(e.href); })(),
      hash_a: (() => { const e = document.createElement('a'); e.setAttribute('href', '#h'); return short(e.href); })(),
      URL: short(document.URL),
    };
  };
  const base = (href, where = head) => { const b = document.createElement('base'); if (href !== undefined) b.setAttribute('href', href); where.append(b); return b; };
  history.replaceState(null, '', '/a/b/c?q=1#f');
  probe('none');
  const first = base('/deep/er/'); probe('absolute path');
  out['base.href'] = [first.href.replace(location.origin, ''), first.getAttribute('href')];
  first.setAttribute('href', 'rel/'); probe('relative');
  first.setAttribute('href', 'https://cdn.example/lib/'); probe('other origin');
  first.setAttribute('href', ''); probe('empty');
  first.setAttribute('href', 'javascript:1'); probe('javascript');
  first.setAttribute('href', 'data:,x'); probe('data');
  first.setAttribute('href', 'http://['); probe('invalid');
  first.removeAttribute('href'); probe('without href');
  first.setAttribute('href', '/one/');
  const second = base('/two/'); probe('two');
  head.prepend(second); probe('two, other order');
  second.remove(); probe('the other one');
  first.remove(); probe('removed');
  const inBody = base('/body/', document.body); probe('in the body'); inBody.remove();
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'base'); svg.setAttribute('href', '/svg/'); head.append(svg); probe('svg'); svg.remove();
  const shadow = document.createElement('div'); document.body.append(shadow); base('/shadow/', shadow.attachShadow({ mode: 'open' })); probe('in a shadow tree'); shadow.remove();
  const b = base('/p/');
  history.pushState(null, '', 'pushed'); out.pushed = location.pathname; probe('after pushState');
  history.pushState(null, '', '?only'); out.pushedQuery = location.pathname + location.search;
  location.hash = 'z'; out.hash = location.pathname + location.search + location.hash;
  b.remove();
  return JSON.stringify(out, null, 1);
})()
