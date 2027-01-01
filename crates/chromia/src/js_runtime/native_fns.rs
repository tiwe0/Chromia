//! Genuine-native host functions built from raw `v8::FunctionTemplate`
//! (the same primitive deno_core uses for every `#[op2]`, see
//! deno_core's `runtime/bindings.rs`).
//!
//! WHY: V8 builds the `class X extends <fn> {}` TypeError message,
//! `Object::NoSideEffectsToString`, error stacks and `eval`-stringify
//! from a function's internal `[[SourceText]]` via `JSFunction::ToString`,
//! which emits `function NAME() { [native code] }` ONLY when
//! `!SharedFunctionInfo::IsUserJavaScript()` — true exactly for API
//! functions (FunctionTemplate, `script()==undefined`). A JS-level
//! `Function.prototype.toString` patch (stealth_bootstrap.js) CANNOT
//! intercept these internal stringifiers, so our JS shims would leak
//! their source (e.g. `class K extends Function.prototype.toString{}`
//! leaks `_patchedFnToStr` source) — differs from real Chrome, where
//! these are native functions.
//!
//! This installs `Function.prototype.toString` as a genuine API
//! function. Behaviour preserved: masked host fns (carrying the
//! `Symbol.for('__chromia_native__')` tag set by stealth_bootstrap.js)
//! stringify as `function <tag>() { [native code] }`; everything else
//! delegates to the GENUINE original `Function.prototype.toString`
//! (captured BEFORE any bootstrap ran) so real JS user functions still
//! return their source and real natives return `[native code]` — exactly
//! as V8 would. Because the installed function is itself an API
//! function it is non-constructable, `.prototype`-less, and source-less:
//! the class-extends / NoSideEffectsToString leak is structurally gone.

use deno_core::{CONTEXT_STATE_SLOT_INDEX, ImportAttributesContext, MODULE_MAP_SLOT_INDEX, v8};
use std::collections::HashMap;

const PRIV_NATIVE_TAG: &str = "__chromia_native__";
const PRIV_ORIG_FP_TOSTRING: &str = "__bo_orig_fp_tostring__";
const PRIV_FP_TOSTRING_INSTALLED: &str = "__bo_native_fp_tostring_installed__";

/// Attach a private native-function display name tag onto `target` via
/// `v8::Private` (completely invisible to `Object.getOwnPropertySymbols`,
/// `Reflect.ownKeys`, and `Symbol.for`), and lazily opt this isolate into the
/// native `Function.prototype.toString` tag-lookup wrapper.
pub fn tag_native_function(scope: &mut v8::PinScope, target: v8::Local<v8::Object>, name: &str) {
    if let (Some(pk), Some(val)) = (
        v8::String::new(scope, PRIV_NATIVE_TAG),
        v8::String::new(scope, name),
    ) {
        let priv_key = v8::Private::for_api(scope, Some(pk));
        let _ = target.set_private(scope, priv_key, val.into());
    }
    if scope.get_slot::<FpToStringSlot>().is_none() {
        scope.set_slot(FpToStringSlot::default());
    }
    if let Some(slot) = scope.get_slot_mut::<FpToStringSlot>() {
        slot.tagged_mode = true;
    }
    let _ = install_fp_tostring_wrapper_in_context(scope);
}

/// Isolate-level cache for the shared `Function.prototype.toString` template,
/// Chrome stack-trace callback state, and re-entrancy guard (zero JS instance
/// `v8::Global` roots).
#[derive(Default)]
struct FpToStringSlot {
    tmpl: Option<v8::Global<v8::FunctionTemplate>>,
    in_fp_tostring: bool,
    stack_trace_installed: bool,
    /// Only `true` after `tag_native_function` is explicitly invoked. Production
    /// pages, iframes, and workers leave this `false` so V8's pristine built-in
    /// `Function.prototype.toString` remains untouched (exact native V8
    /// `TypeError` stack frames on `Object.create(fn).toString()`).
    tagged_mode: bool,
}

