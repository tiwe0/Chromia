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

use deno_core::v8;
use std::collections::HashMap;

const NATIVE_TAG: &str = "__chromia_native__";
const PRIV_ORIG_FP_TOSTRING: &str = "__bo_orig_fp_tostring__";
const PRIV_NATIVE_TAG_SYM: &str = "__bo_native_tag_sym__";
const PRIV_FP_TOSTRING_INSTALLED: &str = "__bo_native_fp_tostring_installed__";

/// Isolate-level cache for the shared `Function.prototype.toString` template
/// and re-entrancy guard (zero JS instance `v8::Global` roots).
#[derive(Default)]
struct FpToStringSlot {
    tmpl: Option<v8::Global<v8::FunctionTemplate>>,
    in_fp_tostring: bool,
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
    let ctx = v8::Context::new(scope, v8::ContextOptions::default());
    let parent_tok = scope.get_current_context().get_security_token(scope);
    ctx.set_security_token(parent_tok);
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

    // Extract [orig, sym] from Array data, direct-function data, or (when data
    // is undefined, from the isolate-cached template) from cycle-free
    // `v8::Private` slots on the current realm's `globalThis`.
    let orig_fn: Option<v8::Local<v8::Function>>;
    let tag_sym: Option<v8::Local<v8::Symbol>>;
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(data) {
        orig_fn = arr
            .get_index(scope, 0)
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
        tag_sym = arr
            .get_index(scope, 1)
            .and_then(|v| v8::Local::<v8::Symbol>::try_from(v).ok());
    } else if let Ok(f) = v8::Local::<v8::Function>::try_from(data) {
        orig_fn = Some(f);
        tag_sym = None;
    } else {
        let global = scope.get_current_context().global(scope);
        orig_fn = v8::String::new(scope, PRIV_ORIG_FP_TOSTRING).and_then(|k| {
            let p = v8::Private::for_api(scope, Some(k));
            global
                .get_private(scope, p)
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        });
        tag_sym = v8::String::new(scope, PRIV_NATIVE_TAG_SYM)
            .and_then(|k| {
                let p = v8::Private::for_api(scope, Some(k));
                global
                    .get_private(scope, p)
                    .and_then(|v| v8::Local::<v8::Symbol>::try_from(v).ok())
            })
            .or_else(|| get_js_global_symbol(scope, NATIVE_TAG));
    }

    // Re-entrancy guard: if a hostile Proxy trap calls `Function.prototype.toString`
    // recursively during tag lookup, delegate straight to the original builtin.
    if scope.get_slot::<FpToStringSlot>().is_none() {
        scope.set_slot(FpToStringSlot::default());
    }
    let reentrant = scope
        .get_slot::<FpToStringSlot>()
        .is_some_and(|s| s.in_fp_tostring);
    if reentrant {
        if let Some(orig) = orig_fn {
            if let Some(res) = orig.call(scope, this, &[]) {
                rv.set(res);
            }
        }
        return;
    }

