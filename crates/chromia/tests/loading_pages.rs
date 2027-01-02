//! What a caller gets from `Page::navigate()`: the page that the address leads
//! to, as its scripts have left it.

mod common;

use chromia::host::{CreateInstanceRequest, CreateTabRequest, InstanceManager, NavigateOptions};
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_macos;
use chromia::{Page, SpaWaitOptions};
use std::time::{Duration, Instant};

/// More of it than any page needs, as some sites put into the page itself.
fn style() -> String {
    format!("<style>{}</style>", ".a { color: red }\n".repeat(4000))
}

async fn open(server: &str, path: &str) -> Page {
    let address = format!("{server}{path}");
    Page::navigate(&address, chrome_160_macos(), 3)
        .await
        .unwrap()
}

/// The page to which `address` leads once it is as `wait` says.
async fn open_and_wait(address: &str, wait: &SpaWaitOptions) -> Page {
    open_within(Duration::from_secs(10), address, Some(wait)).await
}

/// The same with a limit, and perhaps without a `wait`.
async fn open_within(limit: Duration, address: &str, wait: Option<&SpaWaitOptions>) -> Page {
    let profile = chrome_160_macos();
    let client = HttpClient::new(&profile).unwrap();
    Page::navigate_with_client_state_budget_and_wait(
        address,
        profile,
        client,
        None,
        3,
        Some(limit),
        wait,
    )
    .await
    .unwrap()
}

/// A tab shows its page until another one is there, also if that one never comes.
#[tokio::test]
async fn a_tab_keeps_its_page_when_nobody_answers() {
    let server = common::serve(|_| {
        "<title>first</title><script>
            setTimeout(() => { location.href = 'http://127.0.0.1:1/'; }, 500);
        </script>"
            .into()
    });
    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let host = hosts.get_instance(&info.instance_id).await.unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    let tab = host.get_tab(&tab.tab_id).unwrap();

    let wait = SpaWaitOptions {
        wait_for_function: Some("document.title === 'second'".into()),
        ..Default::default()
    };
    let options = NavigateOptions {
        timeout: Some(Duration::from_secs(5)),
        wait: Some(wait),
        ..Default::default()
    };
    let answer = tab.navigate_with_options(&server, options);
    let error = answer.await.unwrap_err().to_string();
    assert!(error.contains("refused"), "{error}");
    assert_eq!(tab.evaluate("document.title").await.unwrap(), "first");
}

/// The scripts of a page run once, however much of it is no content.
#[tokio::test]
async fn short_content_in_long_markup_stays_as_it_is() {
    let server = common::serve(|path| match path {
        "/app.js" => "document.querySelector('main').textContent = 'the app'".into(),
        _ => format!(
            "<!DOCTYPE html>{}<body><main>the server</main><script>
                globalThis.runs = (globalThis.runs ?? 0) + 1;
            </script><script src=/app.js></script>",
            style()
        ),
    });
    let mut page = open(&server, "/").await;
    let now = "document.querySelector('main').textContent + runs";
    assert_eq!(page.evaluate(now).unwrap(), "the app1");
}

/// As when a framework fails to take over the page that the server has made.
#[tokio::test]
async fn a_page_whose_scripts_have_failed_shows_what_was_sent() {
    let server = common::serve(|_| {
        format!(
            "<!DOCTYPE html><body><main>{}</main><script>
                globalThis.runs = (globalThis.runs ?? 0) + 1;
                document.querySelector('main').remove();
                throw new Error('no application');
            </script>",
            "the content ".repeat(200)
        )
    });
    let mut page = open(&server, "/").await;
    let now = "document.querySelector('main').textContent.slice(0, 11) + runs";
    assert_eq!(page.evaluate(now).unwrap(), "the content1");
}

