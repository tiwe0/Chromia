//! What several tests need.

#![allow(dead_code, reason = "not every test needs all of this")]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

/// Serve pages, scripts (`*.js`, `*.mjs`), style sheets (`*.css`) and data
/// (`*.json`) from this machine until the process ends. `answer` gets the path
/// with its query, like `/shop?page=2`, and may take its time. Returns the
/// address without a path.
pub fn serve(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    serve_raw(move |path| {
        let file = path.split('?').next().unwrap_or_default();
        let kind = match file.rsplit('.').next() {
            Some("js" | "mjs") => "text/javascript",
            Some("css") => "text/css",
            Some("json") => "application/json",
            _ => "text/html",
        };
        let head = format!("200 OK\r\nContent-Type: {kind}");
        raw(&head, &answer(path))
    })
}

/// An answer with a status and headers of its own, such as
/// `204 No Content\r\nX-Name: value`.
pub fn raw(head: &str, body: &str) -> String {
    format!("{}{body}", head_of(head, body.len()))
}

/// The same as [`raw`], for what is no text.
pub fn raw_bytes(head: &str, body: &[u8]) -> Vec<u8> {
    [head_of(head, body.len()).as_bytes(), body].concat()
}

fn head_of(head: &str, length: usize) -> String {
    format!("HTTP/1.1 {head}\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n")
}

/// The same as [`serve`], with answers made by [`raw`].
pub fn serve_raw(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    serve_bytes(move |path| answer(path).into())
}

/// The same as [`serve`], with answers made by [`raw_bytes`].
pub fn serve_bytes(answer: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> String {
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

fn reply(mut stream: TcpStream, answer: impl Fn(&str) -> Vec<u8>) {
    let mut request = BufReader::new(&stream).lines().map_while(Result::ok);
    let first = request.next().unwrap_or_default();
    request.find(|line| line.is_empty());
    let answer = answer(first.split(' ').nth(1).unwrap_or_default());
    // The browser may not want it any more.
    let _ = stream.write_all(&answer);
}
