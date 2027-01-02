//! Scripts that the scripts of a page put into it: what is loaded side by side,
//! in which order they run, what holds them up, and what waits for them.

mod common;

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use chromia::Page;
use chromia::host::{CreateInstanceRequest, CreateTabRequest, InstanceManager};
use chromia::stealth::presets::chrome_160_macos;
use serde::Deserialize;
use serde_json::{Value, json};

/// How many modules [`Crowd`] waits for.
const MODULES: usize = 10;

/// `add(src, more)` puts a script into the page. Its events are noted in `log`.
const ADD: &str = "<!doctype html><script>
    window.log = [];
    window.add = (src, more = {}) => {
        const script = document.createElement('script');
        Object.assign(script, { src }, more);
        for (const kind of ['load', 'error'])
            script.addEventListener(kind, () => log.push(`${kind} ${src}`));
        document.head.append(script);
    };
    addEventListener('load', () => log.push('loaded'));
</script>";

/// Lets nobody through before all are there.
#[derive(Default)]
struct Crowd {
    here: Mutex<usize>,
    is_complete: Condvar,
}

impl Crowd {
    /// Returns whether the others have come in time.
    fn join(&self) -> bool {
        let mut here = self.here.lock().unwrap();
        *here += 1;
        self.is_complete.notify_all();
        let is_missing = |here: &mut usize| *here < MODULES;
        let limit = Duration::from_secs(5);
        let end = self.is_complete.wait_timeout_while(here, limit, is_missing);
        !end.unwrap().1.timed_out()
    }
}

/// Serve `page` at `/` and some scripts.
fn serve(page: impl Into<String>) -> String {
    let page = page.into();
    let crowd = Crowd::default();
    common::serve(move |path| match path.split_once('?') {
        Some(("/crowd.js", number)) => match crowd.join() {
            true => format!("log.push('{number}')"),
            false => "log.push('alone')".into(),
        },
        _ => match path {
            "/" => format!("{ADD}{page}"),
            "/a.js" => "log.push('a')".into(),
            "/throws.js" => "throw new Error('of throws')".into(),
            "/endless.js" => "while (true);".into(),
            "/never.js" => {
                std::thread::sleep(Duration::from_secs(60));
                String::new()
            }
            _ => String::new(),
        },
    })
}

async fn open(address: &str) -> Page {
    let page = Page::navigate(address, chrome_160_macos(), 1).await;
    page.expect("the page loads")
}

/// What `script` or its promise gives.
async fn ask(page: &mut Page, script: &str) -> Value {
    let limit = Duration::from_secs(10);
    let answer = page.evaluate_json_with_options(script, true, Some(limit));
    answer.await.expect("the script runs")
}

/// What is in `log` as soon as there are `count` entries.
async fn log_of(page: &mut Page, count: usize) -> Value {
    let wait = format!(
        "new Promise((done) => {{
            const look = () => log.length < {count} ? setTimeout(look, 5) : done(log);
            look();
        }})"
    );
    ask(page, &wait).await
}

/// The `load` event comes when everything is there that scripts have added until
/// then, also in listeners, promises and timers of each other.
#[tokio::test]
async fn the_page_is_loaded_when_they_are_there() {
    let added = "<script type=module></script>
        <script>add('/a.js?1', { onload: () => setTimeout(() => add('/a.js?2')) })</script>";
    let mut page = open(&serve(added)).await;
    let log = ask(&mut page, "log").await;
    assert_eq!(log, json!(["load /a.js?1", "load /a.js?2", "loaded"]));

    let added = "<script>document.addEventListener('DOMContentLoaded', async () => {
        await null;
        add('/a.js?3');
    })</script>";
    let mut page = open(&serve(added)).await;
    let log = ask(&mut page, "log").await;
    assert_eq!(log, json!(["load /a.js?3", "loaded"]));
}

#[tokio::test]
async fn what_was_added_before_is_asked_for_first() {
    let page = "<script>add('/module.js', { type: 'module' }); add('/classic.js')</script>";
    let address = common::serve_in_turn(move |path| {
        if path == "/" {
            return format!("{ADD}{page}");
        }
        std::thread::sleep(Duration::from_millis(50));
        String::new()
    });
    let log = ask(&mut open(&address).await, "log").await;
    assert_eq!(
        log,
        json!(["load /module.js", "load /classic.js", "loaded"])
    );
}