    // Masked host fn? Check via the JS-global-registry Symbol before the
    // is_function() guard, so Proxy-wrapped tagged objects also stringify.
    if let Ok(this_obj) = v8::Local::<v8::Object>::try_from(this) {
        if let Some(slot) = scope.get_slot_mut::<FpToStringSlot>() {
            slot.in_fp_tostring = true;
        }
        let maybe_tag: Option<String> = {
            v8::tc_scope!(let tc, scope);
            let sym_opt = tag_sym.or_else(|| {
                v8::String::new(tc, NATIVE_TAG).map(|key| v8::Symbol::for_api(tc, key))
            });
            if let Some(sym) = sym_opt {
                if this_obj.has_own_property(tc, sym.into()) == Some(true) {
                    this_obj
                        .get(tc, sym.into())
                        .filter(|v| v.is_string())
                        .map(|v| v.to_rust_string_lossy(tc))
                } else {
                    None
                }
            } else {
                None
            }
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

    // Some scripts wrap DOM functions in Proxies and call
    // Function.prototype.toString on them. V8's original FP.toString throws
    // "requires that 'this' be a Function" for Proxy objects even when the
    // Proxy wraps a function (V8 checks the JSReceiver type directly, not
    // [[Call]]). Real Chrome returns a native string here; pre-detect
    // callable Proxies and do the same.
    if this.is_proxy() {
        if let Ok(proxy) = v8::Local::<v8::Proxy>::try_from(this) {
            let target = proxy.get_target(scope);
            if target.is_function() {
                let name = v8::Local::<v8::Object>::try_from(target)
                    .ok()
                    .and_then(|to| {
                        v8::String::new(scope, "name")
                            .and_then(|k| to.get(scope, k.into()))
                            .map(|nv| nv.to_rust_string_lossy(scope))
                    })
                    .unwrap_or_default();
                let s = format!("function {name}() {{ [native code] }}");
                if let Some(out) = v8::String::new(scope, &s) {
                    rv.set(out.into());
                }
                return;
            }
        }
    }

    // Delegate to the GENUINE original Function.prototype.toString
    // (captured pre-bootstrap, stored at index 0 of the data Array).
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

/// Idempotently install the genuine-native `Function.prototype.toString` in the
/// current realm (Window, Dedicated/Shared Worker, or child iframe) with zero
/// JS `eval`, zero instance `v8::Global` GC-cycle roots, and zero per-realm
/// `v8::FunctionTemplate` leaks.
pub fn install_native_fp_tostring_in_current_context(scope: &mut v8::PinScope) -> bool {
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

    // Preserve the genuine builtin `Function.prototype.toString` and the JS
    // global symbol `Symbol.for('__chromia_native__')` in cycle-free,
    // snapshot-safe `v8::Private` slots on this realm's `globalThis`.
    if let Some(ok) = v8::String::new(scope, PRIV_ORIG_FP_TOSTRING) {
        let op = v8::Private::for_api(scope, Some(ok));
        if !global
            .get_private(scope, op)
            .is_some_and(|v| v.is_function())
        {
            if let Some(orig_ts) = fproto
                .get(scope, tskey.into())
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
            {
                let _ = global.set_private(scope, op, orig_ts.into());
            }
        }
    }
    if let Some(sk) = v8::String::new(scope, PRIV_NATIVE_TAG_SYM) {
        let sp = v8::Private::for_api(scope, Some(sk));
        if !global.get_private(scope, sp).is_some_and(|v| v.is_symbol()) {
            if let Some(sym) = get_js_global_symbol(scope, NATIVE_TAG) {
                let _ = global.set_private(scope, sp, sym.into());
            }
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
mod tests {
    use super::*;
    use deno_core::{JsRuntime, RuntimeOptions};

    /// Verifies that `proxy.get_prototype()` returns the inner global (not
    /// Window.prototype), and that `create_data_property` on the inner global
    /// creates properties visible from INSIDE the child realm via script eval.
    /// Also tests that calling `set_prototype()` on the proxy (as done by
    /// `op_create_child_realm`) doesn't change what `get_prototype()` returns.
    #[test]
    fn verify_inner_global_property_visibility() {
        let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();
        let mut rt = JsRuntime::new(RuntimeOptions::default());
        let main_ctx = rt.main_context();
        v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);

        let child_ctx = v8::Context::new(scope, v8::ContextOptions::default());
        {
            let cs = &mut v8::ContextScope::new(scope, child_ctx);

            // Simulate what op_create_child_realm does: set a Window prototype
            let window_proto_src = v8::String::new(cs, "(function Window(){}).prototype").unwrap();
            let window_proto_script = v8::Script::compile(cs, window_proto_src, None).unwrap();
            let window_proto_val = window_proto_script.run(cs).unwrap();

            let proxy = child_ctx.global(cs);
            proxy.set_prototype(cs, window_proto_val); // mimic op_create_child_realm

            // Now get inner global via get_prototype (must still be inner global, not window_proto)
            let proto_after = proxy
                .get_prototype(cs)
                .expect("proxy must have a prototype");
            let inner = v8::Local::<v8::Object>::try_from(proto_after)
                .expect("prototype after set_prototype must still be an Object (inner global)");

            // The inner global must NOT be the window_proto we set
            // (set_prototype sets inner_global's [[Prototype]], not the proxy's)
            let inner_hash = inner.get_identity_hash();
            let proxy_hash = proxy.get_identity_hash();
            assert_ne!(
                inner_hash, proxy_hash,
                "inner global must differ from proxy"
            );

            let key = v8::String::new(cs, "__testProp__").unwrap();
            let val = v8::Integer::new(cs, 42);
            inner.create_data_property(cs, key.into(), val.into());

            // Property must be readable from inside the realm via eval
            let src = v8::String::new(cs, "typeof __testProp__ + ':' + __testProp__").unwrap();
            let script = v8::Script::compile(cs, src, None).unwrap();
            let res = script.run(cs).unwrap().to_rust_string_lossy(cs);
            assert_eq!(res, "number:42",
                "inner-global property must be visible inside realm after set_prototype; got: {res}");
        }
    }

    /// Proves the child-realm PRIMITIVE: a raw `v8::Context::new` child
    /// in the same isolate has its OWN genuine native intrinsics
    /// (`[native code]`, correct ctor names) and a global object
    /// distinct from the parent — i.e. exactly what real Chrome exposes
    /// for `iframe.contentWindow` (real realm, NOT a Proxy, NOT
    /// parent-aliased). Foundation for the _getIframeWindow wiring.
    #[test]
    fn child_realm_has_genuine_native_intrinsics() {
        let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();
        let mut rt = JsRuntime::new(RuntimeOptions::default());
        let main_ctx = rt.main_context();
        v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);

        // Parent realm Object identity (for distinctness check).
        let parent_obj_hash = {
            let g = scope.get_current_context().global(scope);
            let k = v8::String::new(scope, "Object").unwrap();
            let o = g.get(scope, k.into()).unwrap();
            v8::Local::<v8::Object>::try_from(o)
                .unwrap()
                .get_identity_hash()
        };

        let (ctx_g, _glob_g) = create_child_realm(scope).expect("child realm created");

        let ctx = v8::Local::new(scope, &ctx_g);
        let cs = &mut v8::ContextScope::new(scope, ctx);

        // Run a probe IN the child realm.
        let src = v8::String::new(
            cs,
            "JSON.stringify({\
               objTS: Function.prototype.toString.call(Object),\
               fnName: Function.name,\
               objName: Object.name,\
               arrTS: Array.prototype.slice.toString(),\
               typeofWin: typeof globalThis,\
               isProxyish: (function(){try{return String(globalThis).indexOf('Proxy')>=0}catch(e){return 'err'}})()\
             })",
        )
        .unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        let res = script.run(cs).unwrap();
        let json = res.to_rust_string_lossy(cs);

        // Child intrinsics must be GENUINE natives.
        assert!(
            json.contains("function Object() { [native code] }"),
            "child Object must be a real native, got: {json}"
        );
        assert!(
            json.contains("function slice() { [native code] }"),
            "child Array.prototype.slice must be native, got: {json}"
        );
        assert!(
            json.contains("\"objName\":\"Object\""),
            "child Object.name must be 'Object', got: {json}"
        );

        // Child global Object must be a DISTINCT object from parent's.
        let child_obj_hash = {
            let g = ctx.global(cs);
            let k = v8::String::new(cs, "Object").unwrap();
            let o = g.get(cs, k.into()).unwrap();
            v8::Local::<v8::Object>::try_from(o)
                .unwrap()
                .get_identity_hash()
        };
        assert_ne!(
            parent_obj_hash, child_obj_hash,
            "child realm Object must be realm-distinct from parent \
             (real per-frame realm, not parent-aliased)"
        );
    }

    /// Verifies Fix A (Symbol registry): `install_native_fp_tostring` with the
    /// JS-global-registry Symbol returns `function <tag>() { [native code] }`
    /// for tagged functions, instead of falling through to the wrong registry.
    ///
    /// This is the regression test for the v8::Symbol::for_global vs
    /// Symbol::For bug: `for_global` uses the API registry (Symbol::ForApi),
    /// not the JS global registry (Symbol::For). Tags set via Symbol.for() in
    /// JS are INVISIBLE to for_global lookups.
    #[test]
    fn native_fp_tostring_uses_js_symbol_registry() {
        use deno_core::JsRuntime;

        let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();
        let mut rt = JsRuntime::new(RuntimeOptions::default());

        // Capture original FP.toString (pre-bootstrap).
        let orig_g = {
            let main_ctx = rt.main_context();
            v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
            capture_original_fp_tostring(scope).expect("capture original")
        };

        // Simulate bootstrap: set Symbol.for('__chromia_native__') tag on a function.
        rt.execute_script(
            "<test>",
            r#"
                const _nativeTag = Symbol.for('__chromia_native__');
                function myTaggedFn() {}
                Object.defineProperty(myTaggedFn, _nativeTag, { value: 'myTaggedFn', configurable: true });
                globalThis.__testFn = myTaggedFn;
            "#,
        )
        .expect("setup script");

        // Capture Symbol.for('__chromia_native__') from JS environment.
        let native_tag_sym_g: Option<v8::Global<v8::Symbol>> = {
            let main_ctx = rt.main_context();
            v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
            let src = v8::String::new(scope, "Symbol.for('__chromia_native__')").unwrap();
            let script = v8::Script::compile(scope, src, None).unwrap();
            let val = script.run(scope).unwrap();
            let sym = v8::Local::<v8::Symbol>::try_from(val).ok().unwrap();
            Some(v8::Global::new(scope, sym))
        };

        // Install native FP.toString with the correct symbol.
        {
            let main_ctx = rt.main_context();
            v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
            install_native_fp_tostring(scope, &orig_g, native_tag_sym_g.as_ref());
        }

        // Test: FP.toString.call(myTaggedFn) should return tagged string.
        let s = rt
            .execute_script(
                "<test>",
                "Function.prototype.toString.call(globalThis.__testFn)",
            )
            .map(|v| {
                let main_ctx = rt.main_context();
                v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
                let local = v8::Local::new(scope, &v);
                local.to_rust_string_lossy(scope)
            })
            .expect("eval");
        assert_eq!(
            s, "function myTaggedFn() { [native code] }",
            "tagged function should return native-code string; got: {s}"
        );

        // Test: FP.toString.call(Array.prototype.slice) should also work
        // (real native - should return native string via orig delegation).
        let s2 = rt
            .execute_script(
                "<test>",
                "Function.prototype.toString.call(Array.prototype.slice)",
            )
            .map(|v| {
                let main_ctx = rt.main_context();
                v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
                let local = v8::Local::new(scope, &v);
                local.to_rust_string_lossy(scope)
            })
            .expect("eval2");
        assert!(
            s2.contains("[native code]"),
            "real native should return [native code]; got: {s2}"
        );
    }

    #[test]
    fn native_fp_tostring_in_current_context_zero_eval_and_reentrant_safe() {
        let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();
        let mut rt = JsRuntime::new(RuntimeOptions::default());
        {
            let main_ctx = rt.main_context();
            v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
            assert!(install_native_fp_tostring_in_current_context(scope));
            assert!(install_native_fp_tostring_in_current_context(scope));
        }
        let out = rt
            .execute_script(
                "<test>",
                r#"(() => {
                    const sym = Symbol.for('__chromia_native__');
                    function userFn() { return 7; }
                    function taggedFn() { return 8; }
                    taggedFn[sym] = 'taggedFn';
                    const p = new Proxy(function prox() {}, {
                        get(t, k, r) {
                            if (k === sym) return Function.prototype.toString.call(p);
                            return Reflect.get(t, k, r);
                        }
                    });
                    return JSON.stringify({
                        selfStr: Function.prototype.toString.call(Function.prototype.toString),
                        userStr: Function.prototype.toString.call(userFn),
                        tagStr: Function.prototype.toString.call(taggedFn),
                        proxyOk: typeof Function.prototype.toString.call(p) === 'string',
                    });
                })()"#,
            )
            .map(|v| {
                let main_ctx = rt.main_context();
                v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
                v8::Local::new(scope, &v).to_rust_string_lossy(scope)
            })
            .expect("eval");
        assert!(
            out.contains("\"selfStr\":\"function toString() { [native code] }\""),
            "got: {out}"
        );
        assert!(out.contains("return 7;"), "user source lost: {out}");
        assert!(
            out.contains("\"tagStr\":\"function taggedFn() { [native code] }\""),
            "tag broken: {out}"
        );
        assert!(out.contains("\"proxyOk\":true"), "reentrant proxy: {out}");
    }
}
