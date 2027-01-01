// What relative addresses are relative to in frames without an address.
(async () => {
  const out = {};
  const short = (address) => String(address).replaceAll(location.origin, '');
  const base = (href) => { const b = document.createElement('base'); b.setAttribute('href', href); document.head.append(b); return b; };
  const frame = (attributes) => new Promise((done) => {
    const f = document.createElement('iframe');
    for (const [name, value] of Object.entries(attributes)) f.setAttribute(name, value);
    f.onload = () => done(f);
    document.body.append(f);
    setTimeout(() => done(f), 300);
  });
  const look = ({ contentWindow: window, contentDocument: document }) => {
    const a = document.createElement('a');
    a.setAttribute('href', 'x');
    return {
      baseURI: short(document.baseURI), a: short(a.href), URL: document.URL, href: window.location.href,
      origin: short(window.origin) || 'the same', request: short(new window.Request('r').url),
      fromHere: short(window.eval("new URL('y', document.baseURI).href")),
    };
  };
  history.replaceState(null, '', '/a/b/c?q=1#f');
  out['blank, no base'] = look(await frame({}));
  out['srcdoc, no base'] = look(await frame({ srcdoc: '<p>' }));
  const b = base('/app/');
  const blank = await frame({});
  out.blank = look(blank);
  out['about:blank'] = look(await frame({ src: 'about:blank' }));
  const doc = await frame({ srcdoc: '<p>' });
  out.srcdoc = look(doc);
  out['srcdoc with a base'] = look(await frame({ srcdoc: '<base href="inner/"><p>' }));
  out['srcdoc with its own origin'] = look(await frame({ srcdoc: '<base href="https://b.example/inner/"><p>' }));
  b.remove();
  out['blank after the base is gone'] = look(blank);
  out['srcdoc after the base is gone'] = look(doc);
  return JSON.stringify(out, null, 1);
})()
