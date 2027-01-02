//! The body of an HTTP/1.1 answer, piece by piece as it comes.

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::net::error::NetError;

/// How much is read at once.
const PIECE: usize = 8192;
/// How long the line may be that tells the length of a chunk.
const MAX_LINE: usize = 4096;

/// What is still to come of a body.
#[derive(Clone, Copy)]
pub(super) enum Rest {
    Nothing,
    /// So many bytes, or fewer if the connection is closed before.
    Bytes(u64),
    /// Chunks, of which the next one begins with its length.
    Chunks,
    /// So many bytes of a chunk, and then more chunks.
    Chunk(u64),
    /// Everything until the connection is closed.
    All,
}

pub(crate) struct Body<S> {
    stream: S,
    rest: Rest,
    /// What has been read, and from where on nobody has got it.
    buffer: Vec<u8>,
    start: usize,
}

impl<S: AsyncRead + Unpin> Body<S> {
    /// The body whose first bytes are in `buffer`, from `start` on.
    pub(super) fn new(stream: S, rest: Rest, buffer: Vec<u8>, start: usize) -> Self {
        Self {
            stream,
            rest,
            buffer,
            start,
        }
    }

    /// The next piece, or `None` at the end.
    pub(crate) async fn next(&mut self) -> Result<Option<&[u8]>, NetError> {
        loop {
            let most = match self.rest {
                Rest::Nothing | Rest::Bytes(0) => return Ok(None),
                Rest::Chunks => {
                    self.rest = self.next_chunk().await?;
                    continue;
                }
                Rest::Chunk(0) => {
                    self.end_chunk().await?;
                    self.rest = Rest::Chunks;
                    continue;
                }
                Rest::Bytes(count) | Rest::Chunk(count) => count,
                Rest::All => u64::MAX,
            };
            if self.start == self.buffer.len() && !self.read_more().await? {
                return match self.rest {
                    Rest::Chunk(_) => Err(cut_off()),
                    _ => Ok(None),
                };
            }
            let here = self.buffer.len() - self.start;
            let len = usize::try_from(most).map_or(here, |most| most.min(here));
            match &mut self.rest {
                Rest::Bytes(count) | Rest::Chunk(count) => *count -= len as u64,
                _ => {}
            }
            let start = self.start;
            self.start += len;
            return Ok(Some(&self.buffer[start..self.start]));
        }
    }

    /// Read the line that begins a chunk.
    async fn next_chunk(&mut self) -> Result<Rest, NetError> {
        loop {
            let here = &self.buffer[self.start..];
            if let Some(end) = here.windows(2).position(|pair| pair == b"\r\n") {
                // What follows a semicolon is for nobody.
                let size = here[..end].split(|&byte| byte == b';').next();
                let size = size.and_then(|size| str::from_utf8(size).ok());
                let size = size.and_then(|size| u64::from_str_radix(size.trim(), 16).ok());
                let size = size.ok_or_else(|| NetError::Http("invalid chunk size".into()))?;
                self.start += end + 2;
                return Ok(match size {
                    0 => Rest::Nothing,
                    size => Rest::Chunk(size),
                });
            }
            if here.len() > MAX_LINE {
                return Err(NetError::Http("invalid chunk size".into()));
            }
            if !self.read_more().await? {
                return Ok(Rest::Nothing);
            }
        }
    }

    /// Step over the end of the line that ends a chunk.
    async fn end_chunk(&mut self) -> Result<(), NetError> {
        while self.buffer.len() - self.start < 2 {
            if !self.read_more().await? {
                return Err(cut_off());
            }
        }
        self.start += 2;
        Ok(())
    }

    /// Wait for more bytes. There are none if the connection is closed.
    async fn read_more(&mut self) -> Result<bool, NetError> {
        // Only a part of a line can be left.
        self.buffer.drain(..self.start);
        self.start = 0;
        self.buffer.reserve(PIECE);
        let count = self.stream.read_buf(&mut self.buffer).await;
        let count = count.map_err(|error| NetError::Http(format!("body read error: {error}")))?;
        Ok(count > 0)
    }
}

fn cut_off() -> NetError {
    NetError::Http("unexpected EOF in chunked body".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The body of `text`, of which so many bytes come at once, or how it fails.
    async fn read(text: &str, rest: Rest, at_once: usize) -> Result<String, String> {
        // The last one comes first.
        let pieces = text.as_bytes().chunks(at_once).map(<[u8]>::to_vec);
        let mut parts: Vec<_> = pieces.rev().collect();
        let first = parts.pop().unwrap_or_default();
        let (stream, mut server) = tokio::io::duplex(at_once);
        let send = async move {
            use tokio::io::AsyncWriteExt;
            while let Some(part) = parts.pop() {
                // Nobody reads what comes after the end.
                let _ = server.write_all(&part).await;
            }
        };
        let receive = async move {
            let mut body = Body::new(stream, rest, first, 0);
            let mut all = Vec::new();
            while let Some(piece) = body.next().await.map_err(|error| error.to_string())? {
                assert!(!piece.is_empty());
                all.extend_from_slice(piece);
            }
            Ok(String::from_utf8(all).unwrap())
        };
        tokio::join!(send, receive).1
    }

    /// Also if each piece ends within the line that begins the next chunk.
    #[tokio::test]
    async fn what_somebody_has_got_is_not_kept() {
        use tokio::io::AsyncWriteExt;

        let piece = b"\r\nhello\r\n5";
        let (stream, mut server) = tokio::io::duplex(piece.len());
        let send = async move {
            for _ in 0..1000 {
                server.write_all(piece).await.unwrap();
            }
        };
        let receive = async move {
            let mut body = Body::new(stream, Rest::Chunks, b"5".to_vec(), 0);
            while body.next().await.unwrap().is_some() {
                assert!(body.buffer.len() <= 2 * piece.len());
            }
        };
        tokio::join!(send, receive);
    }

    #[tokio::test]
    async fn bodies_end_where_they_should() {
        let chunks = "5\r\nhello\r\nB;name=value\r\n, new world\r\n0\r\n\r\nnext";
        for at_once in [1, 2, 3, 7, 1000] {
            let read = async |text, rest| read(text, rest, at_once).await;
            assert_eq!(
                read(chunks, Rest::Chunks).await.unwrap(),
                "hello, new world"
            );
            assert_eq!(read("hello", Rest::Bytes(4)).await.unwrap(), "hell");
            assert_eq!(read("hello", Rest::Bytes(9)).await.unwrap(), "hello");
            assert_eq!(read("hello", Rest::All).await.unwrap(), "hello");
            assert_eq!(read("hello", Rest::Nothing).await.unwrap(), "");
            // A server that goes away between two chunks is forgiven.
            assert_eq!(read("2\r\nhi\r\n", Rest::Chunks).await.unwrap(), "hi");
            read("3\r\nhi", Rest::Chunks).await.unwrap_err();
            read("2\r\nhi", Rest::Chunks).await.unwrap_err();
            read("x\r\nhi", Rest::Chunks).await.unwrap_err();
            let endless = "1".repeat(MAX_LINE * 3);
            read(&endless, Rest::Chunks).await.unwrap_err();
        }
    }
}
