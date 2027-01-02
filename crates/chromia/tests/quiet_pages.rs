//! When a page is loaded: as soon as nothing goes on that leads to content.

mod common;

use std::time::{Duration, Instant};

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;

/// How long it takes to load a page with this script.
async fn time_to_load(script: &str) -> Duration {
    let page = format!("<!DOCTYPE html><p>content</p><script>{script}</script>");
    let server = common::serve(move |path| match path {
        "/data" => "data".into(),
        "/never" => {
            std::thread::sleep(Duration::from_secs(20));
            "".into()
        }
        _ => page.clone(),
    });
    let started = Instant::now();
    let page = Page::navigate(&server, chrome_160_macos(), 3).await;
    let took = started.elapsed();
    let content = page
        .unwrap()
        .evaluate("document.querySelector('p').textContent");
    assert_eq!(content.unwrap(), "content");
    took
}

#[tokio::test]
async fn nobody_waits_for_timers_that_are_cleared() {
    for script in [
        "clearTimeout(setTimeout(() => {}, 1900))",
        "clearInterval(setInterval(() => {}, 1900))",
        // As most libraries do it to give up after a while.
        "const late = setTimeout(() => {}, 1900);
         fetch('/data').then(() => clearTimeout(late))",
    ] {
        let took = time_to_load(script).await;
        assert!(took < Duration::from_millis(1000), "{script}: {took:?}");
    }
}

/// What starts itself again and again is no reason to wait for a page.
#[tokio::test]
async fn loops_do_not_keep_a_page_loading() {
    for script in [
        "(function draw() { requestAnimationFrame(draw); })()",
        "(function look() { setTimeout(look, 50); })()",
        "(function look() { setTimeout(look, 0); })()",
        "(function rest() { requestIdleCallback(rest); })()",
        "setInterval(() => {}, 20)",
        "new Worker(URL.createObjectURL(new Blob(['setInterval(() => postMessage(0), 20)'])))
            .onmessage = () => {}",
        "(function late() { setTimeout(late, 1500); })()",
        // Nor do those that go on with an answer or a message, as advertisements do.
        "(function ask() { fetch('/data').then(() => setTimeout(ask, 900)); })()",
        "const { port1, port2 } = new MessageChannel();
         port1.onmessage = () => setTimeout(() => port2.postMessage(0), 900);
         port2.postMessage(0)",
        "onmessage = () => setTimeout(() => postMessage(0), 900); postMessage(0)",
        "const other = new Worker(URL.createObjectURL(new Blob(['onmessage = postMessage'])));
         other.onmessage = () => setTimeout(() => other.postMessage(0), 900);
         other.postMessage(0)",
    ] {
        let took = time_to_load(script).await;
        assert!(took < Duration::from_millis(3500), "{script}: {took:?}");
    }
}

/// Every answer gives timers the chance to see it, but not to those that have asked
/// for it again and again.
#[tokio::test]
async fn who_asks_whenever_it_looks_does_not_keep_a_page_loading() {
    for ask in [
        "fetch('/data')",
        "fetch('data:,x')",
        "const request = new XMLHttpRequest(); request.open('GET', '/data'); request.send()",
        "navigator.sendBeacon('/data', 'x')",
        "window.picture ??= new Image(); picture.src = '/data?' + Math.random()",
        "document.head.append(Object.assign(document.createElement('script'), { src: 'data:,' }))",
    ] {
        let took = time_to_load(&format!("setInterval(() => {{ {ask} }}, 150)")).await;
        assert!(took < Duration::from_millis(2000), "{ask}: {took:?}");
    }
}

/// A server lets such a request hang until it has something to say.
#[tokio::test]
async fn requests_that_hang_do_not_keep_a_page_loading() {
    let took = time_to_load(
        "fetch('/never');
         const request = new XMLHttpRequest();
         request.open('GET', '/never');
         request.send();
         new Image().src = '/never';
         import('/never')",
    );
    let took = took.await;
    assert!(took < Duration::from_millis(6500), "{took:?}");
}

#[tokio::test]
async fn nobody_waits_for_requests_that_are_given_up() {
    let took = time_to_load(
        "const giveUp = new AbortController();
         fetch('/never', { signal: giveUp.signal }).catch(() => {});
         const request = new XMLHttpRequest();
         request.open('GET', '/never');
         request.send();
         const other = new XMLHttpRequest();
         other.open('GET', '/never');
         other.timeout = 100;
         other.send();
         setTimeout(() => { giveUp.abort(); request.abort(); }, 50)",
    );
    let took = took.await;
    assert!(took < Duration::from_millis(1500), "{took:?}");
}

