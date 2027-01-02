//! Whatever a page asks for goes through its own HTTP client, with its cookies and
//! its proxy, also if other pages live on the same thread.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chromia::Page;
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_macos;
use url::Url;

/// Which cookies have come for each path.
type Cookies = Arc<Mutex<BTreeMap<String, String>>>;

fn serve() -> (String, Cookies) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let cookies = Cookies::default();
    let seen = Arc::clone(&cookies);
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let (mut stream, seen) = (stream.unwrap(), Arc::clone(&seen));
            std::thread::spawn(move || {
                let lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let mut lines = lines.map_while(Result::ok);
                let first = lines.next().unwrap_or_default();
                let headers = lines.take_while(|line| !line.is_empty());
                let cookies =
                    headers.filter_map(|line| Some(line.strip_prefix("Cookie: ")?.into()));
                let cookies = cookies.collect::<Vec<String>>().join("; ");
                let path = first.split(' ').nth(1).unwrap_or_default();
                seen.lock().unwrap().insert(path.to_string(), cookies);

                let (kind, body) = match path.rsplit('.').next() {
                    Some("js") => ("text/javascript", "self.postMessage && fetch('/in-worker')"),
                    Some("mjs") => ("text/javascript", "export default 1"),
                    Some("css") => ("text/css", "p {}"),
                    Some("stream") => ("text/event-stream", "data: a\n\n"),
                    _ => ("text/html", "<!DOCTYPE html><p>page"),
                };
                let length = body.len();
                let head = format!("Content-Type: {kind}\r\nContent-Length: {length}");
                let _ = write!(stream, "HTTP/1.1 200 OK\r\n{head}\r\n\r\n{body}");
            });
        }
    });
    (address, cookies)
}

/// A client whose cookies say `name`.
fn named(client: HttpClient, name: &str, address: &str) -> HttpClient {
    let address = Url::parse(address).unwrap();
    client.set_cookie_str_sync(&address, &format!("who={name}; Path=/"));
    client
}

fn new_client(name: &str, address: &str) -> HttpClient {
    let client = HttpClient::new_isolated(&chrome_160_macos(), None);
    named(client.unwrap(), name, address)
}

async fn open(client: HttpClient, address: &str) -> Page {
    let profile = chrome_160_macos();
    let page = Page::navigate_with_client(address, profile, client, 1).await;
    page.unwrap()
}

/// Ask for something in every way there is, and see with whose cookies.
async fn who_asks(page: &mut Page, seen: &Cookies) -> BTreeMap<String, String> {
    seen.lock().unwrap().clear();
    let ask = "(async () => {
        const add = (name, attributes) => new Promise((done) => {
            const element = Object.assign(document.createElement(name), attributes);
            element.onload = element.onerror = done;
            document.head.append(element);
        });
        const open = (path, isAsync) => {
            const request = new XMLHttpRequest();
            request.open('GET', path, isAsync);
            request.send();
            return new Promise((done) => { request.onloadend = done; if (!isAsync) done(); });
        };
        const source = new EventSource('/events.stream');
        const worker = new Worker('/worker.js');
        navigator.sendBeacon('/beacon');
        await Promise.all([
            fetch('/fetch'),
            open('/xhr', true),
            open('/blocking', false),
            add('script', { src: '/script.js' }),
            add('link', { rel: 'stylesheet', href: '/style.css' }),
            new Promise((done) => {
                const image = new Image();
                image.onload = image.onerror = done;
                image.src = '/image';
            }),
            import('/module.mjs'),
            new Promise((done) => { source.onmessage = done; }),
        ]);
        source.close();
        return document.cookie;
    })()";
    let limit = Duration::from_secs(10);
    let cookies = page.evaluate_with_options(ask, true, limit).await.unwrap();
    for _ in 0..200 {
        if seen.lock().unwrap().contains_key("/in-worker") {
            break;
        }
        page.event_loop().run_for(Duration::from_millis(10)).await;
    }
    let mut all = seen.lock().unwrap().clone();
    all.insert("document.cookie".into(), cookies);
    all
}

fn all_by(name: &str) -> BTreeMap<String, String> {
    let ways = [
        "/beacon",
        "/blocking",
        "/events.stream",
        "/fetch",
        "/image",
        "/in-worker",
        "/module.mjs",
        "/script.js",
        "/style.css",
        "/worker.js",
        "/xhr",
        "document.cookie",
    ];
    ways.map(|way| (way.into(), format!("who={name}"))).into()
}

#[tokio::test]
async fn a_page_keeps_its_client() {
    let (address, seen) = serve();
    let mut page = open(new_client("first", &address), &address).await;
    drop(open(new_client("second", &address), &address).await);
    assert_eq!(who_asks(&mut page, &seen).await, all_by("first"));
}

/// The next document in the runtime of a page has the client of all such pages.
#[tokio::test]
async fn a_page_that_is_used_again_asks_as_the_next_one() {
    let (address, seen) = serve();
    let mut page = open(new_client("first", &address), &address).await;
    let shared = HttpClient::shared(&chrome_160_macos()).unwrap();
    named(shared, "shared", &address);
    page.navigate_warm(&address).await.unwrap();
    assert_eq!(who_asks(&mut page, &seen).await, all_by("shared"));
}
