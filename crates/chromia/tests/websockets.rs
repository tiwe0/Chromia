//! What pages and servers hear of each other through WebSockets, and how that
//! ends. The server is written by hand, because it has to do what a library would
//! not.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chromia::host::{CreateInstanceRequest, CreateTabRequest, InstanceManager};
use chromia::stealth::presets::chrome_160_macos;
use chromia::{Page, WaitForOptions};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

/// A server for one connection. It sends `first` at once, and `last` 200 ms after
/// the page has closed the connection. Returns its address and what the page
/// sends to close: two bytes with the code, and the reason.
fn serve(first: &'static [u8], last: &'static [u8]) -> (String, Receiver<Vec<u8>>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ws://{}", server.local_addr().unwrap());
    let (sender, receiver) = channel();
    std::thread::spawn(move || talk(server.accept().unwrap().0, first, last, &sender));
    (address, receiver)
}

fn talk(mut stream: TcpStream, first: &[u8], last: &[u8], closed: &Sender<Vec<u8>>) {
    let mut from_page = greet(&mut stream);
    stream.write_all(first).unwrap();
    closed.send(read_close(&mut from_page)).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    // The page may have hung up already.
    let _ = stream.write_all(last);
}

/// A server for one connection on which it says something every 20 ms. Returns the
/// same as [`serve`].
fn chatter() -> (String, Receiver<Vec<u8>>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ws://{}", server.local_addr().unwrap());
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let mut stream = server.accept().unwrap().0;
        let mut from_page = greet(&mut stream);
        std::thread::spawn(move || {
            while stream.write_all(b"\x81\x03hey").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        sender.send(read_close(&mut from_page))
    });
    (address, receiver)
}

/// Accept the connection that a page asks for.
fn greet(stream: &mut TcpStream) -> BufReader<TcpStream> {
    let mut from_page = BufReader::new(stream.try_clone().unwrap());
    let lines = (&mut from_page).lines().map_while(Result::ok);
    let request: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
    let key = request
        .iter()
        .filter_map(|line| line.split_once(": "))
        .find(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-key"))
        .map(|(_, key)| derive_accept_key(key.as_bytes()));
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        key.unwrap()
    )
    .unwrap();
    from_page
}

/// The content of the only frame that the page sends.
fn read_close(from_page: &mut BufReader<TcpStream>) -> Vec<u8> {
    // Its type, its length, and a mask.
    let mut head = [0; 6];
    from_page.read_exact(&mut head).unwrap();
    assert_eq!(head[0], 0x88, "the page closes the connection");
    let mut content = vec![0; usize::from(head[1] & 0x7f)];
    from_page.read_exact(&mut content).unwrap();
    for (byte, mask) in content.iter_mut().zip(head[2..].iter().cycle()) {
        *byte ^= mask;
    }
    content
}

/// Everything that a page hears from a socket with which it does `what`,
/// separated by commas. All events come from the browser itself.
async fn events(address: &str, what: &str) -> String {
    let mut page = Page::from_html("", Some(chrome_160_macos())).await.unwrap();
    let script = format!(
        "new Promise((done) => {{
            const heard = [];
            const socket = new WebSocket('{address}');
            for (const type of ['open', 'message', 'error', 'close']) {{
                socket.addEventListener(type, ({{ isTrusted }}) => isTrusted || heard.push('untrusted'));
            }}
            socket.onopen = () => heard.push('open');
            socket.onmessage = ({{ data }}) => heard.push(data);
            socket.onerror = () => heard.push('error');
            socket.onclose = ({{ code, reason, wasClean }}) => {{
                heard.push(`${{code}} '${{reason}}' ${{wasClean}}`, socket.readyState);
                done(heard.join());
            }};
            {what}
            heard.push(socket.readyState);
        }})"
    );
    let result = page.evaluate_with_options(&script, true, Duration::from_secs(10));
    result.await.unwrap()
}

/// A page that closes a socket still hears what the server answers, but gets no
/// more messages.
#[tokio::test]
async fn a_socket_is_closed_when_the_server_has_answered() {
    let (address, closed) = serve(b"", b"\x81\x04late\x88\x08\x11\x5ctheirs");
    let close = "socket.addEventListener('open', () => socket.close(3000, 'mine'));";
    assert_eq!(events(&address, close).await, "0,open,4444 'theirs' true,3");
    assert_eq!(closed.recv().unwrap(), b"\x0b\xb8mine");
}

#[tokio::test]
async fn a_socket_can_be_closed_without_a_code() {
    let (address, closed) = serve(b"", b"\x88\x00");
    let close = "socket.addEventListener('open', () => socket.close());";
    assert_eq!(events(&address, close).await, "0,open,1005 '' true,3");
    assert_eq!(closed.recv().unwrap(), b"");
}

#[tokio::test]
async fn a_server_may_hang_up_without_an_answer() {
    let (address, _closed) = serve(b"", b"");
    let close = "socket.addEventListener('open', () => socket.close(1000));";
    assert_eq!(events(&address, close).await, "0,open,1006 '' false,3");
}