/// What an application shows in place of the text of the server.
#[tokio::test]
async fn an_application_that_renders_anew_is_the_page() {
    let server = common::serve(|path| match path {
        "/data" => "[1, 2, 3]".into(),
        _ => format!(
            "<!DOCTYPE html><body><div id=root>{}</div><script>
                const root = document.querySelector('#root');
                root.innerHTML = '<svg></svg>';
                console.error(new Error('of no importance'));
                setTimeout(async () => {{
                    const items = await (await fetch('/data')).json();
                    setTimeout(() => {{
                        root.innerHTML = items.map((item) => `<li><a>${{item}}</a>`).join('');
                    }}, 300);
                }}, 100);
            </script>",
            "the content ".repeat(200)
        ),
    });
    let wait = SpaWaitOptions {
        wait_for_selector: Some("li:nth-child(3)".into()),
        ..Default::default()
    };
    for waits in [false, true] {
        let mut page = if waits {
            open_and_wait(&format!("{server}/"), &wait).await
        } else {
            open(&server, "/").await
        };
        let now = page.evaluate("root.isConnected + root.textContent");
        assert_eq!(now.unwrap(), "true123", "waits: {waits}");
    }
}

/// A wait goes on in the page to which the first one leads, whenever that is.
#[tokio::test]
async fn what_a_caller_waits_for_may_be_on_the_next_page() {
    let server = common::serve(|path| {
        let script = match path {
            "/soon" => "setTimeout(() => { location.href = '/end'; }, 250)",
            "/late" => "setTimeout(() => { location.href = '/soon'; }, 1000)",
            "/answer" => {
                "setTimeout(async () => { await fetch('/'); location.replace('/end'); }, 200)"
            }
            "/reload" => {
                "const was_here = document.cookie.includes('seen');
                 document.cookie = 'seen=1';
                 if (was_here) document.title = 'the end';
                 else setTimeout(() => location.reload(), 300);"
            }
            _ => "document.title = 'the end'",
        };
        format!("<title>on the way</title><p>text</p><script>{script}</script>")
    });
    let is_there = "document.title === 'the end'";
    let wait = |function: Option<&str>, quiet| SpaWaitOptions {
        wait_for_function: function.map(Into::into),
        wait_for_network_idle_ms: quiet,
        ..Default::default()
    };
    for (path, wait) in [
        ("/soon", wait(Some(is_there), None)),
        ("/soon", wait(None, Some(400))),
        ("/late", wait(Some(is_there), None)),
        ("/answer", wait(Some(is_there), None)),
        ("/reload", wait(Some(is_there), None)),
    ] {
        let mut page = open_and_wait(&format!("{server}{path}"), &wait).await;
        assert_eq!(page.evaluate(is_there).unwrap(), "true", "{path} {wait:?}");
    }
}

/// However complete the page looks that sends us elsewhere.
#[tokio::test]
async fn a_page_that_leads_elsewhere_is_not_the_answer() {
    let server = common::serve(|path| {
        let script = match path {
            "/at-once" => "location.href = '/end'",
            "/soon" => "setTimeout(() => location.replace('/end'), 50)",
            "/app" => {
                "document.querySelector('#root').innerHTML = '<p>leaving</p>';
                 setTimeout(() => location.assign('/end'), 50)"
            }
            _ => return "<title>the end</title>".into(),
        };
        let content = "<p>some content</p>".repeat(4000);
        format!("<!DOCTYPE html><div id=root>{content}</div><script>{script}</script>")
    });
    for path in ["/at-once", "/soon", "/app"] {
        let mut page = open(&server, path).await;
        assert_eq!(
            page.evaluate("document.title").unwrap(),
            "the end",
            "{path}"
        );
    }
}

