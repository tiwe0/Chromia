//! What a server sends to an `EventSource`.

use crate::js_runtime::extensions::fetch_ext::fetch_client;

pub(super) struct StreamEvent {
    /// Its type.
    pub(super) name: String,
    pub(super) data: String,
    pub(super) last_id: String,
}

/// The events of the whole stream at `url`. `None` if the server cannot be
/// reached.
pub(super) async fn read(url: &str) -> Option<Vec<StreamEvent>> {
    let response = fetch_client()?.get(url).await.ok()?;
    Some(parse(&response.text()))
}

/// The events of a `text/event-stream`.
fn parse(body: &str) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    let mut name = String::new();
    let mut data = String::new();
    let mut last_id = String::new();

    for line in body.lines() {
        if line.is_empty() {
            let name = std::mem::take(&mut name);
            if data.pop().is_some() {
                events.push(StreamEvent {
                    name: if name.is_empty() {
                        "message".into()
                    } else {
                        name
                    },
                    data: std::mem::take(&mut data),
                    last_id: last_id.clone(),
                });
            }
            continue;
        }
        // A line that starts with a colon is a comment.
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => name = value.into(),
            "data" => {
                data.push_str(value);
                data.push('\n');
            }
            "id" => last_id = value.into(),
            _ => {}
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn events_have_a_type_data_and_the_last_id() {
        let body = ": hello\ndata: one\n\nevent: news\nid: 7\ndata:two\ndata\ndata:  three\n\n\
                    event: nothing\n\ndata: last\n\ndata: cut off";
        let events = parse(body);
        let events: Vec<_> = (events.iter())
            .map(|event| (&*event.name, &*event.data, &*event.last_id))
            .collect();
        assert_eq!(
            events,
            [
                ("message", "one", ""),
                ("news", "two\n\n three", "7"),
                ("message", "last", "7"),
            ]
        );
    }
}