/// Chrome-authentic `v8::Isolate::set_prepare_stack_trace_callback` handler.
///
/// Replaces `deno_core`'s default formatter (which emits `:0:0` and drops
/// `typeName` on native built-ins, triggering CreepJS `55e9b959`) with V8's
/// native `CallSite.prototype.toString()` output (`at Object.toString (<anonymous>)`,
/// `at Function.toString (<anonymous>)`), while filtering internal `ext:`/`deno:`/
/// `<bootstrap>` frames and honoring user-defined `Error.prepareStackTrace`.
fn chrome_prepare_stack_trace_callback<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i>,
    error: v8::Local<'s, v8::Value>,
    callsites: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Value> {
    let global = scope.get_current_context().global(scope);
    if let Some(err_k) = v8::String::new(scope, "Error")
        && let Some(err_v) = global.get(scope, err_k.into())
        && let Ok(err_ctor) = v8::Local::<v8::Object>::try_from(err_v)
        && let Some(pst_k) = v8::String::new(scope, "prepareStackTrace")
        && let Some(pst_v) = err_ctor.get(scope, pst_k.into())
        && let Ok(prepare_fn) = v8::Local::<v8::Function>::try_from(pst_v)
    {
        return prepare_fn
            .call(scope, err_ctor.into(), &[error, callsites.into()])
            .unwrap_or_else(|| v8::undefined(scope).into());
    }

    let header = {
        v8::tc_scope!(let tc, scope);
        error
            .to_string(tc)
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "Error".to_string())
    };

    let mut out = header;
    let get_file_key = v8::String::new(scope, "getFileName");
    for i in 0..callsites.length() {
        let Some(cs_val) = callsites.get_index(scope, i) else {
            continue;
        };
        if let Ok(cs_obj) = v8::Local::<v8::Object>::try_from(cs_val)
            && let Some(ref gk) = get_file_key
        {
            v8::tc_scope!(let tc, scope);
            if let Some(gv) = cs_obj.get(tc, (*gk).into())
                && let Ok(gfn) = v8::Local::<v8::Function>::try_from(gv)
                && let Some(fv) = gfn.call(tc, cs_obj.into(), &[])
                && fv.is_string()
            {
                let file = fv.to_rust_string_lossy(tc);
                if file.starts_with("ext:")
                    || file.starts_with("deno:")
                    || file == "<bootstrap>"
                    || file.contains("_bootstrap.js")
                {
                    continue;
                }
            }
        }
        v8::tc_scope!(let tc, scope);
        if let Some(frame_s) = cs_val.to_string(tc) {
            let frame = frame_s.to_rust_string_lossy(tc);
            if !frame.is_empty() {
                out.push_str("\n    at ");
                out.push_str(&frame);
            }
        }
    }

    v8::String::new(scope, &out)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into())
}

/// Per-runtime storage for child iframe realms (genuine v8::Context instances).
///
/// Each entry keeps the child `v8::Context` alive (without a Global it would
/// be GC'd) and caches the child global object to avoid re-creating on
/// successive `contentWindow` reads from JS. Keyed by a monotonically-
/// increasing realm ID assigned by `_nextRealmId` in dom_bootstrap.js.
///
/// `orig_fp_tostring` is the builtin `Function.prototype.toString` captured
/// pre-bootstrap; it is installed into every child realm so cross-realm
/// `toString` calls (`cw.Function.prototype.toString.call(parent.fetch)`)
/// produce `[native code]` — same as the main window.
///
/// `native_tag_sym` is the JS-global-registry symbol `Symbol.for('__chromia_native__')`
/// captured after bootstrap runs. It is the SAME symbol object that stealth_bootstrap.js
/// uses to tag masked host functions. The V8 API registry symbol from
/// `v8::Symbol::for_api` is a DIFFERENT registry and will NOT find these tags.
pub struct IframeRealmStore {
    pub contexts: HashMap<u32, v8::Global<v8::Context>>,
    pub globals: HashMap<u32, v8::Global<v8::Object>>,
    pub orig_fp_tostring: Option<v8::Global<v8::Function>>,
    pub native_tag_sym: Option<v8::Global<v8::Symbol>>,
}

impl Default for IframeRealmStore {
    fn default() -> Self {
        Self::new()
    }
}

impl IframeRealmStore {
    pub fn new() -> Self {
        Self {
            contexts: HashMap::new(),
            globals: HashMap::new(),
            orig_fp_tostring: None,
            native_tag_sym: None,
        }
    }
}

