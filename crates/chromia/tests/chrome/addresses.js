// What a page sees when its address changes. Each case starts with a clean log.
(async () => {
  const out = {};
  const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
  let log = [];
  const at = () => location.pathname + location.search + location.hash;
  for (const type of ['hashchange', 'popstate']) {
    window.addEventListener(type, (e) => {
      const more = type === 'hashchange' ? [e.oldURL, e.newURL].map((u) => { const x = new URL(u); return x.pathname + x.search + x.hash; }) : [JSON.stringify(e.state)];
      log.push([type, e.isTrusted, e.bubbles, e.cancelable, e.constructor.name, e.target === window, at(), ...more].join(' '));
    });
  }
  const run = async (name, step) => {
    log = [];
    const before = history.length;
    let error;
    // Chrome completes an address that is not valid as far as it can.
    try { step(); } catch (e) { error = `${e.name}: ${e.message}`.replace("'http://['", "'http://[/'"); }
    log.push('sync ' + at());
    await sleep(60);
    out[name] = { log, at: at(), length: history.length - before, state: JSON.stringify(history.state), error };
  };
  history.replaceState({ start: 1 }, '');
  await run('hash', () => { location.hash = 'a'; });
  await run('same hash again', () => { location.hash = 'a'; });
  await run('hash with #', () => { location.hash = '#/b c'; });
  await run('empty hash', () => { location.hash = ''; });
  await run('empty hash again', () => { location.hash = ''; });
  await run('href fragment', () => { location.href = '#/c'; });
  await run('href same', () => { location.href = '#/c'; });
  await run('location = fragment', () => { location = '#/d'; });
  await run('assign fragment', () => { location.assign('#/e'); });
  await run('assign whole url', () => { location.assign(location.href.split('#')[0] + '#/f'); });
  await run('replace fragment', () => { location.replace('#/g'); });
  await run('link', () => { const a = document.createElement('a'); a.href = '#/h'; document.body.append(a); a.click(); a.remove(); });
  await run('pushState', () => { history.pushState({ p: 1 }, '', '?x=1#/i'); });
  await run('hash after pushState', () => { location.hash = '#/j'; });
  await run('back', () => { history.back(); });
  await run('back again', () => { history.back(); });
  await run('back over a hash', () => { history.back(); });
  await run('forward', () => { history.forward(); });
  await run('go(-2)', () => { history.go(-2); });
  await run('go(1000)', () => { history.go(1000); });
  await run('replaceState', () => { history.replaceState({ r: 1 }, '', '#/k'); });
  await run('bad url', () => { location.href = 'http://['; });
  await run('bad assign', () => { location.assign('http://['); });
  await run('bad replace', () => { location.replace('http://['); });
  await run('assign without', () => { location.assign(); });
  return JSON.stringify(out, null, 1);
})()