/// A module that waits goes on when something else happens. Nothing does here, as
/// far as anybody waits for it.
#[tokio::test]
async fn modules_that_wait_do_not_keep_a_page_loading() {
    for script in [
        "",
        "fetch('/never', { signal: AbortSignal.timeout(50) }).catch(() => {});",
        "fetch('/never', { headers: { accept: 'text/event-stream' } });",
        "setTimeout(() => {}, 5000);",
    ] {
        let waits = "import('data:text/javascript,await new Promise(() => {})')";
        let took = time_to_load(&format!("{script} {waits}")).await;
        assert!(took < Duration::from_millis(1500), "{script}: {took:?}");
    }
}

/// Scripts that look for something from time to time do not keep a page loading. But
/// they see what the page has waited for anyway.
#[tokio::test]
async fn who_looks_for_an_answer_sees_it() {
    const ASK: [(&str, &str); 2] = [
        (
            "/fetch",
            "fetch('/a.js').then((answer) => answer.text()).then(eval)",
        ),
        (
            "/script",
            "document.head.append(Object.assign(document.createElement('script'), { src: '/a.js' }))",
        ),
    ];
    let server = common::serve(|path| match ASK.iter().find(|(way, _)| *way == path) {
        Some((_, ask)) => format!(
            "<!DOCTYPE html><p></p><script>
                {ask};
                setInterval(() => {{
                    if (window.answer) document.querySelector('p').textContent = answer;
                }}, 100);
            </script>"
        ),
        None => {
            std::thread::sleep(Duration::from_millis(2300));
            "window.answer = 'an answer'".into()
        }
    });
    for (way, _) in ASK {
        let page = Page::navigate(&format!("{server}{way}"), chrome_160_macos(), 3).await;
        let content = "document.querySelector('p').textContent";
        assert_eq!(
            page.unwrap().evaluate(content).unwrap(),
            "an answer",
            "{way}"
        );
    }
}

/// A page may need one library to ask for the next one.
#[tokio::test]
async fn who_looks_for_one_script_after_the_other_sees_both() {
    let server = common::serve(|path| match path {
        "/first.js" => {
            std::thread::sleep(Duration::from_millis(2300));
            "window.first = true".into()
        }
        "/second.js" => {
            std::thread::sleep(Duration::from_millis(300));
            "window.second = true".into()
        }
        _ => "<!DOCTYPE html><p></p><script>
            const find = (name, found) => {
                const script = document.createElement('script');
                document.head.append(Object.assign(script, { src: `/${name}.js` }));
                const timer = setInterval(() => {
                    if (!window[name]) return;
                    clearInterval(timer);
                    found();
                }, 100);
            };
            find('first', () => find('second', () => {
                document.querySelector('p').textContent = 'both are there';
            }));
        </script>"
            .into(),
    });
    let page = Page::navigate(&server, chrome_160_macos(), 3).await;
    let content = "document.querySelector('p').textContent";
    assert_eq!(page.unwrap().evaluate(content).unwrap(), "both are there");
}

/// The time that an answer takes does not count as one that timers wait.
#[tokio::test]
async fn timers_around_a_slow_request_have_run() {
    let server = common::serve(|path| {
        if path == "/slow" {
            std::thread::sleep(Duration::from_millis(2200));
        }
        "<!DOCTYPE html><p></p><script>
            const later = (time) => new Promise((done) => setTimeout(done, time));
            (async () => {
                await later(300);
                await fetch('/slow');
                await later(600);
                document.querySelector('p').textContent = 'done';
            })();
        </script>"
            .into()
    });
    let page = Page::navigate(&server, chrome_160_macos(), 3).await;
    let content = "document.querySelector('p').textContent";
    assert_eq!(page.unwrap().evaluate(content).unwrap(), "done");
}

#[tokio::test]
async fn a_page_is_loaded_when_its_timers_have_run() {
    let server = common::serve(|_| {
        "<!DOCTYPE html><p>0</p><script>
            const p = document.querySelector('p');
            (function next() {
                if (++p.textContent < 5) setTimeout(next, 200);
            })();
        </script>"
            .into()
    });
    let page = Page::navigate(&server, chrome_160_macos(), 3).await;
    let content = page.unwrap().evaluate("p.textContent").unwrap();
    assert_eq!(content, "5");
}