/// A page stays where it is if it leads to a file or to nothing at all.
#[tokio::test]
async fn a_page_stays_until_another_one_comes() {
    let server = common::serve_raw(|path| match path {
        "/nothing" => common::raw("204 No Content", ""),
        "/file" => {
            let head = "200 OK\r\nContent-Type: text/html\r\nContent-Disposition: attachment";
            common::raw(head, "<title>the file</title>")
        }
        "/archive" => common::raw("200 OK\r\nContent-Type: application/zip", "PK"),
        from => {
            let to = from.trim_start_matches("/to");
            let script = format!(
                "setTimeout(() => {{ location.href = '{to}' }}, 20);
                 setTimeout(() => {{ document.title = 'done' }}, 500)"
            );
            common::raw(
                "200 OK\r\nContent-Type: text/html",
                &format!("<title>on the way</title><p>text</p><script>{script}</script>"),
            )
        }
    });
    let wait = SpaWaitOptions {
        wait_for_function: Some("document.title === 'done'".into()),
        ..Default::default()
    };
    for path in ["/to/nothing", "/to/file", "/to/archive"] {
        for waits in [false, true] {
            let mut page = match waits {
                true => open_and_wait(&format!("{server}{path}"), &wait).await,
                false => open(&server, path).await,
            };
            let now = "document.title + location.pathname";
            assert_eq!(page.evaluate(now).unwrap(), format!("done{path}"));
        }
    }
}

/// A page that has led to a file goes on, and gets to its next page.
#[tokio::test]
async fn a_page_that_stays_can_still_leave() {
    let server = common::serve_raw(|path| {
        let page = |html: &str| common::raw("200 OK\r\nContent-Type: text/html", html);
        match path {
            "/file" => common::raw("200 OK\r\nContent-Disposition: attachment", "a file"),
            "/thanks" => page("<title>thanks</title>"),
            _ => page(
                "<title>start</title><script>
                    setTimeout(() => { location.href = '/file' }, 20);
                    setTimeout(() => { location.href = '/thanks' }, 500);
                </script>",
            ),
        }
    });
    let wait = SpaWaitOptions {
        wait_for_function: Some("document.title === 'thanks'".into()),
        ..Default::default()
    };
    let mut page = open(&server, "/").await;
    assert_eq!(page.evaluate("document.title").unwrap(), "thanks");
    let mut page = open_and_wait(&server, &wait).await;
    assert_eq!(page.evaluate("location.pathname").unwrap(), "/thanks");
}

/// Many pages wait for a cookie that tells that the file is on its way.
#[tokio::test]
async fn a_page_that_stays_sees_the_cookies_of_the_answer() {
    let server = common::serve_raw(|path| match path {
        "/file" => common::raw(
            "200 OK\r\nContent-Disposition: attachment\r\nSet-Cookie: begun=yes; path=/",
            "a file",
        ),
        _ => common::raw(
            "200 OK\r\nContent-Type: text/html",
            "<script>
                setTimeout(() => { location.href = '/file' }, 20);
                setInterval(() => {
                    if (document.cookie.includes('begun=yes')) document.title = 'begun';
                }, 50);
            </script>",
        ),
    });
    let wait = SpaWaitOptions {
        wait_for_function: Some("document.title === 'begun'".into()),
        ..Default::default()
    };
    open_and_wait(&server, &wait).await;
}

/// An application may begin when everything is there, and a part of its page may
/// never come.
#[tokio::test]
async fn an_application_begins_early_enough_to_be_the_page() {
    let server = common::serve(|path| match path {
        "/data" => "the content".into(),
        "/never.js" => {
            std::thread::sleep(Duration::from_secs(20));
            String::new()
        }
        _ => "<!DOCTYPE html><body><script>
                const script = document.createElement('script');
                document.head.append(Object.assign(script, { src: '/never.js' }));
                addEventListener('load', async () => {
                    const title = document.createElement('h1');
                    title.textContent = await (await fetch('/data')).text();
                    document.body.append(title);
                });
            </script>"
            .into(),
    });
    let wait = SpaWaitOptions {
        wait_for_selector: Some("h1".into()),
        ..Default::default()
    };
    for wait in [None, Some(&wait)] {
        let mut page = open_within(Duration::from_secs(4), &server, wait).await;
        let content = page.evaluate("document.querySelector('h1')?.textContent");
        assert_eq!(content.unwrap(), "the content", "{wait:?}");
    }
}

