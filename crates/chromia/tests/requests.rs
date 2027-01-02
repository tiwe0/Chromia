//! The requests of scripts: when they go out, what comes back, and that they end
//! with whoever asked.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;
use serde_json::{Value, json};

const LIMIT: Option<Duration> = Some(Duration::from_secs(10));

async fn open(address: &str) -> Page {
    let page = Page::navigate(address, chrome_160_macos(), 3).await;
    page.unwrap()
}

async fn ask(page: &mut Page, script: &str) -> Value {
    let answer = page.evaluate_json_with_options(script, true, LIMIT).await;
    answer.unwrap()
}

/// A server that never answers what is asked for below `/hang`. It tells the path of
/// each such request when the browser has hung up.
fn serve_hanging() -> (String, Receiver<String>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let (tell, ended) = channel();
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let (mut stream, tell) = (stream.unwrap(), tell.clone());
            std::thread::spawn(move || {
                let mut request = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                request.read_line(&mut line).unwrap();
                let path = line.split(' ').nth(1).unwrap_or_default().to_string();
                if path.starts_with("/hang") {
                    let _ = request.read_to_end(&mut Vec::new());
                    let _ = tell.send(path);
                } else {
                    let page = "<!DOCTYPE html><p>page";
                    let page = common::raw("200 OK\r\nContent-Type: text/html", page);
                    let _ = stream.write_all(page.as_bytes());
                }
            });
        }
    });
    (address, ended)
}

/// What the server has heard the end of by now, once there are `count`.
async fn wait_for(ended: &Receiver<String>, count: usize) -> Vec<String> {
    let late = Instant::now() + Duration::from_secs(3);
    let mut paths = Vec::new();
    while paths.len() < count && Instant::now() < late {
        tokio::time::sleep(Duration::from_millis(10)).await;
        paths.extend(ended.try_iter());
    }
    paths.sort();
    paths
}

#[tokio::test]
async fn what_a_script_gives_up_ends() {
    let (address, ended) = serve_hanging();
    let mut page = open(&address).await;
    let outcomes = ask(
        &mut page,
        "(async () => {
            const outcomes = {};
            const giveUp = new AbortController();
            const gone = fetch('/hang/fetch', { signal: giveUp.signal });
            const xhr = (name, timeout) => new Promise((resolve) => {
                const request = new XMLHttpRequest();
                request.open('GET', '/hang/' + name);
                request.timeout = timeout;
                request.onloadend = (event) => resolve(request);
                for (const type of ['abort', 'timeout', 'error', 'load']) {
                    request.addEventListener(type, () => { outcomes[name] = type; });
                }
                request.send();
                if (timeout === 0) setTimeout(() => request.abort(), 50);
            });
            setTimeout(() => giveUp.abort(), 50);
            await Promise.all([
                gone.catch((error) => { outcomes.fetch = error.name; }),
                xhr('aborted', 0),
                xhr('late', 60),
            ]);
            return outcomes;
        })()",
    );
    let expected = json!({ "fetch": "AbortError", "aborted": "abort", "late": "timeout" });
    assert_eq!(outcomes.await, expected);
    let paths = wait_for(&ended, 3).await;
    assert_eq!(paths, ["/hang/aborted", "/hang/fetch", "/hang/late"]);
}

const ASKS: &str = "
    fetch('/hang/fetch');
    var request = new XMLHttpRequest();
    request.open('GET', '/hang/xhr');
    request.send();
    new Image().src = '/hang/image';
    import('/hang/module');
    null";

#[tokio::test]
async fn requests_end_with_their_page() {
    let (address, ended) = serve_hanging();
    let all = ["/hang/fetch", "/hang/image", "/hang/module", "/hang/xhr"];

    let mut page = open(&address).await;
    page.evaluate(ASKS).unwrap();
    page.event_loop().run_for(Duration::from_millis(50)).await;
    page.navigate_warm(&address).await.unwrap();
    let ended_by_next = wait_for(&ended, 4).await;
    assert_eq!(ended_by_next, all, "the next one in its runtime");

    page.evaluate(ASKS).unwrap();
    page.event_loop().run_for(Duration::from_millis(50)).await;
    drop(page);
    assert_eq!(wait_for(&ended, 4).await, all, "none");
}

/// A page whose runtime goes on must not wait for what the one before has left.
#[tokio::test]
async fn the_next_page_does_not_wait_for_them() {
    let (address, _ended) = serve_hanging();
    let mut page = open(&address).await;
    page.evaluate(ASKS).unwrap();
    page.event_loop().run_for(Duration::from_millis(50)).await;
    for _ in 0..3 {
        let started = Instant::now();
        page.navigate_warm(&address).await.unwrap();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(1), "{took:?}");
    }
}

/// Nothing keeps a page alive that is gone before its event loop has run.
#[test]
fn nothing_is_left_of_requests_without_a_runtime() {
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (address, ended) = serve_hanging();
    let mut page = tokio.block_on(open(&address));
    page.evaluate(ASKS).unwrap();
    drop(page);
    drop(tokio);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(ended.try_iter().count(), 0, "they were never sent");
}

