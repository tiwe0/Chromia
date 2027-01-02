//! What an `EventSource` asks for and hears. As in Chrome 159, if nothing else is said.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;
use serde_json::{Value, json};

const LIMIT: Option<Duration> = Some(Duration::from_secs(10));

/// Keeps what the source of `url` says in `heard`, until it is closed.
const LISTEN: &str = "
    var heard = [];
    var listen = (url) => {
        const source = new EventSource(url);
        const note = (event) => heard.push(
            [event.type, source.readyState, event.data, event.lastEventId, event.isTrusted],
        );
        for (const type of ['open', 'message', 'news', 'error']) {
            source.addEventListener(type, note);
        }
        return source;
    };
    var until = async (count) => {
        while (heard.length < count) await new Promise((done) => setTimeout(done, 5));
        return heard.splice(0);
    };";

/// A request for the stream at a path: what it says, and what answers it.
struct Asked {
    path: String,
    headers: Vec<String>,
    stream: TcpStream,
}

impl Asked {
    fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        headers.find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
    }

    fn say(&mut self, text: impl AsRef<[u8]>) {
        self.stream.write_all(text.as_ref()).unwrap();
    }

    /// Whether the browser hangs up before long.
    fn is_left(&mut self) -> bool {
        let limit = Some(Duration::from_secs(5));
        self.stream.set_read_timeout(limit).unwrap();
        matches!(self.stream.read(&mut [0]), Ok(0) | Err(_))
    }
}

/// A server with the page `page` at `/`. All other requests are answered by the test.
fn serve(page: &'static str) -> (String, Receiver<Asked>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let (tell, asked) = channel();
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let mut lines = lines.map_while(Result::ok);
            let first = lines.next().unwrap_or_default();
            let headers = lines.take_while(|line| !line.is_empty()).collect();
            let path = first.split(' ').nth(1).unwrap_or_default().to_string();
            if path == "/" {
                let _ = stream.write_all(page.as_bytes());
            } else {
                let asked = Asked {
                    path,
                    headers,
                    stream,
                };
                let _ = tell.send(asked);
            }
        }
    });
    (address, asked)
}

const PAGE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\n\r\n\
                    <!DOCTYPE html><p>a\n";

const STREAM: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";

async fn open(address: &str) -> Page {
    let page = Page::navigate(address, chrome_160_macos(), 3).await;
    let mut page = page.unwrap();
    page.evaluate(LISTEN).unwrap();
    page
}

async fn ask(page: &mut Page, script: &str) -> Value {
    let answer = page.evaluate_json_with_options(script, true, LIMIT).await;
    answer.unwrap()
}

/// The next request, while the page goes on.
async fn next(page: &mut Page, asked: &Receiver<Asked>) -> Asked {
    for _ in 0..500 {
        if let Ok(asked) = asked.try_recv() {
            return asked;
        }
        page.event_loop().run_for(Duration::from_millis(10)).await;
    }
    panic!("nobody has asked");
}

#[tokio::test]
async fn events_come_while_the_stream_goes_on() {
    let (address, asked) = serve(PAGE);
    let mut page = open(&address).await;
    page.evaluate("var source = listen('/stream#part'); null")
        .unwrap();
    let mut stream = next(&mut page, &asked).await;
    assert_eq!(stream.path, "/stream");
    assert_eq!(stream.header("Accept"), Some("text/event-stream"));
    assert_eq!(stream.header("Cache-Control"), Some("no-cache"));
    assert_eq!(stream.header("Last-Event-Id"), None);
    let state = ask(&mut page, "[source.readyState, heard, source.url]").await;
    assert_eq!(state, json!([0, [], format!("{address}/stream#part")]));

    stream.say(STREAM);
    let heard = ask(&mut page, "until(1)").await;
    assert_eq!(heard, json!([["open", 1, null, null, true]]));

    stream.say("data: one\n\nevent: news\nid: 2\ndata: tw");
    let heard = ask(&mut page, "until(1)").await;
    assert_eq!(heard, json!([["message", 1, "one", "", true]]));

    stream.say("o\n\n");
    let heard = ask(&mut page, "until(1)").await;
    assert_eq!(heard, json!([["news", 1, "two", "2", true]]));

    let state = ask(&mut page, "source.close(), source.readyState").await;
    assert_eq!(state, json!(2));
    page.event_loop().run_for(Duration::from_millis(20)).await;
    assert!(stream.is_left());
}

#[tokio::test]
async fn compressed_streams_are_read_as_they_come() {
    /// A block of a `gzip` stream that is not compressed.
    fn block(text: &str) -> Vec<u8> {
        let len = (text.len() as u16).to_le_bytes();
        let inverted = (!(text.len() as u16)).to_le_bytes();
        [&[0], &len[..], &inverted, text.as_bytes()].concat()
    }
    let (address, asked) = serve(PAGE);
    let mut page = open(&address).await;
    page.evaluate("listen('/stream'); null").unwrap();
    let mut stream = next(&mut page, &asked).await;
    stream.say(STREAM.replace("\r\n\r\n", "\r\nContent-Encoding: gzip\r\n\r\n"));
    stream.say([0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]);
    for text in ["one", "two"] {
        stream.say(block(&format!("data: {text}\n\n")));
        let wait =
            "until(1).then((heard) => heard.at(-1)[2] ?? until(1).then((heard) => heard[0][2]))";
        assert_eq!(ask(&mut page, wait).await, json!(text));
    }
}

