//! What several tests need.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

/// Serve HTML from this machine until the process ends. `answer` gets the path
/// with its query, like `/shop?page=2`, and may take its time. Returns the
/// address without a path.
pub fn serve(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let answer = Arc::new(answer);
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let answer = Arc::clone(&answer);
            std::thread::spawn(move || reply(stream.unwrap(), |path| answer(path)));
        }
    });
    address
}

fn reply(mut stream: TcpStream, answer: impl Fn(&str) -> String) {
    let mut request = BufReader::new(&stream).lines().map_while(Result::ok);
    let first = request.next().unwrap_or_default();
    request.find(|line| line.is_empty());
    let body = answer(first.split(' ').nth(1).unwrap_or_default());
    // The browser may not want it any more.
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
}
