// What a page gets that draws with requestAnimationFrame().
(async () => {
  const answers = {};
  const frame = () => new Promise((done) => requestAnimationFrame(done));
  /** Run `script` with a function that logs, and wait for some frames. */
  const check = async (name, script) => {
    const log = [];
    try {
      script((...words) => log.push(words.join(' ')));
    } catch (error) {
      log.push(String(error));
    }
    for (let i = 0; i < 4; i++) await frame();
    answers[name] = log;
  };
  const named = (log, name) => () => {
    log(name);
    Promise.resolve().then(() => log(name, 'then'));
  };

  await check('in the order of the calls', (log) => {
    for (const name of ['a', 'b', 'c', 'd', 'e', 'f']) requestAnimationFrame(named(log, name));
    log('later');
  });
  await check('one time for all', (log) => {
    const times = [];
    for (let i = 0; i < 5; i++) requestAnimationFrame((time) => times.push(time));
    requestAnimationFrame((time) => log(times.every((other) => other === time), time <= performance.now()));
  });
  await check('the next frame is for new calls', (log) => {
    requestAnimationFrame((first) => {
      log('a');
      requestAnimationFrame((second) => log('c', second > first));
    });
    requestAnimationFrame(() => log('b'));
  });
  await check('cancelled before', (log) => {
    const a = requestAnimationFrame(() => log('a'));
    requestAnimationFrame(() => log('b'));
    cancelAnimationFrame(a);
  });
  await check('cancelled by the one before', (log) => {
    let b = 0;
    requestAnimationFrame(() => {
      log('a');
      cancelAnimationFrame(b);
    });
    b = requestAnimationFrame(() => log('b'));
    requestAnimationFrame(() => log('c'));
  });
  await check('cancelled by a microtask of the one before', (log) => {
    let b = 0;
    requestAnimationFrame(() => Promise.resolve().then(() => cancelAnimationFrame(b)));
    b = requestAnimationFrame(() => log('b'));
    requestAnimationFrame(() => log('c'));
  });
  await check('cancelled by itself and by the one after', (log) => {
    const a = requestAnimationFrame(() => {
      cancelAnimationFrame(a);
      log('a');
    });
    requestAnimationFrame(() => {
      cancelAnimationFrame(a);
      log('b');
    });
  });
  await check('cancelled for the next frame', (log) => {
    requestAnimationFrame(() => {
      const next = requestAnimationFrame(() => log('next'));
      requestAnimationFrame(() => log('other'));
      cancelAnimationFrame(next);
    });
  });
  await check('odd numbers to cancel', (log) => {
    requestAnimationFrame(() => log('a'));
    for (const value of [undefined, null, 0, -1, 1e10, 'x', {}, NaN]) log(typeof cancelAnimationFrame(value));
  });
  await check('this and arguments', (log) => {
    requestAnimationFrame(function () {
      log(this === window, arguments.length, typeof arguments[0]);
    });
    requestAnimationFrame(function () {
      'use strict';
      log(this === undefined, this === window);
    });
  });
  await check('numbers go up', (log) => {
    const numbers = [0, 0, 0].map(() => requestAnimationFrame(() => {}));
    log(numbers[0] > 0, numbers[1] - numbers[0], numbers[2] - numbers[1]);
  });
  await check('the same function twice', (log) => {
    const call = () => log('called');
    requestAnimationFrame(call);
    requestAnimationFrame(call);
  });
  await check('wrong arguments', (log) => {
    for (const args of [[], [undefined], [null], [1], [{}], [{ handleEvent() {} }]]) {
      try {
        requestAnimationFrame(...args);
        log('fine');
      } catch (error) {
        log(String(error));
      }
    }
  });
  await check('errors', (log) => {
    requestAnimationFrame(() => {
      log('a');
      throw new Error('on purpose');
    });
    requestAnimationFrame(() => log('b'));
  });
  await check('a timer between two frames', (log) => {
    requestAnimationFrame(() => {
      setTimeout(() => log('timer'), 0);
      requestAnimationFrame(() => log('frame'));
    });
  });
  return JSON.stringify(answers);
})()