#[tokio::test]
async fn a_socket_that_never_opened_ends_with_an_error() {
    let (address, _closed) = serve(b"", b"");
    assert_eq!(
        events(&address, "socket.close();").await,
        "2,error,1006 '' false,3"
    );
}

#[tokio::test]
async fn a_server_that_closes_gets_an_answer() {
    let (address, closed) = serve(b"\x81\x04last\x88\x05\x0f\xa5bye", b"");
    assert_eq!(events(&address, "").await, "0,open,last,4005 'bye' true,3");
    assert_eq!(closed.recv().unwrap(), b"\x0f\xa5bye");
}

/// A server that never stops talking does not keep a page loading, a listener that
/// takes too long does not keep the next messages back, and the connection ends
/// together with the page.
#[tokio::test]
async fn messages_come_as_long_as_the_page_is_there() {
    let (address, closed) = chatter();
    let content = format!(
        "<script>
            let heard = 0;
            const socket = new WebSocket('{address}');
            const listen = () => {{
                heard++;
                if (window.isSlow) for (;;);
            }};
            socket.addEventListener('message', listen);
        </script>"
    );
    let server = common::serve(move |_| content.clone());
    let started = Instant::now();
    let page = Page::navigate(&server, chrome_160_macos(), 1).await;
    assert!(started.elapsed() < Duration::from_secs(3));
    let mut page = page.unwrap();

    let limit = Duration::from_millis(300);
    let never = "window.isSlow = true; new Promise(() => {})";
    let ended = page.evaluate_with_options(never, true, limit).await;
    assert!(ended.is_err());
    page.evaluate("window.isSlow = false; heard = 0").unwrap();
    let more = "new Promise((done) => socket.addEventListener('message', () => {
        if (heard > 20) done('more');
    }))";
    let more = page.evaluate_with_options(more, true, Duration::from_secs(5));
    assert_eq!(more.await.unwrap(), "more");

    drop(page);
    let code = tokio::task::spawn_blocking(move || closed.recv_timeout(Duration::from_secs(5)));
    assert_eq!(code.await.unwrap().unwrap(), 1001_u16.to_be_bytes());
}

/// Nothing runs in a tab that is closed, but it still says goodbye.
#[tokio::test]
async fn servers_hear_that_a_tab_is_closed() {
    let (of_page, page_closed) = chatter();
    let (of_worker, worker_closed) = chatter();
    let content = format!(
        "<script>
            const code = `new WebSocket('{of_worker}').onmessage = () => postMessage(0)`;
            const worker = new Worker(URL.createObjectURL(new Blob([code])));
            const first = (target) => new Promise((done) => {{ target.onmessage = done; }});
            const both = [first(new WebSocket('{of_page}')), first(worker)];
            Promise.all(both).then(() => {{ document.title = 'both'; }});
        </script>"
    );
    let server = common::serve(move |_| content.clone());

    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let host = hosts.get_instance(&info.instance_id).await.unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    host.tab_navigate(&tab.tab_id, &server, 1).await.unwrap();
    let wait = WaitForOptions {
        function: Some("document.title === 'both'".into()),
        timeout_ms: Some(5_000),
        ..Default::default()
    };
    let met = host.tab_wait_for(&tab.tab_id, wait).await;
    assert!(met.unwrap().matched);

    host.close_tab(&tab.tab_id).await.unwrap();
    for closed in [page_closed, worker_closed] {
        let code = tokio::task::spawn_blocking(move || closed.recv_timeout(Duration::from_secs(5)));
        assert_eq!(code.await.unwrap().unwrap(), 1001_u16.to_be_bytes());
    }
}

/// A page stands still until its host wants something from it. What a server sends
/// meanwhile must not fill the memory.
#[tokio::test]
async fn a_server_waits_for_a_page_that_stands_still() {
    const MESSAGES: usize = 64;
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ws://{}", server.local_addr().unwrap());
    let sent = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&sent);
    std::thread::spawn(move || {
        let mut stream = server.accept().unwrap().0;
        let mut from_page = greet(&mut stream);
        for _ in 0..MESSAGES {
            stream.write_all(b"\x82\x7f\0\0\0\0\0\x10\0\0").unwrap();
            stream.write_all(&vec![0; 1 << 20]).unwrap();
            count.fetch_add(1, Ordering::Relaxed);
        }
        // Until the page is gone.
        let _ = from_page.read(&mut [0]);
    });

    let mut page = Page::from_html("", Some(chrome_160_macos())).await.unwrap();
    let listen = format!(
        "window.heard = 0;
         const socket = new WebSocket('{address}');
         socket.onmessage = () => {{ heard++; }};
         new Promise((done) => {{ socket.onopen = () => done(); }})"
    );
    let listen = page.evaluate_with_options(&listen, true, Duration::from_secs(5));
    listen.await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let sent = sent.load(Ordering::Relaxed);
    assert!((8..40).contains(&sent), "{sent}");

    let wait = WaitForOptions {
        function: Some(format!("heard === {MESSAGES}")),
        timeout_ms: Some(10_000),
        ..Default::default()
    };
    assert!(page.wait_for(&wait).await.unwrap().matched);
}
