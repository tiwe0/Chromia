//! Local HTTP/1.1 + RFC 6455 WebSocket target server fixture for Wave II
//! `chromia_manager` end-to-end tests.

use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request, Response,
};

struct PathCapture<'a>(&'a mut String);

impl Callback for PathCapture<'_> {
    fn on_request(self, request: &Request, response: Response) -> Result<Response, ErrorResponse> {
        *self.0 = request.uri().to_string();
        Ok(response)
    }
}

pub struct WsTargetFixture {
    pub page_url: String,
    ws_base: String,
    pub blocked_hits: Arc<AtomicUsize>,
    http_task: tokio::task::JoinHandle<()>,
    ws_task: tokio::task::JoinHandle<()>,
}

impl WsTargetFixture {
    pub async fn start() -> Self {
        let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = ws_listener.local_addr().unwrap();
        let ws_base = format!("ws://{ws_addr}");
        let blocked_hits = Arc::new(AtomicUsize::new(0));

        let http_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = http_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf).await;
                    let html = "<!DOCTYPE html><html><head><title>WS E2E</title></head><body>ok</body></html>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                        html.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let blocked_bg = Arc::clone(&blocked_hits);
        let ws_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = ws_listener.accept().await else {
                    break;
                };
                let blocked_conn = Arc::clone(&blocked_bg);
                tokio::spawn(async move {
                    let mut path = String::new();
                    let Ok(mut ws) =
                        tokio_tungstenite::accept_hdr_async(stream, PathCapture(&mut path)).await
                    else {
                        return;
                    };
                    if path.starts_with("/ws/blocked") && !path.starts_with("/ws/blocked/allowed") {
                        blocked_conn.fetch_add(1, Ordering::SeqCst);
                        let _ = ws.close(None).await;
                    } else if path.starts_with("/ws/delayed") {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        let _ = ws
                            .send(Message::Text(r#"{"event":"live_ws","id":77}"#.into()))
                            .await;
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        let _ = ws.close(None).await;
                    } else {
                        while let Some(Ok(msg)) = ws.next().await {
                            match msg {
                                Message::Text(t) => {
                                    let _ =
                                        ws.send(Message::Text(format!("echo:{t}").into())).await;
                                }
                                Message::Binary(b) => {
                                    let _ = ws.send(Message::Binary(b)).await;
                                }
                                Message::Close(cf) => {
                                    let _ = ws.close(cf).await;
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                });
            }
        });

        Self {
            page_url: format!("http://{http_addr}/"),
            ws_base,
            blocked_hits,
            http_task,
            ws_task,
        }
    }

    pub fn ws_url(&self, path: &str) -> String {
        format!("{}{}", self.ws_base, path)
    }

    pub fn abort(self) {
        self.http_task.abort();
        self.ws_task.abort();
    }
}