/// The page waits for five seconds, and has the time to show what it begins then.
#[tokio::test]
async fn the_page_is_loaded_without_those_that_hang() {
    for added in [
        "add('/never.js')",
        "add('/never.js', { type: 'module' })",
        "add('/never.js', { async: false }); add('/throws.js', { async: false })",
        "const module = document.createElement('script');
         document.head.append(Object.assign(module, { type: 'module', text: `import '/never.js'` }))",
    ] {
        let page = "<script>addEventListener('load', async () => {
            const answer = await fetch('/a.js');
            log.push(await answer.text());
        });";
        let page = format!("{page} {added}; add('/a.js')</script>");
        let started = Instant::now();
        let mut page = open(&serve(page)).await;
        let took = started.elapsed();
        let log = ask(&mut page, "[...log, document.readyState]").await;
        let expected = ["a", "load /a.js", "loaded", "log.push('a')", "complete"];
        assert_eq!(log, json!(expected), "{added}");
        assert!(took < Duration::from_secs(7), "{added}: {took:?}");
    }
}

#[tokio::test]
async fn modules_that_wait_for_each_other_are_loaded_at_once() {
    let mut page = open(&serve("")).await;
    let add = format!(
        "log.length = 0;
         for (let i = 0; i < {MODULES}; i++) add(`/crowd.js?${{i}}`, {{ type: 'module', async: false }})"
    );
    let _ = page.evaluate(&add);
    let log = log_of(&mut page, 2 * MODULES).await;
    let in_order = (0..MODULES).flat_map(|i| [i.to_string(), format!("load /crowd.js?{i}")]);
    assert_eq!(log, json!(in_order.collect::<Vec<_>>()));
}

/// Its element only hears that there was a module.
#[tokio::test]
async fn a_module_that_throws_was_loaded() {
    let mut page = open(&serve("")).await;
    let _ = page.evaluate(
        "log.length = 0;
         for (let i = 0; i < 12; i++)
             add(`/${i % 3 ? 'nothing' : 'throws'}.js?${i}`, { type: 'module' })",
    );
    let log = log_of(&mut page, 12).await;
    let log = log.as_array().unwrap();
    let is_load = |entry: &Value| entry.as_str().unwrap().starts_with("load ");
    assert!(log.len() == 12 && log.iter().all(is_load), "{log:?}");
}

/// A `<link>` is loaded as soon as it names a style sheet.
#[tokio::test]
async fn links_are_loaded_when_they_have_become_sheets() {
    let mut page = open(&serve("")).await;
    let heard = ask(
        &mut page,
        r#"(async () => {
            const heard = [];
            const href = 'data:text/css,p{}';
            const wait = () => new Promise((done) => setTimeout(done, 50));
            const add = async (name, spoil, repair) => {
                const link = document.createElement('link');
                Object.assign(link, { rel: 'stylesheet', href });
                for (const kind of ['load', 'error'])
                    link.addEventListener(kind, () => heard.push(kind));
                spoil(link);
                document.head.append(link);
                await wait();
                heard.push(name);
                repair(link);
                await wait();
            };
            await add('href', (link) => link.removeAttribute('href'), (link) => link.href = href);
            await add('rel', (link) => link.rel = 'x', (link) => link.rel = 'stylesheet');
            await add('type', (link) => link.type = 'text/less', (link) => link.type = 'text/css');
            await add('disabled', (link) => link.disabled = true, (link) => link.disabled = false);
            return heard;
        })()"#,
    )
    .await;
    let expected = "href load rel load type load disabled load";
    assert_eq!(heard, json!(expected.split(' ').collect::<Vec<_>>()));
}