/// An address may mean an application, or nothing at all.
#[tokio::test]
async fn a_page_that_leads_to_no_document_stays() {
    let server = common::serve(|path| match path.split_once("?to=") {
        Some((_, address)) => format!(
            "<!DOCTYPE html><p></p><script>
                const script = document.createElement('script');
                document.head.append(Object.assign(script, {{ src: '/slow.js' }}));
                location.href = '{address}';
            </script>"
        ),
        _ => {
            std::thread::sleep(Duration::from_millis(600));
            "document.querySelector('p').textContent = 'content'".into()
        }
    });
    for address in [
        "javascript:void(0)",
        "mailto:a@example.com",
        "an-app://open",
    ] {
        let mut page = open(&server, &format!("/?to={address}")).await;
        let now = page.evaluate("document.querySelector('p').textContent + document.readyState");
        assert_eq!(now.unwrap(), "contentcomplete", "{address}");
    }
}

/// Nobody follows a page for ever. The last one is loaded as well, and does not wait
/// for what it has still asked for.
#[tokio::test]
async fn the_last_page_is_loaded_if_it_leads_elsewhere() {
    let server = common::serve(|path| {
        match path {
        "/late.js" => {
            std::thread::sleep(Duration::from_secs(20));
            String::new()
        }
        _ => "<script>
                document.head.append(Object.assign(document.createElement('script'), { src: '/late.js' }));
                location.search += 1;
            </script>"
            .into(),
    }
    });
    let mut page = open(&server, "/").await;
    let now = page.evaluate("location.search + document.readyState");
    assert_eq!(now.unwrap(), "?11complete");
    assert_eq!(page.event_loop().runtime_mut().pending_scripts(), 0);
    let started = Instant::now();
    let limit = Duration::from_secs(10);
    page.event_loop().run_until_idle(limit).await.unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
}

/// A tab goes on with its page after it has met a condition, but not for ever.
#[tokio::test]
async fn a_tab_is_loaded_some_time_after_a_condition_is_met() {
    let server = common::serve(|path| match path {
        "/" => "<p>content</p><script>
                window.asked = 0;
                (function next() {
                    const script = document.createElement('script');
                    script.onload = next;
                    script.src = `/${++asked}.js`;
                    document.head.append(script);
                })();
            </script>"
            .into(),
        _ => {
            std::thread::sleep(Duration::from_millis(50));
            String::new()
        }
    });
    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let host = hosts.get_instance(&info.instance_id).await.unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    let tab = host.get_tab(&tab.tab_id).unwrap();
    let wait = SpaWaitOptions {
        wait_for_selector: Some("p".into()),
        ..Default::default()
    };
    let options = NavigateOptions {
        timeout: Some(Duration::from_secs(4)),
        wait: Some(wait),
        ..Default::default()
    };
    tab.navigate_with_options(&server, options).await.unwrap();
    let state = "document.readyState";
    assert_eq!(tab.evaluate(state).await.unwrap(), "interactive");
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(tab.evaluate(state).await.unwrap(), "complete");
    let asked = tab.evaluate("asked").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(tab.evaluate("asked").await.unwrap(), asked);
}

/// Nobody can go back to where the page was before it was there.
#[tokio::test]
async fn fragments_of_a_loading_page_replace_each_other() {
    let server = common::serve(|_| {
        "<!DOCTYPE html><script>
            const start = history.length;
            const seen = [];
            const at = () => seen.push(location.search + location.hash + (history.length - start));
            location.hash = 'a'; at();
            history.pushState(null, '', '?b'); at();
            addEventListener('DOMContentLoaded', () => { location.hash = 'c'; at(); });
            addEventListener('load', () => {
                location.hash = 'd'; at();
                setTimeout(() => {
                    location.hash = 'e'; at();
                    location.assign('#f'); at();
                    location.replace('#g'); at();
                }, 0);
            });
        </script>"
            .into()
    });
    let mut page = open(&server, "/").await;
    assert_eq!(
        page.evaluate("seen.join(' ')").unwrap(),
        "#a0 ?b1 ?b#c1 ?b#d1 ?b#e2 ?b#f3 ?b#g3"
    );
}