/// All the values that a byte can have, and an image of 3 by 2 pixels.
fn bytes_of(path: &str) -> Option<(&'static str, Vec<u8>)> {
    match path {
        "/bytes" => Some(("application/octet-stream", (0..=255).collect())),
        "/image.png" => {
            let mut file = Vec::new();
            let image = image::RgbImage::new(3, 2);
            let format = image::ImageFormat::Png;
            image
                .write_to(&mut std::io::Cursor::new(&mut file), format)
                .unwrap();
            Some(("image/png", file))
        }
        _ => None,
    }
}

fn serve_bytes() -> String {
    common::serve_bytes(|path| match bytes_of(path) {
        Some((kind, bytes)) => {
            let head = format!("200 OK\r\nContent-Type: {kind}");
            common::raw_bytes(&head, &bytes)
        }
        None => common::raw("200 OK\r\nContent-Type: text/html", "<p>page").into(),
    })
}

#[tokio::test]
async fn binary_answers_arrive_as_they_were_sent() {
    let mut page = open(&serve_bytes()).await;
    let seen = ask(
        &mut page,
        "(async () => {
            const numbers = (buffer) => [...new Uint8Array(buffer)];
            const blob = URL.createObjectURL(await (await fetch('/bytes')).blob());
            const data = 'data:,' + [...Array(256).keys()]
                .map((byte) => '%' + byte.toString(16).padStart(2, '0')).join('');
            const seen = {};
            for (const [name, address] of Object.entries({ http: '/bytes', blob, data })) {
                seen['fetch ' + name] = numbers(await (await fetch(address)).arrayBuffer());
                seen['xhr ' + name] = await new Promise((resolve) => {
                    const request = new XMLHttpRequest();
                    request.open('GET', address);
                    request.responseType = 'arraybuffer';
                    request.onload = () => resolve(numbers(request.response));
                    request.onerror = () => resolve('error');
                    request.send();
                });
            }
            return seen;
        })()",
    );
    let all: Vec<u32> = (0..=255).collect();
    let seen = seen.await;
    let seen = seen.as_object().unwrap();
    assert_eq!(seen.len(), 6);
    for (way, bytes) in seen {
        assert_eq!(*bytes, json!(all), "{way}");
    }
}

#[tokio::test]
async fn images_have_the_size_of_their_files() {
    let mut page = open(&serve_bytes()).await;
    let seen = ask(
        &mut page,
        "(async () => {
            const blob = URL.createObjectURL(await (await fetch('/image.png')).blob());
            const svg = \"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'\"
                + \" width='20' height='10'/>\";
            const seen = [];
            for (const address of ['/image.png', blob, svg, '/bytes', '/', 'data:image/png,x']) {
                seen.push(await new Promise((resolve) => {
                    const image = new Image();
                    image.onload = () => resolve([image.naturalWidth, image.naturalHeight]);
                    image.onerror = () => resolve('error');
                    image.src = address;
                }));
            }
            return seen;
        })()",
    );
    let expected = json!([[3, 2], [3, 2], [20, 10], "error", "error", "error"]);
    assert_eq!(seen.await, expected);
}

/// The answer may be there as soon as the script that asks has ended.
#[tokio::test]
async fn requests_go_out_while_their_script_runs() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let (tell, arrivals) = channel();
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
            tell.send(now.as_millis() as u64).unwrap();
            let mut stream = stream.unwrap();
            let mut request = BufReader::new(&stream).lines().map_while(Result::ok);
            request.find(|line| line.is_empty());
            let _ = stream.write_all(common::raw("200 OK", "<p>page").as_bytes());
        }
    });
    let mut page = open(&address).await;
    arrivals.recv().unwrap();
    let ended = ask(
        &mut page,
        "fetch('/');
         const ended = Date.now() + 300;
         while (Date.now() < ended);
         ended",
    );
    let ended = ended.await.as_u64().unwrap();
    let arrived = arrivals.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(arrived < ended, "{} ms late", arrived - ended);
}

/// Applications compare the message with the one that they know from browsers.
#[tokio::test]
async fn requests_fail_as_in_a_browser() {
    let server = common::serve(|_| {
        "<!DOCTYPE html>
         <meta http-equiv=Content-Security-Policy content=\"connect-src 'self'; img-src 'none'\">
         <p>page"
            .into()
    });
    let mut page = open(&server).await;
    let seen = ask(
        &mut page,
        "(async () => {
            const seen = {};
            const addresses = {
                refused: 'https://elsewhere.example/',
                data: 'data:,x',
                blob: 'blob:' + location.origin + '/nothing',
                other: 'ftp://elsewhere.example/',
            };
            for (const [name, address] of Object.entries(addresses)) {
                seen[name] = await fetch(address).then(() => 'answer', String);
            }
            seen.image = await new Promise((resolve) => {
                const image = new Image();
                image.onload = image.onerror = (event) => resolve(event.type);
                image.src = 'data:image/svg+xml,<svg/>';
            });
            return seen;
        })()",
    );
    let failed = "TypeError: Failed to fetch";
    let expected = json!({
        "refused": failed, "data": failed, "blob": failed, "other": failed, "image": "error",
    });
    assert_eq!(seen.await, expected);
}
