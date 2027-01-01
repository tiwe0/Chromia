//! Native V8 WebIDL Web Speech Synthesis API interfaces (`SpeechSynthesis`,
//! `SpeechSynthesisUtterance`, `SpeechSynthesisVoice`, `SpeechSynthesisEvent`,
//! all `[Exposed=Window]` only).
//!
//! Safety invariants:
//! - ZERO instance-held `v8::Global` GC-cycle roots: `onvoiceschanged`,
//!   utterance handlers, `voice`, and `SpeechSynthesisEvent.utterance` live in
//!   `v8::Private` slots.
//! - ZERO per-realm `v8::FunctionTemplate` leaks: `window.speechSynthesis`
//!   getter uses GC-collectable `v8::Function::builder(...)` and reads the
//!   canonical `PRIV_SS_INST` singleton cached on `globalThis`.

mod utterance;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, delete_private, get_private, set_private, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{JsRuntime, v8};
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_SS_INST: &str = "__bo_speech_synthesis_singleton__";
const PRIV_SS_ONVOICESCHANGED: &str = "__bo_ss_onvoiceschanged__";

#[derive(Default)]
struct SpeechSynthesisState {
    pending: bool,
    speaking: bool,
    paused: bool,
}

/// Install ONLY the `window.speechSynthesis` getter (and child-realm hook)
/// without eagerly building the 4 Speech Synthesis templates or singleton.
pub(crate) fn install_global_accessor_only(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    install_speech_accessor_hook(scope);
    WebIdlStore::register_context_hook(scope, install_speech_accessor_hook);
}

fn install_speech_accessor_hook(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    define_speech_global_accessor(scope, global);
}

/// Register and install all 4 native Speech Synthesis interfaces and the
/// `window.speechSynthesis` singleton on Window realms (no-op on Workers).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }

    utterance::install(scope);

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SpeechSynthesis)
        .inherit(InterfaceId::EventTarget)
        .getter("pending", ss_pending_get)
        .getter("speaking", ss_speaking_get)
        .getter("paused", ss_paused_get)
        .getter_setter(
            "onvoiceschanged",
            ss_onvoiceschanged_get,
            ss_onvoiceschanged_set,
        )
        .method("getVoices", ss_get_voices_cb, 0)
        .method("speak", ss_speak_cb, 1)
        .method("cancel", ss_cancel_cb, 0)
        .method("pause", ss_pause_cb, 0)
        .method("resume", ss_resume_cb, 0)
        .finish();

    if !WebIdlStore::is_suppressing_global_define(scope) {
        install_speech_singleton(scope);
        WebIdlStore::register_context_hook(scope, install_speech_singleton);
    }
}

/// Look up the canonical native `SpeechSynthesis` singleton cached in a
/// private slot on `globalThis`, without creating one if absent.
fn get_canonical_speech<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let val = get_private(scope, global, PRIV_SS_INST)?;
    let obj = v8::Local::<v8::Object>::try_from(val).ok()?;
    if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::SpeechSynthesis) {
        Some(obj)
    } else {
        None
    }
}

/// Return (or lazily create and pin) the realm's `[SameObject]` native
/// `SpeechSynthesis` singleton.
fn get_or_create_canonical_speech<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_canonical_speech(scope) {
        return Some(existing);
    }
    let state = Rc::new(RefCell::new(SpeechSynthesisState::default()));
    let ss_obj = WebIdlStore::new_instance(scope, InterfaceId::SpeechSynthesis, state)?;
    let global = scope.get_current_context().global(scope);
    set_private(scope, global, PRIV_SS_INST, ss_obj.into());
    Some(ss_obj)
}

fn install_speech_singleton(scope: &mut v8::PinScope) {
    let _ = get_or_create_canonical_speech(scope);
    let global = scope.get_current_context().global(scope);
    define_speech_global_accessor(scope, global);
}

fn define_speech_global_accessor(scope: &mut v8::PinScope, global: v8::Local<v8::Object>) {
    let Some(key) = v8_str(scope, "speechSynthesis") else {
        return;
    };
    let Some(getter) = v8::Function::builder(win_get_speech_synthesis_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, "get speechSynthesis") {
        getter.set_name(gname);
    }
    let _ = global.delete(scope, key.into());
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = global.define_property(scope, key.into(), &desc);
}

fn win_get_speech_synthesis_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(ss) = get_or_create_canonical_speech(scope) {
        rv.set(ss.into());
    }
}