/// Resolve a symbol from the JS global symbol registry (`Symbol.for(key)`)
/// using pure V8 API calls (zero JS `eval` / `Script::compile`).
///
/// Unlike `v8::Symbol::for_api` (which uses V8's separate internal API
/// registry), this returns the exact symbol visible to JS `Symbol.for(key)`
/// across main window, child iframe, and Worker realms.
pub fn get_js_global_symbol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: &str,
) -> Option<v8::Local<'s, v8::Symbol>> {
    let global = scope.get_current_context().global(scope);
    let sym_k = v8::String::new(scope, "Symbol")?;
    let sym_ctor_v = global.get(scope, sym_k.into())?;
    let sym_ctor = v8::Local::<v8::Object>::try_from(sym_ctor_v).ok()?;
    let for_k = v8::String::new(scope, "for")?;
    let for_fn_v = sym_ctor.get(scope, for_k.into())?;
    let for_fn = v8::Local::<v8::Function>::try_from(for_fn_v).ok()?;
    let key_s = v8::String::new(scope, key)?;
    let res = for_fn.call(scope, sym_ctor.into(), &[key_s.into()])?;
    v8::Local::<v8::Symbol>::try_from(res).ok()
}

/// A context for a frame of the same origin as the page whose context is
/// entered.
///
/// deno_core keeps the state of its event loop in the context. V8 calls it with
/// the context of the frame for each promise that is rejected there, and it does
/// not check whether the state is there.
///
/// Modules run in the context that they are stored with, which is that of the
/// page. The frame therefore has none, see [`refuse_import_in_frame`].
pub(crate) fn new_frame_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Context> {
    let page = scope.get_current_context();
    let frame = v8::Context::new(scope, v8::ContextOptions::default());
    let token = page.get_security_token(scope);
    frame.set_security_token(token);
    let state = page.get_aligned_pointer_from_embedder_data(CONTEXT_STATE_SLOT_INDEX);
    // SAFETY: deno_core has stored the pointer in such a slot itself, so it is
    // aligned. It frees the state when the runtime is dropped, and no JavaScript
    // runs in any context of the isolate from then on. Null is aligned too.
    unsafe {
        frame.set_aligned_pointer_in_embedder_data(CONTEXT_STATE_SLOT_INDEX, state);
        frame.set_aligned_pointer_in_embedder_data(MODULE_MAP_SLOT_INDEX, std::ptr::null_mut());
    }
    frame
}

/// Let `import()` fail in a frame made by [`new_frame_context`], the way it does
/// in Chrome when a module cannot be loaded. deno_core calls this before it
/// looks for the modules of the context.
pub(crate) fn refuse_import_in_frame(
    scope: &mut v8::PinScope,
    _attributes: &HashMap<String, String>,
    import: &ImportAttributesContext,
) {
    let context = scope.get_current_context();
    let modules = context.get_aligned_pointer_from_embedder_data(MODULE_MAP_SLOT_INDEX);
    if !modules.is_null() {
        return;
    }
    let address = url::Url::parse(&import.referrer)
        .and_then(|base| base.join(&import.specifier))
        .map_or_else(|_| import.specifier.clone(), String::from);
    tracing::warn!(%address, "import() is not supported in a frame of the same origin");
    let message = format!("Failed to fetch dynamically imported module: {address}");
    if let Some(message) = v8::String::new(scope, &message) {
        let error = v8::Exception::type_error(scope, message);
        scope.throw_exception(error);
    }
}

/// Create a GENUINE child realm — a second `v8::Context` in the same
/// isolate, exactly what Chrome does per iframe (the primitive
/// deno_core itself uses, `jsruntime.rs:2048`). The child
/// gets its OWN full set of native builtins for free
/// (`Object`/`Function`/`Array`/`Reflect`/`Symbol`/`Map`/`TypeError`/…),
/// each genuinely `[native code]` and realm-distinct from the parent —
/// i.e. NOT a `Proxy` and NOT parent-aliased, matching real Chrome's
/// per-iframe realm semantics.
///
/// This is the PRIMITIVE only (additive, not yet wired into
/// `_getIframeWindow`) — proves the core mechanism works in our
/// single-isolate deno_core engine before the larger wiring pass.
/// Returns the child context's global object as a Global so callers
/// can hold it as `iframe.contentWindow` and keep the context alive.
pub fn create_child_realm(
    scope: &mut v8::PinScope,
) -> Option<(v8::Global<v8::Context>, v8::Global<v8::Object>)> {
    // A fresh context. Default options: the child gets the full native
    // intrinsic set + its own global. (Real Chrome exposes native
    // builtins/prototype-chains/ctor-names per realm — all native here;
    // DOM host shims are a later delegation step.)
    let ctx = new_frame_context(scope);
    let global = {
        let cscope = &mut v8::ContextScope::new(scope, ctx);
        crate::js_runtime::webidl::install_in_current_context(cscope);
        let g = ctx.global(cscope);
        v8::Global::new(cscope, g)
    };
    Some((v8::Global::new(scope, ctx), global))
}

