//! Scripts that never end cost neither the page nor a thread for ever.

use std::time::{Duration, Instant};

use chromia::Page;
use chromia::host::{CreateInstanceRequest, CreateTabRequest, EngineHandle, InstanceManager};
use chromia::stealth::presets::chrome_160_macos;

mod common;

/// Scripts that call others which never end, or which call two more each.
const ENDLESS: &[&str] = &[
    "for (const i of [1, 2, 3]) addEventListener('x', () => { while (true); });
     dispatchEvent(new Event('x'))",
    "addEventListener('x', () => {
         dispatchEvent(new Event('x'));
         dispatchEvent(new Event('x'));
     });
     dispatchEvent(new Event('x'))",
    "customElements.define('x-a', class extends HTMLElement {
         connectedCallback() { while (true); }
     });
     document.body.innerHTML = '<x-a></x-a><x-a></x-a><x-a></x-a>'",
    "customElements.define('x-a', class extends HTMLElement {
         connectedCallback() {
             this.append(document.createElement('x-a'));
             this.append(document.createElement('x-a'));
         }
     });
     document.body.innerHTML = '<x-a></x-a>'",
    "customElements.define('x-a', class extends HTMLElement {
         constructor() {
             super();
             this.cloneNode(true);
             this.cloneNode(true);
         }
     });
     document.createElement('x-a')",
    "window.start = () => {
         for (const i of [1, 2]) {
             const script = document.createElement('script');
             script.text = 'start()';
             document.body.append(script);
         }
     };
     start()",
    // V8 itself cannot end this.
    "document.body.innerHTML = '<p>'.repeat(20_000);
     document.querySelectorAll(Array(5_000).fill('a b:not(i)').join())",
];

#[tokio::test]
async fn all_that_a_script_calls_ends_with_it() {
    for script in ENDLESS {
        let html = Page::from_html("<p>text</p>", Some(chrome_160_macos()));
        let mut page = html.await.unwrap();
        let started = Instant::now();
        let limit = Duration::from_millis(500);
        let result = page.evaluate_with_options(script, false, limit).await;
        let took = started.elapsed();
        let error = result.expect_err(script).to_string();
        assert!(chromia::is_eval_timeout_error(&error), "{script}: {error}");
        assert!(took < Duration::from_secs(3), "{script}: {took:?}");
        assert_eq!(page.evaluate("1 + 1").unwrap(), "2", "{script}");
    }
}

/// A style for which not everything has been looked at is not kept.
#[tokio::test]
async fn nothing_remains_of_a_search_that_was_given_up() {
    let html = format!(
        "<style>
            #menu {{ height: 50px }} body:has(.open) #menu {{ display: none }}
            #side {{ width: 100px }} body:has(.open) #side {{ width: 300px }}
        </style>
        <div id=menu>menu</div><div id=side>side</div><i id=other></i>
        {}<p class=open>open</p>",
        "<p><b>x</b></p>".repeat(4_000)
    );
    let page = Page::from_html(&html, Some(chrome_160_macos())).await;
    let mut page = page.unwrap();
    let look = "[getComputedStyle(menu).display, menu.offsetHeight, side.offsetWidth].join()"
        .replace("menu", "document.getElementById('menu')")
        .replace("side", "document.getElementById('side')");
    assert_eq!(page.evaluate(&look).unwrap(), "none,0,300");
    let endless = "for (let i = 0;; i++) {
        document.getElementById('other').className = 'c' + i;
        document.getElementById('side').offsetWidth;
    }";
    let limit = Duration::from_millis(500);
    let ended = page.evaluate_with_options(endless, false, limit).await;
    assert!(ended.is_err());
    assert_eq!(page.evaluate(&look).unwrap(), "none,0,300");
}

/// Requests for which a script blocks its page. The server never answers.
const BLOCKED: &[&str] = &[
    "const request = new XMLHttpRequest();
     request.open('GET', '/never', false);
     request.send()",
    "for (;;) {
         const request = new XMLHttpRequest();
         request.open('GET', '/never', false);
         try { request.send(); } catch {}
     }",
    "for (;;) document.write('<script src=\"/never\"></' + 'script>')",
    "for (;;) new Worker('/never')",
];

