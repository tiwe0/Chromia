use super::*;

/// The type, the data and the identifier of each event in `text`, of which so many
/// bytes come at once.
fn read(text: &[u8], at_once: usize) -> (Vec<(String, String, String)>, Events) {
    let mut events = Events::default();
    let mut all = Vec::new();
    for piece in text.chunks(at_once) {
        let found = events.read(piece).unwrap().into_iter();
        all.extend(found.map(|event| (event.name, event.data, event.last_id)));
    }
    (all, events)
}

/// As in Chrome 159.
#[test]
fn events_are_read_as_they_come() {
    let text = "\u{feff}data: bom\n\n\
                : comment\ndata:no space\ndata:  two\ndata\n\n\
                event: news\ndata: n\r\n\r\nevent: news\rdata: cr\r\r\
                event: news\n\ndata: plain again\n\n\
                id: a\0b\ndata: nul\n\n\
                id: 7\n\ndata: has id\n\nid\ndata: no id\n\n\
                data\n\ndata\ndata\n\n\
                Data: x\ndata : y\nfoo: z\ndata: only\n\n\
                event:  x\ndata: spaces\n\n\
                retry: 1e3\nretry: 20x\nretry: 20\ndata: zwölf €\n\n\
                data: unfinished";
    let expected = [
        ("message", "bom", ""),
        ("message", "no space\n two\n", ""),
        ("news", "n", ""),
        ("news", "cr", ""),
        ("message", "plain again", ""),
        ("message", "nul", ""),
        ("message", "has id", "7"),
        ("message", "no id", ""),
        ("message", "", ""),
        ("message", "\n", ""),
        ("message", "only", ""),
        (" x", "spaces", ""),
        ("message", "zwölf €", ""),
    ];
    for at_once in [1, 2, 3, 5, 1000] {
        let (events, state) = read(text.as_bytes(), at_once);
        let events: Vec<_> = (events.iter())
            .map(|(name, data, id)| (&**name, &**data, &**id))
            .collect();
        assert_eq!(events, expected, "{at_once} bytes at once");
        assert_eq!(state.pause, Duration::from_millis(20));
    }
}

/// The next stream begins anew, but the server hears where the last one was.
#[test]
fn a_stream_that_begins_again_knows_the_last_event() {
    let (events, mut state) = read(b"id: 1\ndata: a\n\nid: 2\nevent: b\ndata: b\n", 9);
    assert_eq!(events.len(), 1);
    state.end();
    assert_eq!(state.last_id, "1");
    let found = state.read(b"\xef\xbb\xbfdata: c\n\n").unwrap();
    assert_eq!((&*found[0].name, &*found[0].data), ("message", "c"));
    assert_eq!(found[0].last_id, "1");
}

#[test]
fn an_event_cannot_grow_for_ever() {
    let piece = vec![b'x'; MAX_FRAME_BYTES / 2];
    let mut events = Events::default();
    assert!(events.read(&piece).is_ok());
    assert!(events.read(&piece).is_ok());
    assert!(events.read(b"x").is_err());

    let mut events = Events::default();
    let line = [b"data: ", &piece[..], b"\n"].concat();
    assert!(events.read(&line).is_ok());
    assert!(events.read(&line).is_err());
}