/// Capture the genuine builtin `Function.prototype.toString` BEFORE any
/// bootstrap replaces it. Returned Global is passed as the API
/// function's `data` so untagged functions delegate to real V8
/// semantics. Call right after `JsRuntime::new`, before bootstrap.
pub fn capture_original_fp_tostring(scope: &mut v8::PinScope) -> Option<v8::Global<v8::Function>> {
    let ctx = scope.get_current_context();
    let global = ctx.global(scope);
    let fkey = v8::String::new(scope, "Function")?;
    let fctor = global.get(scope, fkey.into())?;
    let fctor = v8::Local::<v8::Object>::try_from(fctor).ok()?;
    let pkey = v8::String::new(scope, "prototype")?;
    let fproto = fctor.get(scope, pkey.into())?;
    let fproto = v8::Local::<v8::Object>::try_from(fproto).ok()?;
    let tskey = v8::String::new(scope, "toString")?;
    let ts = fproto.get(scope, tskey.into())?;
    let ts = v8::Local::<v8::Function>::try_from(ts).ok()?;
    Some(v8::Global::new(scope, ts))
}

/// The genuine-native `Function.prototype.toString` callback.
///
/// `args.data()` is an Array `[orig, sym]` where:
///   - index 0: the captured genuine `Function.prototype.toString` (v8::Function)
///   - index 1: the JS-global-registry `Symbol.for('__chromia_native__')` (v8::Symbol)
///
/// Using Array data is necessary because V8 callback data can only hold a
/// single v8::Value. The symbol MUST come from the JS global registry
/// (`Symbol::For` / `v8::Symbol::for_key`), not V8's API registry
/// (`Symbol::ForApi` / `v8::Symbol::for_api`) — those are different tables.
/// Stealth_bootstrap.js tags host functions via `Symbol.for('__chromia_native__')`
/// which writes to the JS registry; looking up via `v8::Symbol::for_api`
/// silently misses all tags.
// `v8::Symbol::for_api` is the API-registry lookup we use here only as a
// documented fallback (see the doc comment above); the primary path is the
// JS-registry symbol passed in via the data Array, which we try first.
fn fp_to_string_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this: v8::Local<v8::Value> = args.this().into();
    let data = args.data();

    // Extract `orig_fn` from Array data, direct-function data, or (when data
    // is undefined, from the isolate-cached template) from cycle-free
    // `v8::Private` slots on the current realm's `globalThis`.
    let orig_fn: Option<v8::Local<v8::Function>> =
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(data) {
            arr.get_index(scope, 0)
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        } else if let Ok(f) = v8::Local::<v8::Function>::try_from(data) {
            Some(f)
        } else {
            let global = scope.get_current_context().global(scope);
            v8::String::new(scope, PRIV_ORIG_FP_TOSTRING).and_then(|k| {
                let p = v8::Private::for_api(scope, Some(k));
                global
                    .get_private(scope, p)
                    .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
            })
        };

    // Re-entrancy guard: if a hostile Proxy trap calls `Function.prototype.toString`
    // recursively during tag lookup, delegate straight to the original builtin.
    if scope.get_slot::<FpToStringSlot>().is_none() {
        scope.set_slot(FpToStringSlot::default());
    }
    let reentrant = scope
        .get_slot::<FpToStringSlot>()
        .is_some_and(|s| s.in_fp_tostring);
    if reentrant {
        if let Some(orig) = orig_fn
            && let Some(res) = orig.call(scope, this, &[])
        {
            rv.set(res);
        }
        return;
    }

    // Masked host fn? Check strictly via `v8::Private` (never `Symbol.for`, so
    // page JS cannot detect or forge internal tags).
    if let Ok(this_obj) = v8::Local::<v8::Object>::try_from(this) {
        if let Some(slot) = scope.get_slot_mut::<FpToStringSlot>() {
            slot.in_fp_tostring = true;
        }
        let maybe_tag: Option<String> = {
            v8::tc_scope!(let tc, scope);
            v8::String::new(tc, PRIV_NATIVE_TAG).and_then(|pk| {
                let priv_key = v8::Private::for_api(tc, Some(pk));
                this_obj
                    .get_private(tc, priv_key)
                    .filter(|v| v.is_string())
                    .map(|v| v.to_rust_string_lossy(tc))
            })
        };
        if let Some(slot) = scope.get_slot_mut::<FpToStringSlot>() {
            slot.in_fp_tostring = false;
        }
        if let Some(tag) = maybe_tag {
            let s = format!("function {tag}() {{ [native code] }}");
            if let Some(out) = v8::String::new(scope, &s) {
                rv.set(out.into());
                return;
            }
        }
    }

    // Delegate directly to the GENUINE original Function.prototype.toString
    // (captured pre-bootstrap, stored at index 0 of the data Array). V8's
    // builtin already implements ECMA-262 §20.2.3.5 for both callable Proxies
    // and non-callable receivers.
    if let Some(orig) = orig_fn {
        if let Some(res) = orig.call(scope, this, &[]) {
            rv.set(res);
        }
        // If orig.call returns None the exception is already set on the
        // scope (e.g. non-callable `this` → TypeError). Just return.
        return;
    }
    // Last-resort fallback (should be unreachable): anonymous native.
    if let Some(out) = v8::String::new(scope, "function () { [native code] }") {
        rv.set(out.into());
    }
}

