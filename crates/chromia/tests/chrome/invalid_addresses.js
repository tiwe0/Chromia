// What the interfaces that take an address say about one that is not valid.
(async () => {
  const out = {};
  const bad = 'http://[';
  const run = async (name, f) => {
    try { const r = await f(); out[name] = `returned ${typeof r === 'object' ? Object.prototype.toString.call(r) : JSON.stringify(r)}`; }
    catch (e) { out[name] = `${e.constructor.name} ${e.name}: ${e.message}`; }
  };
  await run('xhr', () => { new XMLHttpRequest().open('GET', bad); });
  await run('websocket', () => { new WebSocket(bad); });
  await run('websocket relative', () => { const w = new WebSocket('/ws'); const u = w.url.replace(location.host, 'HOST'); w.close(); return u; });
  await run('websocket hash', () => { new WebSocket('ws://a/#x'); });
  await run('eventsource', () => { new EventSource(bad); });
  await run('fetch', () => fetch(bad));
  await run('fetch credentials', () => fetch('http://u:p@a/'));
  await run('Request', () => { new Request(bad); });
  await run('Request credentials', () => { new Request('http://u:p@a/'); });
  await run('redirect', () => { Response.redirect(bad); });
  await run('Worker', () => { new Worker(bad); });
  await run('SharedWorker', () => { new SharedWorker(bad); });
  await run('sendBeacon', () => navigator.sendBeacon(bad));
  await run('sendBeacon data', () => navigator.sendBeacon('data:,x'));
  await run('serviceWorker', () => navigator.serviceWorker.register(bad));
  await run('caches', async () => { const c = await caches.open('x'); return c.match(bad); });
  await run('caches.add', async () => { const c = await caches.open('x'); return c.add(bad); });
  await run('import', () => import(bad));
  await run('cookieStore', () => cookieStore.get({ url: bad }));
  await run('navigation', () => navigation.navigate(bad).committed);
  await run('registerProtocolHandler', () => navigator.registerProtocolHandler('web+x', 'http://[%s'));
  return JSON.stringify(out, null, 1);
})()
