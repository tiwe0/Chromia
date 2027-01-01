//! The tasks of a page: in which order they run, and how soon.

use std::time::Duration;

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;

async fn page() -> Page {
    let page = Page::from_html("", Some(chrome_160_macos())).await;
    page.unwrap()
}

/// What the promise `script` brings.
async fn resolve(page: &mut Page, script: &str) -> String {
    let result = page.evaluate_with_options(script, true, Duration::from_secs(10));
    result.await.unwrap()
}

#[tokio::test]
async fn microtasks_run_before_the_next_task() {
    let script = "new Promise((done) => {
        const log = [];
        const task = (name) => () => {
            log.push(name);
            Promise.resolve().then(() => log.push(name + 1)).then(() => log.push(name + 2));
        };
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = (event) => task(event.data)();
        setTimeout(task('a'), 0);
        setTimeout(task('b'), 0);
        port2.postMessage('c');
        port2.postMessage('d');
        setTimeout(task('e'), 1);
        setTimeout(task('f'), 1);
        setTimeout(() => done(log.join(' ')), 50);
    })";
    let log = resolve(&mut page().await, script).await;
    assert_eq!(log, "a a1 a2 b b1 b2 c c1 c2 d d1 d2 e e1 e2 f f1 f2");
}

/// Without this rule of the HTML standard, a page that waits for something with
/// `setTimeout(check, 0)` would keep a core busy.
#[tokio::test]
async fn timers_that_start_each_other_slow_down() {
    let script = "new Promise((done) => {
        const times = [performance.now()];
        const next = () => {
            times.push(performance.now());
            if (times.length > 12) done(times.map((time, i) => time - times[i - 1]).slice(1).join());
            else setTimeout(next, 0);
        };
        setTimeout(next, 0);
    })";
    let delays = resolve(&mut page().await, script).await;
    let delays: Vec<f64> = delays.split(',').map(|ms| ms.parse().unwrap()).collect();
    assert!(delays[6..].iter().all(|&ms| ms >= 3.9), "{delays:?}");
}
