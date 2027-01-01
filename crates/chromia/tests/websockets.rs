//! What pages hear of the end of their WebSockets. The server is written by
//! hand, because it has to do what a library would not.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;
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
    stream.write_all(first).unwrap();

    // The only frame of the page: its type, its length, a mask and the content.
    let mut head = [0; 6];
    from_page.read_exact(&mut head).unwrap();
    assert_eq!(head[0], 0x88, "the page closes the connection");
    let mut content = vec![0; usize::from(head[1] & 0x7f)];
    from_page.read_exact(&mut content).unwrap();
    for (byte, mask) in content.iter_mut().zip(head[2..].iter().cycle()) {
        *byte ^= mask;
    }
    closed.send(content).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    // The page may have hung up already.
    let _ = stream.write_all(last);
}

/// Everything that a page hears from a socket with which it does `what`,
/// separated by commas.
async fn events(address: &str, what: &str) -> String {
    let mut page = Page::from_html("", Some(chrome_160_macos())).await.unwrap();
    let script = format!(
        "new Promise((done) => {{
            const heard = [];
            const socket = new WebSocket('{address}');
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