/// Reset per-document `SpeechSynthesis` state on warm page reuse and restore
/// `window.speechSynthesis` if page scripts shadowed or deleted it.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(ss_obj) = get_canonical_speech(scope) {
        if let Some(rc) = WebIdlStore::clone_rc::<SpeechSynthesisState>(
            scope,
            ss_obj.into(),
            InterfaceId::SpeechSynthesis,
        ) {
            let mut st = rc.borrow_mut();
            st.pending = false;
            st.speaking = false;
            st.paused = false;
        }
        delete_private(scope, ss_obj, PRIV_SS_ONVOICESCHANGED);
    }
    let expose_speech = !WebIdlStore::is_worker_isolate(scope)
        && (crate::js_runtime::webidl::lazy::is_group_managed(
            scope,
            crate::js_runtime::webidl::lazy::LazyGroup::Speech,
        ) || WebIdlStore::get_template(scope, InterfaceId::SpeechSynthesis).is_some());
    if expose_speech {
        let global = scope.get_current_context().global(scope);
        define_speech_global_accessor(scope, global);
    }
}

fn ss_pending_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SpeechSynthesisState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesis,
    )
    .map(|rc| rc.borrow().pending)
    .unwrap_or(false);
    rv.set_bool(v);
}

fn ss_speaking_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SpeechSynthesisState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesis,
    )
    .map(|rc| rc.borrow().speaking)
    .unwrap_or(false);
    rv.set_bool(v);
}

fn ss_paused_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SpeechSynthesisState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesis,
    )
    .map(|rc| rc.borrow().paused)
    .unwrap_or(false);
    rv.set_bool(v);
}

fn ss_onvoiceschanged_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_SS_ONVOICESCHANGED) {
        Some(v) if v.is_function() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn ss_onvoiceschanged_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_function() {
        set_private(scope, args.this(), PRIV_SS_ONVOICESCHANGED, val);
    } else {
        delete_private(scope, args.this(), PRIV_SS_ONVOICESCHANGED);
    }
}

fn ss_get_voices_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    // (voice_uri, name, lang, local_service, default)
    const WINDOWS_VOICES: &[(&str, &str, &str, bool, bool)] = &[
        ("Microsoft David", "Microsoft David", "en-US", true, true),
        ("Microsoft Zira", "Microsoft Zira", "en-US", true, false),
        ("Microsoft Mark", "Microsoft Mark", "en-US", true, false),
        (
            "Google US English",
            "Google US English",
            "en-US",
            false,
            false,
        ),
        (
            "Google UK English Female",
            "Google UK English Female",
            "en-GB",
            false,
            false,
        ),
    ];
    const MACOS_VOICES: &[(&str, &str, &str, bool, bool)] = &[
        (
            "com.apple.speech.synthesis.voice.Alex",
            "Alex",
            "en-US",
            true,
            true,
        ),
        (
            "com.apple.voice.compact.en-US.Samantha",
            "Samantha",
            "en-US",
            true,
            false,
        ),
        (
            "com.apple.speech.synthesis.voice.Victoria",
            "Victoria",
            "en-US",
            true,
            false,
        ),
        (
            "Google US English",
            "Google US English",
            "en-US",
            false,
            false,
        ),
    ];
    const LINUX_VOICES: &[(&str, &str, &str, bool, bool)] = &[
        (
            "Google US English",
            "Google US English",
            "en-US",
            false,
            true,
        ),
        (
            "Google UK English Female",
            "Google UK English Female",
            "en-GB",
            false,
            false,
        ),
        (
            "Google UK English Male",
            "Google UK English Male",
            "en-GB",
            false,
            false,
        ),
    ];

    let os_name = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        op_state
            .try_borrow::<StealthState>()
            .and_then(|s| s.profile.as_ref())
            .map(|p| p.os_name.clone())
            .unwrap_or_else(|| "Linux".to_string())
    };
    let voices = match os_name.as_str() {
        "Windows" => WINDOWS_VOICES,
        "macOS" => MACOS_VOICES,
        _ => LINUX_VOICES,
    };
    let arr = v8::Array::new(scope, voices.len() as i32);
    for (idx, &(uri, name, lang, local_service, is_default)) in voices.iter().enumerate() {
        if let Some(voice) = utterance::new_voice(scope, uri, name, lang, local_service, is_default)
        {
            arr.set_index(scope, idx as u32, voice.into());
        }
    }
    rv.set(arr.into());
}

fn ss_speak_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'speak' on 'SpeechSynthesis': 1 argument required, but only 0 present.",
        );
        return;
    }
    if !WebIdlStore::is_instance(scope, args.get(0), InterfaceId::SpeechSynthesisUtterance) {
        throw_type_error(
            scope,
            "Failed to execute 'speak' on 'SpeechSynthesis': parameter 1 is not of type 'SpeechSynthesisUtterance'.",
        );
    }
}

fn ss_cancel_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<SpeechSynthesisState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesis,
    ) {
        let mut st = rc.borrow_mut();
        st.pending = false;
        st.speaking = false;
        st.paused = false;
    }
}

fn ss_pause_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<SpeechSynthesisState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesis,
    ) {
        rc.borrow_mut().paused = true;
    }
}

fn ss_resume_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<SpeechSynthesisState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesis,
    ) {
        rc.borrow_mut().paused = false;
    }
}
