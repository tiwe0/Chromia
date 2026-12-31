//! Unit tests for `native_fns` (child realm intrinsics, Chrome-exact
//! `Error.stack` formatting, and opt-in `v8::Private` native-function tagging).

use super::*;
use deno_core::{JsRuntime, RuntimeOptions};

#[test]
fn verify_inner_global_property_visibility() {
    let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);

    let child_ctx = v8::Context::new(scope, v8::ContextOptions::default());
    {
        let cs = &mut v8::ContextScope::new(scope, child_ctx);

        let window_proto_src = v8::String::new(cs, "(function Window(){}).prototype").unwrap();
        let window_proto_script = v8::Script::compile(cs, window_proto_src, None).unwrap();
        let window_proto_val = window_proto_script.run(cs).unwrap();

        let proxy = child_ctx.global(cs);
        proxy.set_prototype(cs, window_proto_val);

        let proto_after = proxy
            .get_prototype(cs)
            .expect("proxy must have a prototype");
        let inner = v8::Local::<v8::Object>::try_from(proto_after)
            .expect("prototype after set_prototype must still be an Object (inner global)");

        assert_ne!(
            inner.get_identity_hash(),
            proxy.get_identity_hash(),
            "inner global must differ from proxy"
        );

        let key = v8::String::new(cs, "__testProp__").unwrap();
        let val = v8::Integer::new(cs, 42);
        inner.create_data_property(cs, key.into(), val.into());

        let src = v8::String::new(cs, "typeof __testProp__ + ':' + __testProp__").unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        let res = script.run(cs).unwrap().to_rust_string_lossy(cs);
        assert_eq!(res, "number:42");
    }
}

#[test]
fn child_realm_has_genuine_native_intrinsics() {
    let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);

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
    let json = script.run(cs).unwrap().to_rust_string_lossy(cs);

    assert!(
        json.contains("function Object() { [native code] }"),
        "got: {json}"
    );
    assert!(
        json.contains("function slice() { [native code] }"),
        "got: {json}"
    );
    assert!(json.contains("\"objName\":\"Object\""), "got: {json}");

    let child_obj_hash = {
        let g = ctx.global(cs);
        let k = v8::String::new(cs, "Object").unwrap();
        let o = g.get(cs, k.into()).unwrap();
        v8::Local::<v8::Object>::try_from(o)
            .unwrap()
            .get_identity_hash()
    };
    assert_ne!(parent_obj_hash, child_obj_hash);
}

#[test]
fn chrome_stack_trace_preserves_native_tostring_frame() {
    let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
        assert!(install_native_fp_tostring_in_current_context(scope));
    }
    let out = rt
        .execute_script(
            "<anonymous>",
            r#"(() => {
                let s1 = '', s2 = '';
                try { Object.create(Math.sin).toString(); } catch (e) { s1 = e.stack; }
                try { Function.prototype.toString.call(Object.create(Math.sin)); } catch (e) { s2 = e.stack; }
                return JSON.stringify({
                    top1: s1.split('\n')[1].trim(),
                    top2: s2.split('\n')[1].trim(),
                    hasZero: s1.includes(':0:0') || s2.includes(':0:0'),
                    hasPstProp: 'prepareStackTrace' in Error,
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
        out.contains("at Object.toString (<anonymous>)")
            || out.contains("at Function.toString (<anonymous>)"),
        "expected native V8 frame, got: {out}"
    );
    assert!(
        out.contains("\"hasZero\":false"),
        "unexpected :0:0 in {out}"
    );
    assert!(
        out.contains("\"hasPstProp\":false"),
        "unexpected Error.prepareStackTrace: {out}"
    );
}

#[test]
fn native_fp_tostring_uses_private_tag_without_symbol_leak() {
    let _tokio_guard = crate::js_runtime::runtime::ensure_tokio_context();
    let mut rt = JsRuntime::new(RuntimeOptions::default());

    let orig_g = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
        capture_original_fp_tostring(scope).expect("capture original")
    };

    rt.execute_script(
        "<test>",
        r#"
            function myTaggedFn() { return 1; }
            globalThis.__testFn = myTaggedFn;
        "#,
    )
    .expect("setup script");

    {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
        let global = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__testFn").unwrap();
        let fn_obj = global
            .get(scope, k.into())
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .unwrap();
        tag_native_function(scope, fn_obj, "myTaggedFn");
        install_native_fp_tostring(scope, &orig_g, None);
    }

    let s = rt
        .execute_script(
            "<test>",
            "Function.prototype.toString.call(globalThis.__testFn)",
        )
        .map(|v| {
            let main_ctx = rt.main_context();
            v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
            v8::Local::new(scope, &v).to_rust_string_lossy(scope)
        })
        .expect("eval");
    assert_eq!(s, "function myTaggedFn() { [native code] }");

    let sym_count = rt
        .execute_script(
            "<test>",
            "String(Object.getOwnPropertySymbols(globalThis.__testFn).length)",
        )
        .map(|v| {
            let main_ctx = rt.main_context();
            v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
            v8::Local::new(scope, &v).to_rust_string_lossy(scope)
        })
        .expect("sym count");
    assert_eq!(sym_count, "0");

    let s2 = rt
        .execute_script(
            "<test>",
            "Function.prototype.toString.call(Array.prototype.slice)",
        )
        .map(|v| {
            let main_ctx = rt.main_context();
            v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
            v8::Local::new(scope, &v).to_rust_string_lossy(scope)
        })
        .expect("eval2");
    assert!(s2.contains("[native code]"), "got: {s2}");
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
    rt.execute_script(
        "<test>",
        "function taggedFn() { return 8; } globalThis.__privTagged = taggedFn;",
    )
    .expect("setup");
    {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(let scope, rt.v8_isolate(), &main_ctx);
        let global = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__privTagged").unwrap();
        let obj = global
            .get(scope, k.into())
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .unwrap();
        tag_native_function(scope, obj, "taggedFn");
    }
    let out = rt
        .execute_script(
            "<test>",
            r#"(() => {
                function userFn() { return 7; }
                const p = new Proxy(function prox() {}, {
                    get(t, k, r) {
                        return Reflect.get(t, k, r);
                    }
                });
                return JSON.stringify({
                    selfStr: Function.prototype.toString.call(Function.prototype.toString),
                    userStr: Function.prototype.toString.call(userFn),
                    tagStr: Function.prototype.toString.call(globalThis.__privTagged),
                    symLen: Object.getOwnPropertySymbols(globalThis.__privTagged).length,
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
        "got: {out}"
    );
    assert!(out.contains("\"symLen\":0"), "symbol leaked: {out}");
    assert!(out.contains("\"proxyOk\":true"), "reentrant proxy: {out}");
}