/// Install the genuine-native `Function.prototype.toString`, replacing
/// the JS-level patch. `original` must be the builtin captured pre-
/// bootstrap (see `capture_original_fp_tostring`). `native_tag_sym` must
/// be `Symbol.for('__chromia_native__')` captured from the JS environment
/// AFTER bootstrap runs — it is the JS-global-registry symbol that
/// stealth_bootstrap.js uses to tag host functions. Pass `None` only when
/// no bootstrap has run (e.g. child realms before symbol is captured).
/// Run AFTER bootstrap + cleanup, before site/init scripts.
pub fn install_native_fp_tostring(
    scope: &mut v8::PinScope,
    original: &v8::Global<v8::Function>,
    native_tag_sym: Option<&v8::Global<v8::Symbol>>,
) -> bool {
    if !scope
        .get_slot::<FpToStringSlot>()
        .is_some_and(|s| s.tagged_mode)
    {
        return true;
    }
    let orig_local = v8::Local::new(scope, original);

    // Pack [orig, sym] into an Array so the callback can access both.
    // A single FunctionTemplate data slot can hold only one v8::Value,
    // so we use an Array to carry the pair.
    let data_val: v8::Local<v8::Value> = if let Some(sym_g) = native_tag_sym {
        let sym_local = v8::Local::new(scope, sym_g);
        let arr = v8::Array::new(scope, 2);
        // v8::Object::set with integer key — guaranteed stable in all rusty_v8 versions.
        let i0 = v8::Integer::new(scope, 0);
        let i1 = v8::Integer::new(scope, 1);
        arr.set(scope, i0.into(), orig_local.into());
        arr.set(scope, i1.into(), sym_local.into());
        arr.into()
    } else {
        // No symbol yet (child realm created before post-bootstrap capture).
        // Fall back to direct function data; callback will use for_api.
        orig_local.into()
    };

    let tmpl = v8::FunctionTemplate::builder(fp_to_string_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .side_effect_type(v8::SideEffectType::HasNoSideEffect)
        .data(data_val)
        .build(scope);
    if let Some(name) = v8::String::new(scope, "toString") {
        tmpl.set_class_name(name);
    }
    let func = match tmpl.get_function(scope) {
        Some(f) => f,
        None => return false,
    };
    if let Some(name) = v8::String::new(scope, "toString") {
        func.set_name(name);
    }

    // Install on Function.prototype with Chrome's attribute shape:
    // { value, writable:true, enumerable:false, configurable:true }.
    let ctx = scope.get_current_context();
    let global = ctx.global(scope);
    let Some(fkey) = v8::String::new(scope, "Function") else {
        return false;
    };
    let Some(fctor) = global.get(scope, fkey.into()) else {
        return false;
    };
    let Ok(fctor) = v8::Local::<v8::Object>::try_from(fctor) else {
        return false;
    };
    let Some(pkey) = v8::String::new(scope, "prototype") else {
        return false;
    };
    let Some(fproto) = fctor.get(scope, pkey.into()) else {
        return false;
    };
    let Ok(fproto) = v8::Local::<v8::Object>::try_from(fproto) else {
        return false;
    };
    let Some(tskey) = v8::String::new(scope, "toString") else {
        return false;
    };
    // define_own_property with DONT_ENUM (writable+configurable default).
    fproto.define_own_property(
        scope,
        tskey.into(),
        func.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
    true
}

/// Ensure `Function.prototype.toString` in the current realm is authentic.
///
/// Because every Chromia WebIDL surface is a genuine native V8 API function,
/// production realms leave V8's pristine built-in `Function.prototype.toString`
/// untouched (preserving exact native `TypeError` stack frames on
/// `Object.create(fn).toString()`). The tag-lookup wrapper is installed ONLY
/// if [`tag_native_function`] was explicitly called on this isolate.
pub fn install_native_fp_tostring_in_current_context(scope: &mut v8::PinScope) -> bool {
    if scope.get_slot::<FpToStringSlot>().is_none() {
        scope.set_slot(FpToStringSlot::default());
    }
    let need_stack_cb = scope
        .get_slot::<FpToStringSlot>()
        .is_some_and(|s| !s.stack_trace_installed);
    if need_stack_cb {
        scope.set_prepare_stack_trace_callback(chrome_prepare_stack_trace_callback);
        if let Some(slot) = scope.get_slot_mut::<FpToStringSlot>() {
            slot.stack_trace_installed = true;
        }
    }
    if !scope
        .get_slot::<FpToStringSlot>()
        .is_some_and(|s| s.tagged_mode)
    {
        return true;
    }
    install_fp_tostring_wrapper_in_context(scope)
}

fn install_fp_tostring_wrapper_in_context(scope: &mut v8::PinScope) -> bool {
    let global = scope.get_current_context().global(scope);
    if let Some(pk) = v8::String::new(scope, PRIV_FP_TOSTRING_INSTALLED) {
        let p = v8::Private::for_api(scope, Some(pk));
        if global
            .get_private(scope, p)
            .is_some_and(|v| v.is_boolean() && v.boolean_value(scope))
        {
            return true;
        }
    }

    let Some(fkey) = v8::String::new(scope, "Function") else {
        return false;
    };
    let Some(fctor) = global
        .get(scope, fkey.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let Some(pkey) = v8::String::new(scope, "prototype") else {
        return false;
    };
    let Some(fproto) = fctor
        .get(scope, pkey.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let Some(tskey) = v8::String::new(scope, "toString") else {
        return false;
    };

    // Preserve the genuine builtin `Function.prototype.toString` in a
    // cycle-free, snapshot-safe `v8::Private` slot on this realm's `globalThis`
    // (zero `Symbol.for(...)` global registry entries).
    if let Some(ok) = v8::String::new(scope, PRIV_ORIG_FP_TOSTRING) {
        let op = v8::Private::for_api(scope, Some(ok));
        if !global
            .get_private(scope, op)
            .is_some_and(|v| v.is_function())
            && let Some(orig_ts) = fproto
                .get(scope, tskey.into())
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            let _ = global.set_private(scope, op, orig_ts.into());
        }
    }

    if scope.get_slot::<FpToStringSlot>().is_none() {
        scope.set_slot(FpToStringSlot::default());
    }
    let tmpl_global = {
        let existing = scope
            .get_slot::<FpToStringSlot>()
            .and_then(|s| s.tmpl.clone());
        if let Some(g) = existing {
            g
        } else {
            let tmpl = v8::FunctionTemplate::builder(fp_to_string_cb)
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .side_effect_type(v8::SideEffectType::HasNoSideEffect)
                .build(scope);
            if let Some(name) = v8::String::new(scope, "toString") {
                tmpl.set_class_name(name);
            }
            let g = v8::Global::new(scope, tmpl);
            if let Some(slot) = scope.get_slot_mut::<FpToStringSlot>() {
                slot.tmpl = Some(g.clone());
            }
            g
        }
    };

    let tmpl = v8::Local::new(scope, &tmpl_global);
    let Some(func) = tmpl.get_function(scope) else {
        return false;
    };
    if let Some(name) = v8::String::new(scope, "toString") {
        func.set_name(name);
    }
    fproto.define_own_property(
        scope,
        tskey.into(),
        func.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
    if let Some(pk) = v8::String::new(scope, PRIV_FP_TOSTRING_INSTALLED) {
        let p = v8::Private::for_api(scope, Some(pk));
        let t = v8::Boolean::new(scope, true);
        let _ = global.set_private(scope, p, t.into());
    }
    true
}

#[cfg(test)]
#[path = "native_fns_tests.rs"]
mod tests;