#[tokio::test]
async fn a_stream_that_ends_begins_again_where_it_was() {
    let (address, asked) = serve(PAGE);
    let mut page = open(&address).await;
    page.evaluate("var source = listen('/stream'); null")
        .unwrap();
    let mut stream = next(&mut page, &asked).await;
    stream.say(format!(
        "{STREAM}retry: 20\nid: zwölf\ndata: a\n\nid: 13\ndata: never"
    ));
    drop(stream);
    let heard = ask(&mut page, "until(3)").await;
    let first = json!([
        ["open", 1, null, null, true],
        ["message", 1, "a", "zwölf", true],
        ["error", 0, null, null, true],
    ]);
    assert_eq!(heard, first);

    let mut stream = next(&mut page, &asked).await;
    assert_eq!(stream.header("Last-Event-Id"), Some("zwölf"));
    stream.say(format!("{STREAM}data: b\n\n"));
    let heard = ask(&mut page, "until(2)").await;
    assert_eq!(heard[1], json!(["message", 1, "b", "zwölf", true]));

    // Nobody hears of a stream that is closed, and it does not begin again.
    page.evaluate("source.close()").unwrap();
    drop(stream);
    page.event_loop().run_for(Duration::from_millis(100)).await;
    assert!(asked.try_recv().is_err());
    assert_eq!(ask(&mut page, "heard").await, json!([]));
}

#[tokio::test]
async fn other_answers_are_no_streams() {
    let (address, asked) = serve(PAGE);
    let mut page = open(&address).await;
    let answers = [
        ("404 Not Found", "text/event-stream"),
        ("201 Created", "text/event-stream"),
        ("200 OK", "text/html"),
        ("200 OK", "text/event-streams"),
        ("200 OK", "text/event-stream; charset=latin1"),
        ("200 OK", "text/event-stream; charset=utf8"),
    ];
    for (status, kind) in answers {
        page.evaluate("var source = listen('/stream'); null")
            .unwrap();
        let mut stream = next(&mut page, &asked).await;
        let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n\r\n");
        stream.say(format!("{head}retry: 1\ndata: a\n\n"));
        let heard = ask(&mut page, "until(1)").await;
        assert_eq!(
            heard,
            json!([["error", 2, null, null, true]]),
            "{status} {kind}"
        );
        assert!(stream.is_left(), "{status} {kind}");
    }
    let streams = [
        "TEXT/Event-Stream",
        "text/event-stream;charset=UTF-8",
        "text/event-stream; charset=\"utf-8\"",
        "text/event-stream; charset=",
    ];
    for kind in streams {
        page.evaluate("var source = listen('/stream'); null")
            .unwrap();
        let mut stream = next(&mut page, &asked).await;
        stream.say(format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n\r\n"));
        let heard = ask(&mut page, "until(1)").await;
        assert_eq!(heard, json!([["open", 1, null, null, true]]), "{kind}");
        page.evaluate("source.close()").unwrap();
    }
    page.event_loop().run_for(Duration::from_millis(50)).await;
    assert!(asked.try_recv().is_err(), "none begins again");
}

#[tokio::test]
async fn the_policy_of_the_page_counts() {
    let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\n\
                Content-Security-Policy: connect-src 'none'\r\n\r\n<!DOCTYPE html><p>a\n";
    let (address, asked) = serve(page);
    let mut page = open(&address).await;
    let heard = ask(
        &mut page,
        "document.addEventListener('securitypolicyviolation', (event) => {
             heard.push([event.type, event.violatedDirective, event.target === document]);
         });
         listen('/stream').readyState === 0 && until(2)",
    );
    let expected = json!([
        ["securitypolicyviolation", "connect-src", true],
        ["error", 2, null, null, true],
    ]);
    assert_eq!(heard.await, expected);
    assert!(asked.try_recv().is_err());
}

/// Some begin and end at addresses that hold their contents.
#[tokio::test]
async fn streams_need_no_server() {
    let (address, _asked) = serve(PAGE);
    let mut page = open(&address).await;
    let heard = ask(
        &mut page,
        "var origins = [];
         var source = listen('data:text/event-stream,data: a%0A%0Adata: b%0A%0A');
         source.onmessage = (event) => origins.push(event.origin);
         until(4).then((heard) => { source.close(); return [heard, origins]; })",
    );
    let expected = json!([
        [
            ["open", 1, null, null, true],
            ["message", 1, "a", "", true],
            ["message", 1, "b", "", true],
            ["error", 0, null, null, true],
        ],
        ["null", "null"],
    ]);
    assert_eq!(heard.await, expected);
}