/// A browser would hang for ever.
#[tokio::test]
async fn what_waits_for_an_endless_script_runs_when_that_is_ended() {
    for kind in ["", "module"] {
        let mut page = open(&serve("")).await;
        let add = format!(
            "log.length = 0;
             add('/endless.js', {{ type: '{kind}', async: false }});
             add('/a.js', {{ async: false }})"
        );
        let _ = page.evaluate(&add);
        let limit = Duration::from_secs(1);
        let never = "new Promise(() => {})";
        let _ = page.evaluate_with_options(never, true, limit).await;
        let log = log_of(&mut page, 2).await;
        let log = log.as_array().unwrap();
        assert!(log.contains(&json!("load /a.js")), "{kind}: {log:?}");
    }
}

/// Nobody has to wait for what an address holds itself.
#[tokio::test]
async fn data_and_blobs_have_run_before_the_next_command() {
    let hosts = InstanceManager::new(1);
    let host = hosts
        .create_instance(CreateInstanceRequest::default())
        .await;
    let host = hosts
        .get_instance(&host.unwrap().instance_id)
        .await
        .unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    let evaluate = async |script| host.tab_evaluate(&tab.tab_id, script).await.unwrap();
    host.tab_navigate(&tab.tab_id, &serve(""), 1).await.unwrap();
    evaluate(
        "log.length = 0;
         const blob = new Blob([`log.push('blob')`], { type: 'text/javascript' });
         for (const src of ['data:text/javascript,log.push(`data`)', URL.createObjectURL(blob)])
             add(src);
         const style = document.createElement('link');
         const href = 'data:text/css,html { color: rgb(1, 2, 3) }';
         Object.assign(style, { rel: 'stylesheet', href });
         document.head.append(style); 0",
    )
    .await;
    let ran = evaluate("log.filter((entry) => !entry.includes(':')).join()").await;
    assert_eq!(ran, "data,blob");
    let color = evaluate("getComputedStyle(document.documentElement).color").await;
    assert_eq!(color, "rgb(1, 2, 3)");
}

/// What Chrome 159 does with the modules below under a `Content-Security-Policy`.
#[derive(Deserialize)]
struct Case {
    policy: String,
    /// The modules that have run.
    ran: String,
    /// How many the page heard of that have not.
    refused: usize,
}

/// Inline modules that a script adds run under the same policies as in Chrome.
#[tokio::test]
async fn policies_count_for_inline_modules() {
    const PAGE: &str = "<!doctype html><script src=/adds.js nonce=abc></script>";
    const ADDS: &str = r#"
        window.ran = []; window.told = [];
        document.addEventListener('securitypolicyviolation', (event) => {
            const { blockedURI, effectiveDirective, violatedDirective, disposition } = event;
            told.push([blockedURI, effectiveDirective, violatedDirective, disposition].join(' '));
        });
        const add = (textContent, nonce = '') => {
            const script = document.createElement('script');
            document.head.append(Object.assign(script, { type: 'module', textContent, nonce }));
        };
        add("ran.push('plain')");
        add("ran.push('nonce')", 'abc');
        add("ran.push('wrong')", 'abcd');
        add("ran.push('empty')");
        add("ran.push('hashed')");"#;
    let cases: BTreeMap<String, Case> =
        serde_json::from_str(include_str!("chrome/inline_policies.json")).expect("JSON");
    let policies: BTreeMap<_, _> = cases
        .iter()
        .map(|(name, case)| (format!("/{name}"), case.policy.clone()))
        .collect();
    let address = common::serve_raw(move |path| match policies.get(path) {
        None => common::raw("200 OK\r\nContent-Type: text/javascript", ADDS),
        Some(policy) => {
            let head =
                format!("200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: {policy}");
            common::raw(&head, PAGE)
        }
    });
    let mut wrong = Vec::new();
    for (
        name,
        Case {
            policy,
            ran,
            refused,
        },
    ) in cases
    {
        let mut page = open(&format!("{address}/{name}")).await;
        let answer = ask(&mut page, "[ran.join(' '), ...told]").await;
        let told = "inline script-src-elem script-src-elem enforce".to_string();
        let expected = json!([vec![ran], vec![told; refused]].concat());
        if answer != expected {
            wrong.push(format!(
                "{policy}\n  Chrome  {expected}\n  Chromia {answer}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
