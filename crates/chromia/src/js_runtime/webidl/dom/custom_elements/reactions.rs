//! When custom elements hear of a change: a method makes all of its changes
//! first, and right before it returns, each element hears of everything that has
//! happened to it (<https://html.spec.whatwg.org/#custom-element-reactions>).

use std::collections::{HashMap, VecDeque};

use deno_core::v8;

use super::lifecycle;
use crate::dom::node::QualName;
use crate::js_runtime::webidl::dom::wrapper::try_node_id;

/// Something that has happened to an element.
pub(super) enum Reaction {
    /// The page has defined it. This is the definition.
    Upgrade(v8::Global<v8::Object>),
    Connected,
    Disconnected,
    /// `moveBefore()` has moved it.
    Moved,
    /// It went from one document to another.
    Adopted {
        from: u32,
        to: u32,
    },
    AttributeChanged {
        name: QualName,
        old: Option<String>,
        new: Option<String>,
    },
}

/// An element that has not heard of everything yet.
struct Waiting {
    element: v8::Global<v8::Object>,
    reactions: VecDeque<Reaction>,
}

/// Exists as soon as a page defines an element.
#[derive(Default)]
struct Reactions {
    /// The elements that the method which runs has to tell something.
    of_method: Option<Vec<u32>>,
    waiting: HashMap<u32, Waiting>,
}

/// The page defines its first element.
pub(super) fn prepare(scope: &mut v8::PinScope) {
    if scope.get_slot::<Reactions>().is_none() {
        scope.set_slot(Reactions::default());
    }
}

/// Whether there can be custom elements at all.
pub(crate) fn are_possible(scope: &v8::PinScope) -> bool {
    scope.get_slot::<Reactions>().is_some()
}

/// Make a change of the tree, and tell the custom elements of it afterwards. If
/// it is a part of a larger one, they hear of it at the end of that.
pub(crate) fn with_reactions<R>(
    scope: &mut v8::PinScope,
    change: impl FnOnce(&mut v8::PinScope) -> R,
) -> R {
    let is_whole = match scope.get_slot_mut::<Reactions>() {
        Some(state) if state.of_method.is_none() => {
            state.of_method = Some(Vec::new());
            true
        }
        _ => false,
    };
    let result = change(scope);
    if is_whole {
        for id in set_of_method(scope, None).unwrap_or_default() {
            tell(scope, id);
        }
    }
    result
}

/// Run a script in the middle of a method. What the script changes, custom
/// elements hear of before it goes on.
pub(crate) fn outside_of_method<R>(
    scope: &mut v8::PinScope,
    run: impl FnOnce(&mut v8::PinScope) -> R,
) -> R {
    let of_method = set_of_method(scope, None);
    let result = run(scope);
    if of_method.is_some() {
        set_of_method(scope, of_method);
    }
    result
}

fn set_of_method(scope: &mut v8::PinScope, elements: Option<Vec<u32>>) -> Option<Vec<u32>> {
    let state = scope.get_slot_mut::<Reactions>()?;
    std::mem::replace(&mut state.of_method, elements)
}

/// Tell `element` of something at the end of the method, or now if none runs.
pub(super) fn enqueue(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    reaction: Reaction,
) {
    let Some(id) = try_node_id(scope, element.into()) else {
        return;
    };
    let element = v8::Global::new(scope, element);
    let Some(state) = scope.get_slot_mut::<Reactions>() else {
        return;
    };
    let waiting = state.waiting.entry(id).or_insert_with(|| Waiting {
        element,
        reactions: VecDeque::new(),
    });
    waiting.reactions.push_back(reaction);
    match &mut state.of_method {
        Some(elements) => elements.push(id),
        None => tell(scope, id),
    }
}

/// Let the element `id`, which is told of its upgrade right now, hear of these
/// before everything else.
pub(super) fn enqueue_first(scope: &mut v8::PinScope, id: u32, reactions: Vec<Reaction>) {
    let state = scope.get_slot_mut::<Reactions>();
    if let Some(waiting) = state.and_then(|state| state.waiting.get_mut(&id)) {
        for reaction in reactions.into_iter().rev() {
            waiting.reactions.push_front(reaction);
        }
    }
}

/// Tell the element `id` everything that it has not heard of yet.
fn tell(scope: &mut v8::PinScope, id: u32) {
    loop {
        v8::scope!(let scope, scope);
        let Some(state) = scope.get_slot_mut::<Reactions>() else {
            return;
        };
        let Some(waiting) = state.waiting.get_mut(&id) else {
            return;
        };
        let Some(reaction) = waiting.reactions.pop_front() else {
            state.waiting.remove(&id);
            return;
        };
        let element = waiting.element.clone();
        let element = v8::Local::new(scope, element);
        lifecycle::tell(scope, element, id, reaction);
    }
}
