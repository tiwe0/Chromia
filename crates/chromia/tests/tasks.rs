//! The tasks of a page and its workers: in which order they run, how soon, and
//! that nothing runs when there are none.

use std::time::{Duration, Instant};

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;

/// A page with a function `worker(script)`.
async fn page() -> Page {
    let html = "<script>
        const worker = (script) => new Worker(URL.createObjectURL(new Blob([script])));
    </script>";
    let page = Page::from_html(html, Some(chrome_160_macos())).await;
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

#[tokio::test]
async fn a_worker_answers_at_once() {
    let script = "(async () => {
        const echo = worker('onmessage = (event) => postMessage(event.data)');
        for (let i = 0; i < 200; i++) {
            const answer = await new Promise((done) => {
                echo.onmessage = (event) => done(event.data);
                echo.postMessage(i);
            });
            if (answer !== i) return 'wrong';
        }
        return 'done';
    })()";
    let mut page = page().await;
    let started = Instant::now();
    assert_eq!(resolve(&mut page, script).await, "done");
    let took = started.elapsed();
    assert!(took < Duration::from_secs(1), "{took:?}");
}

/// Timers of a worker run while it waits for messages, also those that a page
/// would not wait for.
#[tokio::test]
async fn a_worker_runs_its_timers() {
    let script = "new Promise((done) => {
        const log = [];
        worker(`
            let n = 0;
            const id = setInterval(() => {
                postMessage(++n);
                if (n === 3) { clearInterval(id); setTimeout(() => postMessage('late'), 2100); }
            }, 10);
        `).onmessage = ({ data }) => { log.push(data); if (data === 'late') done(log.join()); };
    })";
    assert_eq!(resolve(&mut page().await, script).await, "1,2,3,late");
}

#[tokio::test]
async fn a_worker_can_close_itself() {
    let mut page = page().await;
    let script = "new Promise((done) => {
        globalThis.open = worker('postMessage(1)');
        worker(`
            onmessage = () => postMessage('again');
            setTimeout(() => postMessage('timer'), 50);
            postMessage('first');
            close();
            postMessage('last');
        `).onmessage = function ({ data }) {
            (this.log ??= []).push(data);
            this.postMessage(1);
            setTimeout(() => done(this.log.join()), 200);
        };
    })";
    assert_eq!(resolve(&mut page, script).await, "first,last");

    let second = Duration::from_secs(1);
    page.event_loop().run_for(second).await;
    assert!(!page.event_loop().is_settled(), "the other worker lives");
    page.evaluate("open.terminate()").unwrap();
    page.event_loop().run_for(second).await;
    assert!(page.event_loop().is_settled());
}

/// The time that all threads of this process have run.
#[cfg(unix)]
fn cpu_time() -> Duration {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: fills `usage`, for which zeros are valid too.
    let usage = unsafe {
        libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr());
        usage.assume_init()
    };
    let duration = |time: libc::timeval| {
        Duration::from_secs(time.tv_sec as u64) + Duration::from_micros(time.tv_usec as u64)
    };
    duration(usage.ru_utime) + duration(usage.ru_stime)
}

/// How long the process runs in the next half second.
#[cfg(unix)]
fn cpu_time_ahead() -> Duration {
    let before = cpu_time();
    std::thread::sleep(Duration::from_millis(500));
    cpu_time() - before
}

/// Whether the process comes to rest. A busy machine may need its time for that.
#[cfg(unix)]
fn comes_to_rest() -> bool {
    (0..10).any(|_| cpu_time_ahead() < Duration::from_millis(10))
}

#[cfg(unix)]
#[tokio::test]
async fn a_worker_that_waits_takes_no_time() {
    let mut page = page().await;
    let script = "Promise.all([
        'postMessage(1)',
        'import(`data:text/javascript,postMessage(1); await new Promise(() => {})`)',
    ].map((script) => new Promise((done) => {
        worker(script).onmessage = done;
    }))).then(String)";
    resolve(&mut page, script).await;
    assert!(comes_to_rest());
}

#[cfg(unix)]
#[tokio::test]
async fn an_endless_worker_ends_with_its_page() {
    let mut page = page().await;
    let script = "Promise.all([
        'postMessage(1); while (true) {}',
        'const f = () => { while (true) {} }; onmessage = f; addEventListener(`message`, f); postMessage(1)',
        'postMessage(1); const f = () => Promise.resolve().then(f); f()',
    ].map((script) => new Promise((done) => {
        const endless = worker(script);
        endless.onmessage = done;
        endless.postMessage(1);
    }))).then(String)";
    resolve(&mut page, script).await;
    assert!(cpu_time_ahead() > Duration::from_millis(100));
    drop(page);
    assert!(comes_to_rest());
}

/// The clock of a page is a task of Tokio, which could outlive it.
#[tokio::test]
async fn nothing_is_left_of_a_page_with_timers() {
    let tasks = tokio::runtime::Handle::current().metrics();
    let mut left = Vec::new();
    for (script, last) in [
        ("", "0"),
        (
            "setInterval(() => {}, 10); setTimeout(() => {}, 60_000)",
            "0",
        ),
        // A message waits for its turn when the page goes.
        (
            "setTimeout(() => {}, 60_000); const { port1, port2 } = new MessageChannel()",
            "port1.onmessage = () => {}; port2.postMessage(0)",
        ),
        (
            "setTimeout(() => {}, 60_000)",
            "const script = document.createElement('script');
             script.type = 'module';
             script.textContent = 'await 0';
             document.head.append(script)",
        ),
    ] {
        let html = format!("<!DOCTYPE html><script>{script}</script>");
        let page = Page::from_html(&html, Some(chrome_160_macos())).await;
        let mut page = page.unwrap();
        page.evaluate(last).unwrap();
        drop(page);
        tokio::time::sleep(Duration::from_millis(50)).await;
        left.push(tasks.num_alive_tasks());
    }
    assert_eq!(left, [left[0]; 4]);
}

/// Libraries replace `setTimeout()` to follow what an application does.
#[tokio::test]
async fn the_engine_does_not_call_the_timers_of_a_page() {
    let mut page = Page::from_html(
        "<!DOCTYPE html><video></video><script>
            const calls = [];
            for (const name of ['setTimeout', 'setInterval', 'queueMicrotask']) {
                window[name] = () => calls.push(name);
            }
            const ended = [];
            AbortSignal.timeout(5).onabort = (event) => ended.push(event.target.reason.name);
            scheduler.postTask(() => ended.push('task'), { delay: 10 });
            const video = document.querySelector('video');
            video.cancelVideoFrameCallback(video.requestVideoFrameCallback(() => ended.push('no')));
            video.requestVideoFrameCallback(() => ended.push('frame'));
        </script>",
        None,
    )
    .await
    .unwrap();
    page.event_loop().run_for(Duration::from_millis(100)).await;
    let seen = page.evaluate("JSON.stringify([calls, ended])").unwrap();
    assert_eq!(seen, r#"[[],["TimeoutError","task","frame"]]"#);
}
