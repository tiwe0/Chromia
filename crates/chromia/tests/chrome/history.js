// Where the page is after calls of `history` that follow each other at once.
(async () => {
  const answers = {};
  const here = location.href;
  const pause = () => new Promise((done) => setTimeout(done, 60));
  const at = () => `${location.search || 'start'}${location.hash} ${JSON.stringify(history.state)}`;
  const push = (name) => history.pushState(name, '', `?${name}`);
  let seen = [];
  addEventListener('popstate', () => seen.push(`popstate ${at()}`));
  addEventListener('hashchange', () => seen.push(`hashchange ${at()}`));

  /** Start with the entries a, b, c and d, and be at c. */
  const check = async (name, script) => {
    history.pushState('start', '', here);
    for (const entry of ['a', 'b', 'c', 'd']) push(entry);
    history.back();
    await pause();
    const length = history.length;
    seen = [];
    try {
      script();
    } catch (error) {
      seen.push(String(error));
    }
    seen.push(`at once ${at()}`);
    await pause();
    seen.push(`then ${at()}`);
    const log = seen;
    const added = history.length - length;
    // What is behind and before this entry?
    const around = [];
    for (const delta of [-1, 2]) {
      history.go(delta);
      await pause();
      around.push(at());
    }
    answers[name] = [...log, `entries ${added}`, `around ${around.join(' | ')}`];
  };

  await check('nothing', () => {});
  await check('back', () => history.back());
  await check('back, back', () => {
    history.back();
    history.back();
  });
  await check('back, forward', () => {
    history.back();
    history.forward();
  });
  await check('back, push', () => {
    history.back();
    push('x');
  });
  await check('back, replace', () => {
    history.back();
    history.replaceState('x', '', '?x');
  });
  await check('back, hash', () => {
    history.back();
    location.hash = 'x';
  });
  await check('push, back', () => {
    push('x');
    history.back();
  });
  await check('hash, back', () => {
    location.hash = 'x';
    history.back();
  });
  await check('go(-2), back', () => {
    history.go(-2);
    history.back();
  });
  await check('go(1), forward', () => {
    history.go(1);
    history.forward();
  });
  await check('go(5)', () => history.go(5));
  await check('go(5), back', () => {
    history.go(5);
    history.back();
  });
  await check('go(1000000)', () => history.go(1e6));
  await check('go(4294967295)', () => history.go(4294967295));
  // There are 50 entries now, the first goes for each new one.
  await check('back, push, when it is full', () => {
    history.back();
    push('x');
  });
  await check('go(-2), push, back', () => {
    history.go(-2);
    push('x');
    history.back();
  });
  await check('go(-2), replace, back', () => {
    history.go(-2);
    history.replaceState('x', '', '?x');
    history.back();
  });
  history.replaceState(null, '', here);
  return JSON.stringify(answers);
})()
