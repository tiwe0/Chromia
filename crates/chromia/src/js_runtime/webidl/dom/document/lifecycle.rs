//! How far the document of a page is, and the events that tell its scripts of it.

use deno_core::v8;

use crate::dom::NodeId;
use crate::js_runtime::internal_state::{set_document_ready_state, set_loaded};
use crate::js_runtime::webidl::dom::wrapper::wrap_node;
use crate::js_runtime::webidl::events;

/// How far a document is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    /// Its scripts have run, except for the `async` ones.
    Parsed,
    /// What is in it is loaded, and what its scripts have added until then.
    Loaded,
}

/// The document of the page is this far. Its scripts hear of it.
pub(crate) fn tell(scope: &mut v8::PinScope, progress: Progress) {
    let Some(document) = wrap_node(scope, NodeId::DOCUMENT.to_raw()) else {
        return;
    };
    let window = scope.get_current_context().global(scope);
    let (state, events) = match progress {
        Progress::Parsed => (
            "interactive",
            vec![
                (document, "readystatechange", false),
                (document, "DOMContentLoaded", true),
                (window, "DOMContentLoaded", true),
            ],
        ),
        Progress::Loaded => (
            "complete",
            vec![
                (document, "readystatechange", false),
                (window, "load", false),
            ],
        ),
    };
    set_document_ready_state(scope, state);
    for (target, kind, bubbles) in events {
        if let Some(event) = events::new_event(scope, kind, bubbles, false) {
            events::fire(scope, target, event);
        }
    }
    if progress == Progress::Loaded {
        set_loaded(scope);
    }
}
