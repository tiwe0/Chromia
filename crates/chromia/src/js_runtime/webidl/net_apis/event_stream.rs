//! What a server sends to an `EventSource`: a stream of events that is read while it
//! comes.

use std::time::Duration;

use deno_core::v8;
use tokio::time::sleep;
use url::Url;

use super::shared::MAX_FRAME_BYTES;
use crate::js_runtime::deliveries::Recipient;
use crate::js_runtime::extensions::fetch_ext::{Failure, Request};
use crate::net::ResourceType;
use crate::net::live_answer::LiveAnswer;

/// How long a stream waits before it asks again, unless the server says something
/// else.
const PAUSE: Duration = Duration::from_secs(3);

pub(super) struct StreamEvent {
    /// Its type.
    pub(super) name: String,
    pub(super) data: String,
    pub(super) last_id: String,
}

/// What a page hears of a stream.
pub(super) enum News {
    /// The server has begun to send events.
    Opened,
    Event(StreamEvent),
    /// The stream has ended, and will begin again.
    Lost,
    /// It has ended for good.
    Failed,
}

/// A stream of events.
pub(super) struct Stream {
    request: Request,
    /// The origin of its events.
    pub(super) origin: String,
}

impl Stream {
    /// The one at `url`, for the page or worker that `scope` is in.
    pub(super) fn new(scope: &mut v8::PinScope, url: &str) -> Self {
        let mut request = Request::new(scope, ResourceType::Fetch, url.to_string());
        request.headers = vec![
            ("accept".into(), "text/event-stream".into()),
            ("cache-control".into(), "no-cache".into()),
            ("pragma".into(), "no-cache".into()),
        ];
        let origin = Url::parse(url).map(|url| url.origin().ascii_serialization());
        Self {
            request,
            origin: origin.unwrap_or_default(),
        }
    }

    /// Tell `page` what comes, until it comes no more.
    pub(super) async fn read(self, page: Recipient<News>) {
        let mut events = Events::default();
        loop {
            let mut request = self.request.clone();
            if !events.last_id.is_empty() {
                let last = ("last-event-id".into(), events.last_id.clone());
                request.headers.push(last);
            }
            match request.open().await {
                Ok(answer) if has_events(&answer) => {
                    page.give(News::Opened).await;
                    if pass_on(answer, &mut events, &page).await.is_err() {
                        break;
                    }
                    events.end();
                }
                Ok(_) => break,
                Err(Failure::Refused(why)) => {
                    tracing::debug!(url = self.request.url(), why, "[events] refused");
                    break;
                }
                Err(Failure::Lost(why)) => {
                    tracing::debug!(url = self.request.url(), why, "[events] no answer");
                }
            }
            page.give(News::Lost).await;
            sleep(events.pause).await;
        }
        page.give(News::Failed).await;
    }
}

/// Whether the server sends events.
fn has_events(answer: &LiveAnswer) -> bool {
    let kind = answer.header("content-type").unwrap_or_default();
    let (essence, parameters) = kind.split_once(';').unwrap_or((kind, ""));
    let charset = (parameters.split(';')).find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        let value = value.trim().trim_matches('"');
        (name.trim().eq_ignore_ascii_case("charset")).then_some(value)
    });
    answer.status() == 200
        && essence.trim().eq_ignore_ascii_case("text/event-stream")
        && charset.is_none_or(|name| name.is_empty() || name.eq_ignore_ascii_case("utf-8"))
}

/// Give `page` the events in `answer`, until the server ends it. An `Err` if one of
/// them never ends.
async fn pass_on(
    mut answer: LiveAnswer,
    events: &mut Events,
    page: &Recipient<News>,
) -> Result<(), ()> {
    while let Ok(Some(piece)) = answer.next().await {
        for event in events.read(&piece)? {
            page.give(News::Event(event)).await;
        }
    }
    Ok(())
}

/// Reads the events of a stream.
struct Events {
    /// The present line, as far as it has come.
    line: Vec<u8>,
    is_first_line: bool,
    /// Whether the last line has ended with a carriage return. A line feed after it
    /// belongs to it.
    after_return: bool,
    /// The type, the data and the identifier of the present event.
    name: String,
    data: String,
    id: String,
    /// The identifier of the last event that has come.
    last_id: String,
    /// How long to wait before the stream begins again.
    pause: Duration,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            line: Vec::new(),
            is_first_line: true,
            after_return: false,
            name: String::new(),
            data: String::new(),
            id: String::new(),
            last_id: String::new(),
            pause: PAUSE,
        }
    }
}

impl Events {
    /// The events that are complete with `piece`. An `Err` if one is too large.
    fn read(&mut self, piece: &[u8]) -> Result<Vec<StreamEvent>, ()> {
        let mut events = Vec::new();
        let mut rest = piece;
        if std::mem::take(&mut self.after_return) && rest.first() == Some(&b'\n') {
            rest = &rest[1..];
        }
        while let Some(end) = rest.iter().position(|byte| matches!(byte, b'\r' | b'\n')) {
            self.line.extend_from_slice(&rest[..end]);
            let is_return = rest[end] == b'\r';
            rest = &rest[end + 1..];
            match rest.first() {
                Some(b'\n') if is_return => rest = &rest[1..],
                None => self.after_return = is_return,
                _ => {}
            }
            let line = std::mem::take(&mut self.line);
            events.extend(self.read_line(&line));
        }
        self.line.extend_from_slice(rest);
        match self.line.len().max(self.data.len()) <= MAX_FRAME_BYTES {
            true => Ok(events),
            false => Err(()),
        }
    }

    /// The event that ends with this line, if one does.
    fn read_line(&mut self, line: &[u8]) -> Option<StreamEvent> {
        let line = match std::mem::take(&mut self.is_first_line) {
            true => line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line),
            false => line,
        };
        if line.is_empty() {
            return self.complete();
        }
        let line = String::from_utf8_lossy(line);
        // A line that starts with a colon is a comment.
        let (field, value) = line.split_once(':').unwrap_or((&*line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.name = value.into(),
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" if !value.contains('\0') => self.id = value.into(),
            "retry" if value.bytes().all(|byte| byte.is_ascii_digit()) => {
                if let Ok(pause) = value.parse() {
                    self.pause = Duration::from_millis(pause);
                }
            }
            _ => {}
        }
        None
    }

    fn complete(&mut self) -> Option<StreamEvent> {
        self.last_id.clone_from(&self.id);
        let name = std::mem::take(&mut self.name);
        let mut data = std::mem::take(&mut self.data);
        data.pop()?;
        Some(StreamEvent {
            name: match name.is_empty() {
                true => "message".into(),
                false => name,
            },
            data,
            last_id: self.last_id.clone(),
        })
    }

    /// The stream has ended. What has come of the next event is for nobody.
    fn end(&mut self) {
        *self = Self {
            id: self.last_id.clone(),
            last_id: std::mem::take(&mut self.last_id),
            pause: self.pause,
            ..Self::default()
        };
    }
}

#[cfg(test)]
#[path = "event_stream_tests.rs"]
mod tests;