#[tokio::test]
async fn nobody_waits_for_a_server_longer_than_for_the_script() {
    let server = common::serve(|path| {
        if path == "/never" {
            std::thread::sleep(Duration::from_secs(20));
        }
        "<p>text</p>".into()
    });
    for script in BLOCKED {
        let page = Page::navigate(&server, chrome_160_macos(), 1).await;
        let mut page = page.unwrap();
        let started = Instant::now();
        let limit = Duration::from_millis(500);
        let result = page.evaluate_with_options(script, false, limit).await;
        let took = started.elapsed();
        let error = result.expect_err(script).to_string();
        assert!(chromia::is_eval_timeout_error(&error), "{script}: {error}");
        assert!(took < Duration::from_secs(3), "{script}: {took:?}");
        assert_eq!(page.evaluate("1 + 1").unwrap(), "2", "{script}");
    }
}

/// The page goes on with this after the script that starts it.
const TIMER: &str = "setTimeout(() => { while (true); }, 0); 1";

#[tokio::test]
async fn an_endless_timer_is_stopped_after_a_while() {
    let mut page = Page::from_html("", Some(chrome_160_macos())).await.unwrap();
    assert_eq!(page.evaluate(TIMER).unwrap(), "1");
    let started = Instant::now();
    let _ = page
        .event_loop()
        .run_until_idle(Duration::from_millis(50))
        .await;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(15), "{took:?}");
    assert_eq!(page.evaluate("1 + 1").unwrap(), "2");
}

/// An interval costs the commands that follow little, after the first time.
#[tokio::test]
async fn an_endless_interval_does_not_hold_up_every_command() {
    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let id = info.instance_id.as_str();
    let url = common::serve(|_| String::new());
    hosts.navigate(id, &url, 1).await.unwrap();
    let interval = "setInterval(() => { while (true); }, 0); 1";
    hosts.evaluate(id, interval).await.unwrap();
    hosts.evaluate(id, "1").await.unwrap();
    for _ in 0..3 {
        let started = Instant::now();
        assert_eq!(hosts.evaluate(id, "1 + 1").await.unwrap(), "2");
        let took = started.elapsed();
        assert!(took < Duration::from_secs(2), "{took:?}");
    }
}

#[tokio::test]
async fn a_tab_with_an_endless_timer_can_be_closed() {
    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let id = info.instance_id.as_str();
    let url = common::serve(|_| String::new());
    hosts.navigate(id, &url, 1).await.unwrap();
    let evaluate = hosts.evaluate(id, TIMER);
    let _ = tokio::time::timeout(Duration::from_secs(1), evaluate).await;
    let started = Instant::now();
    hosts.destroy_instance(id, false).await.unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// It hears from another tab, and nobody has set a deadline for that.
#[tokio::test]
async fn a_tab_with_an_endless_listener_can_be_closed() {
    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let id = info.instance_id.as_str();
    let url = common::serve(|path| match path {
        "/hears" => "<script>
            const channel = new BroadcastChannel('c');
            channel.onmessage = () => { while (true); };
        </script>"
            .into(),
        _ => String::new(),
    });
    let hears = format!("{url}/hears");
    hosts.navigate(id, &hears, 1).await.unwrap();
    let first = hosts.list_tabs(id).await.unwrap().remove(0);
    let second = CreateTabRequest {
        url: Some(url),
        ..CreateTabRequest::default()
    };
    let second = hosts.create_tab(id, second).await.unwrap();
    let say = "new BroadcastChannel('c').postMessage(1); 1";
    hosts.tab_evaluate(id, &second.tab_id, say).await.unwrap();
    let hears = hosts.tab_evaluate(id, &first.tab_id, "1");
    let _ = tokio::time::timeout(Duration::from_secs(1), hears).await;
    let started = Instant::now();
    hosts.destroy_instance(id, false).await.unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[test]
fn an_engine_with_an_endless_timer_can_be_dropped() {
    let engine = EngineHandle::spawn();
    let url = common::serve(|_| String::new());
    engine.navigate(&url, chrome_160_macos(), 1).unwrap();
    assert_eq!(engine.evaluate(TIMER).unwrap(), "1");
    let started = Instant::now();
    drop(engine);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
}
