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
        "(function late() { setTimeout(late, 1500); })()",
    ] {
        let took = time_to_load(script).await;
        assert!(took < Duration::from_millis(3500), "{script}: {took:?}");
    }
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
