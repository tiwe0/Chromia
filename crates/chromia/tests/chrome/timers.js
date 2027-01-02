// What a page gets that uses setTimeout() and setInterval().
(async () => {
  const answers = {};
  const pause = (ms) => new Promise((done) => setTimeout(done, ms));
  /** Run `script` with a function that logs, and wait for 60 ms. */
  const check = async (name, script) => {
    const log = [];
    try {
      const result = script((...words) => log.push(words.join(' ')));
      if (result instanceof Promise) await result;
    } catch (error) {
      log.push(String(error));
    }
    await pause(60);
    answers[name] = [...log];
  };
  const named = (log, name) => () => {
    log(name);
    Promise.resolve().then(() => log(name, 'then'));
  };

  await check('order', (log) => {
    setTimeout(named(log, '20'), 20);
    setTimeout(named(log, '0'), 0);
    setTimeout(named(log, '10'), 10);
    setTimeout(named(log, 'none'));
    setTimeout(named(log, '0 again'), 0);
    setTimeout(named(log, '10 again'), 10);
    setTimeout(named(log, '-5'), -5);
    queueMicrotask(() => log('microtask'));
    log('at once');
  });
  await check('this and arguments', (log) => {
    setTimeout(function () {
      'use strict';
      log(this === window, JSON.stringify([...arguments]));
    }, 0, 1, 'two', null, undefined, [3]);
    setTimeout(function () {
      log(this === window, arguments.length);
    }, 0);
    const interval = setInterval(function () {
      'use strict';
      clearInterval(interval);
      log(this === window, JSON.stringify([...arguments]));
    }, 1, 'interval');
  });
  await check('delays', (log) => {
    const values = [
      ['5', 5], [5.9, 5], ['0x5', 5], [null, 0], [undefined, 0], [NaN, 0], [Infinity, 0], [-5, 0],
      ['', 0], ['abc', 0], [2147483648, 0], [4294967296 + 12, 12], [{ valueOf: () => 3 }, 3], [[7], 7], [true, 1],
    ];
    return Promise.all(values.map(([value, expected]) => new Promise((done) => {
      const started = performance.now();
      setTimeout(() => {
        const took = performance.now() - started;
        done([String(value), took >= expected - 0.5 && took < expected + 40]);
      }, value);
    }))).then((results) => results.forEach((result) => log(...result)));
  });
  await check('code', (log) => {
    window.logCode = log;
    setTimeout('var ofTimer = 5; logCode(typeof ofTimer, this === window)', 0);
    setTimeout('logCode("later", typeof ofTimer, window.ofTimer)', 5);
    setTimeout('function functionOfTimer() {}', 0);
    setTimeout('logCode(typeof functionOfTimer, typeof args)', 5, 'args');
    setTimeout('let lexicalOfTimer = 1', 0);
    setTimeout('logCode(typeof lexicalOfTimer)', 5);
    setTimeout('this is no code', 0);
    setTimeout({ toString: () => 'logCode("object")' }, 5);
    setTimeout(null, 0);
    const interval = setInterval('logCode("interval"); clearInterval(window.intervalOfCode)', 5);
    window.intervalOfCode = interval;
  });
  await check('cleared', (log) => {
    const a = setTimeout(() => log('a'), 5);
    clearTimeout(a);
    const b = setInterval(() => log('b'), 5);
    clearTimeout(b);
    const c = setTimeout(() => log('c'), 5);
    clearInterval(c);
    const d = setTimeout(() => log('d'), 5);
    clearTimeout(String(d));
    const e = setTimeout(() => log('e'), 5);
    clearTimeout(e + 0.5);
    const f = setTimeout(() => log('f'), 5);
    for (const value of [undefined, null, 0, -1, NaN, 'x', {}, f + 1000]) log(typeof clearTimeout(value));
    clearTimeout();
  });
  await check('cleared by others', (log) => {
    setTimeout(() => {
      log('a');
      clearTimeout(b);
      Promise.resolve().then(() => clearTimeout(c));
    }, 0);
    const b = setTimeout(() => log('b'), 0);
    const c = setTimeout(() => log('c'), 0);
    setTimeout(() => log('d'), 0);
    const e = setTimeout(() => {
      log('e');
      clearTimeout(e);
    }, 1);
  });
  await check('intervals', (log) => {
    let count = 0;
    const a = setInterval(() => {
      log('a', ++count);
      if (count === 3) clearInterval(a);
    }, 2);
    const b = setInterval(() => {
      clearInterval(b);
      log('b');
      throw new Error('on purpose');
    }, 2);
    let errors = 0;
    const c = setInterval(() => {
      if (++errors === 3) {
        clearInterval(c);
        log('c', errors);
      }
      throw new Error('on purpose');
    }, 3);
  });
  await check('an interval keeps its rhythm', async (log) => {
    const rhythm = async () => {
      const started = performance.now();
      let count = 0;
      await new Promise((done) => {
        const interval = setInterval(() => {
          const end = performance.now() + 12;
          while (performance.now() < end);
          if (++count === 10) {
            clearInterval(interval);
            done();
          }
        }, 20);
      });
      const took = performance.now() - started;
      return took > 200 && took < 260;
    };
    // The machine may be busy.
    let keeps = false;
    for (let i = 0; i < 5 && !keeps; i++) keeps = await rhythm();
    log(keeps);
  });
  await check('numbers', (log) => {
    const numbers = [setTimeout(() => {}, 0), setInterval(() => {}, 1e6), setTimeout(() => {}, 0)];
    clearInterval(numbers[1]);
    log(numbers[0] > 0, numbers[1] - numbers[0], numbers[2] - numbers[1]);
  });
  await check('wrong arguments', (log) => {
    for (const call of [
      () => setTimeout(),
      () => setInterval(),
      () => setTimeout(Symbol('x')),
      () => setTimeout(() => {}, Symbol('x')),
      () => setTimeout(() => {}, { valueOf() { throw new RangeError('no'); } }),
      () => clearTimeout(Symbol('x')),
      () => queueMicrotask(),
      () => queueMicrotask(1),
    ]) {
      try {
        log(typeof call());
      } catch (error) {
        log(String(error));
      }
    }
  });
  await check('idle callbacks', (log) => {
    requestIdleCallback((deadline) => log('a', deadline.didTimeout, deadline.timeRemaining() <= 50, deadline instanceof IdleDeadline));
    const b = requestIdleCallback(() => log('b'));
    cancelIdleCallback(b);
    requestIdleCallback(function () {
      'use strict';
      log('c', this === undefined, arguments.length);
      throw new Error('on purpose');
    });
    requestIdleCallback(() => log('d'));
  });
  return JSON.stringify(answers);
})()
