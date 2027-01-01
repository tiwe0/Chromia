// What is left of a frame that is taken out of the page or moved inside it.
(async () => {
  const out = {};
  const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
  let log;
  window.say = (text) => log.push(text);
  const frame = async (html) => {
    const element = document.createElement('iframe');
    const loaded = new Promise((done) => { element.onload = done; });
    element.srcdoc = html;
    document.body.append(element);
    await loaded;
    return element;
  };
  const T = async (name, html, act, wait = 60) => {
    log = [];
    let element;
    try {
      const stuck = sleep(1000).then(() => { throw new Error('stuck'); });
      element = await Promise.race([frame(html), stuck]);
      await Promise.race([act(element, element.contentWindow), stuck]);
    } catch (e) { log.push(`${e.name}: ${e.message}`); }
    await sleep(wait);
    out[name] = log.join(', ');
    element?.remove();
    await sleep(0);
  };
  const script = (code) => `<script>${code}</scr` + 'ipt>';

  await T('timeout', script(`setTimeout(() => top.say('ran'), 10)`), (f) => f.remove());
  await T('timeout that is due', script(`onmessage = () => {}; setTimeout(() => top.say('ran'), 0)`), (f) => f.remove());
  await T('interval', script(`setInterval(() => top.say('tick'), 5)`), async (f) => { await sleep(20); f.remove(); log.length = 0; });
  await T('animation frame', script(`requestAnimationFrame(() => top.say('ran'))`), (f) => f.remove());
  await T('message before', script(`onmessage = (e) => top.say(e.data)`), (f, w) => { w.postMessage('x', '*'); f.remove(); });
  await T('message after', script(`onmessage = (e) => top.say(e.data)`), (f, w) => { f.remove(); w.postMessage('x', '*'); });
  await T('message while it is there', script(`onmessage = (e) => top.say(e.data)`), (f, w) => { w.postMessage('x', '*'); });
  await T('timeout afterwards', '', (f, w) => { f.remove(); say(typeof w.setTimeout(() => say('ran'), 0)); });
  await T('timeout of a function kept', '', (f, w) => { const { setTimeout } = w; f.remove(); try { setTimeout(() => say('ran'), 0); } catch (e) { say(e.name); } });
  await T('interval afterwards', '', (f, w) => { f.remove(); w.setInterval(() => say('tick'), 5); });
  await T('call', script(`function call() { top.say('called'); return 1; }`), (f, w) => { const { call } = w; f.remove(); say(call()); });
  await T('function after', script(`function call() { return 1; }`), (f, w) => { f.remove(); say(typeof w.call); });
  await T('window', '', (f, w) => {
    const d = w.document;
    f.remove();
    say([f.contentWindow, f.contentDocument, w.closed, w.parent, w.top, w.frameElement, w.length, window.length].join(' '));
    say([w.document === d, d.defaultView, w.location.href, d.URL].join(' '));
  });
  await T('event in it', script(`addEventListener('x', () => { heard = true; })`), (f, w) => { f.remove(); w.dispatchEvent(new Event('x')); say(w.heard); });
  await T('event in its document', script(`document.addEventListener('x', () => { heard = true; })`), (f, w) => { const d = w.document; f.remove(); d.dispatchEvent(new Event('x')); say(w.heard); });
  await T('moved', script(`let n = 0; setInterval(() => top.say('tick ' + ++n), 10)`), async (f, w) => {
    const div = document.createElement('div'); document.body.append(div);
    const loaded = new Promise((done) => { f.onload = done; });
    div.append(f);
    say(f.contentWindow === w);
    await loaded;
    log.length = 0;
    await sleep(25);
    say(`ticks of frames: ${log.filter((text) => text.endsWith(' 1')).length}`);
    log = log.slice(-1);
    div.remove();
  });
  await T('parent removed', `<body>${script(`setTimeout(() => top.say('ran'), 10)`)}`, (f) => {
    const div = document.createElement('div'); document.body.append(div); div.append(f); log.length = 0; div.remove();
  });
  await T('nested', `<iframe srcdoc="<script>setInterval(() => top.say('tick'), 5)</scr` + `ipt>"></iframe>`, async (f) => { await sleep(40); say(log.length > 0); const [last] = log.slice(-1); f.remove(); log = [last]; });
  await T('removes itself', script(`addEventListener('message', () => { frameElement.remove(); top.say('still here'); setTimeout(() => top.say('later'), 0); Promise.resolve().then(() => top.say('microtask')); })`), (f, w) => { w.postMessage('', '*'); });
  await T('promise', script(`var went = false; function wait(p) { p.then(() => { went = true; }); }`), async (f, w) => { let go; w.wait(new Promise((done) => { go = done; })); f.remove(); go(); await sleep(5); say(w.went); });
  await T('promise of its own', script(`var go, went = false; new Promise((done) => { go = done; }).then(() => { went = true; });`), async (f, w) => { const { go } = w; f.remove(); go(); await sleep(5); say(w.went); });
  await T('moveBefore', script(`setInterval(() => top.say('tick'), 5)`), async (f, w) => {
    const div = document.createElement('div'); document.body.append(div); div.moveBefore(f, null);
    say(f.contentWindow === w); log.length = 1; await sleep(30); log.length = Math.min(log.length, 2); f.remove(); div.remove(); log = log.slice(0, 2);
  });
  await T('replaced', script(`setInterval(() => top.say('tick'), 5)`), async (f) => { await sleep(10); f.replaceWith('x'); log.length = 0; });
  await T('innerHTML', script(`setInterval(() => top.say('tick'), 5)`), async (f) => {
    const div = document.createElement('div'); document.body.append(div);
    const loaded = new Promise((done) => { f.onload = done; });
    div.append(f); await loaded; div.innerHTML = ''; log.length = 0; div.remove();
  });
  await T('srcdoc again', script(`setInterval(() => top.say('old'), 5)`), async (f, w) => {
    const loaded = new Promise((done) => { f.onload = done; });
    f.srcdoc = script(`setTimeout(() => top.say('new'), 5)`);
    await loaded; log.length = 0; say(f.contentWindow === w);
  });
  return JSON.stringify(out);
})()
