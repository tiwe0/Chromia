//! Errors that no script of a page has caught.

use deno_core::v8;

/// V8 writes errors of microtasks to the standard output if nobody listens. That
/// belongs to the program: `chromia-mcp` answers its agent there.
pub(super) fn listen(isolate: &mut v8::Isolate) {
    isolate.add_message_listener(on_message);
}

/// Let the event loop know of `error`, as of a rejection that nobody handles.
pub(super) fn report(scope: &mut v8::PinScope, error: v8::Local<v8::Value>) {
    if let Some(promise) = v8::PromiseResolver::new(scope) {
        promise.reject(scope, error);
    }
}

unsafe extern "C" fn on_message(message: v8::Local<v8::Message>, error: v8::Local<v8::Value>) {
    // SAFETY: V8 calls this on the thread of the isolate that `message` is from,
    // within a handle scope and a context.
    v8::callback_scope!(unsafe scope, message);
    report(scope, error);
}
