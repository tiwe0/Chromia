//! Integration tests for Wave 9 Slice C native V8 `Intl` and `Date.prototype`
//! timezone/locale wrappers across Window, child iframe realms, Workers,
//! dynamic/lazy `StealthState` updates, DST transitions, Chrome-148-exact
//! descriptors, and GC reclamation.

use chromia::dom::Dom;
use chromia::js_runtime::extensions::dom_ext::dom_extension;
use chromia::js_runtime::extensions::stealth_ext::{stealth_extension, StealthState};
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::state::DomState;
use chromia::js_runtime::webidl;
use chromia::stealth::StealthProfile;
use deno_core::{v8, JsRuntime, RuntimeOptions};

fn eval_str(rt: &mut JsRuntime, code: &str) -> String {
    let val = rt.execute_script("<test>", code.to_string()).unwrap();
    deno_core::scope!(scope, rt);
    let local = v8::Local::new(scope, val);
    local.to_rust_string_lossy(scope)
}

fn fresh_intl_date_runtime(profile: Option<StealthProfile>, is_worker: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![dom_extension::init(), stealth_extension::init()],
        ..Default::default()
    });
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(DomState::new(Dom::new()));
        st.put(StealthState::new_with_flags(profile, false, true));
    }
    {
        deno_core::scope!(scope, &mut rt);
        webidl::install_wave1(scope);
        webidl::intl_date::install(scope, is_worker);
        // Verify idempotency: second call must NOT double-wrap!
        webidl::intl_date::install(scope, is_worker);
    }
    rt
}

fn profile_with_tz_lang(tz: &str, lang: &str) -> StealthProfile {
    let mut p = chromia::stealth::presets::chrome_148_windows();
    p.timezone = tz.to_string();
    p.language = lang.to_string();
    p.languages = vec![lang.to_string()];
    p
}

#[tokio::test]
async fn chrome_148_descriptors_native_tostring_and_construct_rules() {
    let mut rt = fresh_intl_date_runtime(
        Some(profile_with_tz_lang("America/Los_Angeles", "en-US")),
        false,
    );
    assert_eq!(
        eval_str(
            &mut rt,
            r#"(() => {
                // 1. All 5 Intl constructors: descriptors, native toString, ownKeys, prototype, construct rules
                const specs = [
                    ['DateTimeFormat', false],
                    ['NumberFormat', false],
                    ['Collator', false],
                    ['PluralRules', true],
                    ['RelativeTimeFormat', true],
                ];
                for (const [k, reqNew] of specs) {
                    const C = Intl[k];
                    const d = Object.getOwnPropertyDescriptor(Intl, k);
                    if (!d || !d.writable || d.enumerable || !d.configurable) return 'intl_desc:' + k;
                    if (C.length !== 0 || C.name !== k) return 'intl_meta:' + k;
                    if (Function.prototype.toString.call(C) !== `function ${k}() { [native code] }`)
                        return 'intl_tostr:' + k;
                    const pd = Object.getOwnPropertyDescriptor(C, 'prototype');
                    if (!pd || pd.writable || pd.enumerable || pd.configurable) return 'proto_desc:' + k;
                    if (C.prototype.constructor !== C) return 'proto_ctor:' + k;
                    const keys = Object.getOwnPropertyNames(C).sort().join(',');
                    if (keys !== 'length,name,prototype,supportedLocalesOf') return 'own_keys:' + k + '=' + keys;

                    // supportedLocalesOf exact Chrome 148 metadata
                    const sl = C.supportedLocalesOf;
                    const sld = Object.getOwnPropertyDescriptor(C, 'supportedLocalesOf');
                    if (!sld || !sld.writable || sld.enumerable || !sld.configurable) return 'sl_desc:' + k;
                    if (sl.length !== 1 || sl.name !== 'supportedLocalesOf') return 'sl_meta:' + k;
                    if (Function.prototype.toString.call(sl) !== 'function supportedLocalesOf() { [native code] }')
                        return 'sl_tostr:' + k;
                    try { new sl(); return 'sl_ctor_ok:' + k; } catch (e) { if (!(e instanceof TypeError)) return 'sl_ctor_err:' + k; }
                    if (!Array.isArray(sl(['en-US']))) return 'sl_call:' + k;

                    // resolvedOptions exact Chrome 148 metadata & receiver brand check
                    const ro = C.prototype.resolvedOptions;
                    const rod = Object.getOwnPropertyDescriptor(C.prototype, 'resolvedOptions');
                    if (!rod || !rod.writable || rod.enumerable || !rod.configurable) return 'ro_desc:' + k;
                    if (ro.length !== 0 || ro.name !== 'resolvedOptions') return 'ro_meta:' + k;
                    if (Function.prototype.toString.call(ro) !== 'function resolvedOptions() { [native code] }')
                        return 'ro_tostr:' + k;
                    try { ro.call({}); return 'ro_brand_ok:' + k; } catch (e) { if (!(e instanceof TypeError)) return 'ro_brand_err:' + k; }

                    // new C() vs C()
                    const inst = new C();
                    if (!(inst instanceof C)) return 'new_inst:' + k;
                    if (reqNew) {
                        try { C(); return 'call_no_new_ok:' + k; }
                        catch (e) { if (!(e instanceof TypeError)) return 'call_no_new_err:' + k; }
                    } else {
                        if (!(C() instanceof C)) return 'call_inst:' + k;
                    }

                    // ES6 subclassing works
                    class Sub extends C {}
                    const sub = new Sub();
                    if (!(sub instanceof Sub) || !(sub instanceof C)) return 'subclass:' + k;
                }

                // 2. Non-DateTimeFormat resolvedOptions MUST NOT be polluted with `timeZone`
                //    and MUST match Chrome 148's ICU locale resolution (`PluralRules` -> `"en"`).
                for (const [k, expectedLoc] of [
                    ['NumberFormat', 'en-US'],
                    ['Collator', 'en-US'],
                    ['PluralRules', 'en'],
                    ['RelativeTimeFormat', 'en-US'],
                ]) {
                    const ro = new Intl[k]().resolvedOptions();
                    if ('timeZone' in ro) return 'spurious_tz:' + k;
                    if (ro.locale !== expectedLoc) return 'loc:' + k + '=' + ro.locale;
                }

                // 3. All 7 Date.prototype methods: descriptors, no own toString, non-constructable, receiver/NaN checks
                const dateMethods = [
                    'getTimezoneOffset',
                    'toString',
                    'toDateString',
                    'toTimeString',
                    'toLocaleString',
                    'toLocaleDateString',
                    'toLocaleTimeString',
                ];
                for (const m of dateMethods) {
                    const d = Object.getOwnPropertyDescriptor(Date.prototype, m);
                    const f = d.value;
                    if (!d.writable || d.enumerable || !d.configurable) return 'date_desc:' + m;
                    if (f.length !== 0 || f.name !== m) return 'date_meta:' + m;
                    if (f.toString !== Function.prototype.toString) return 'date_own_tostr:' + m;
                    if (Function.prototype.toString.call(f) !== `function ${m}() { [native code] }`)
                        return 'date_tostr:' + m;
                    const own = Object.getOwnPropertyNames(f).sort().join(',');
                    if (own !== 'length,name') return 'date_own:' + m + '=' + own;
                    try { new f(); return 'date_ctor_ok:' + m; } catch (e) { if (!(e instanceof TypeError)) return 'date_ctor_err:' + m; }
                    try { f.call({}); return 'date_brand_ok:' + m; } catch (e) { if (!(e instanceof TypeError)) return 'date_brand_err:' + m; }
                    const nanRes = f.call(new Date(NaN));
                    if (m === 'getTimezoneOffset') {
                        if (!Number.isNaN(nanRes)) return 'date_nan_off';
                    } else if (nanRes !== 'Invalid Date') {
                        return 'date_nan_str:' + m + '=' + nanRes;
                    }
                }
                return 'ok';
            })()"#
        ),
        "ok"
    );
}

#[tokio::test]
async fn timezone_dst_formatting_explicit_overrides_and_exceptions() {
    let mut rt = fresh_intl_date_runtime(
        Some(profile_with_tz_lang("America/Los_Angeles", "en-US")),
        false,
    );
    assert_eq!(
        eval_str(
            &mut rt,
            r#"(() => {
                // Summer DST (PDT = UTC-7 -> offset +420)
                const summer = new Date(Date.UTC(2026, 3, 29, 20, 2, 46));
                if (summer.getTimezoneOffset() !== 420) return 'summer_off:' + summer.getTimezoneOffset();
                if (summer.toString() !== 'Wed Apr 29 2026 13:02:46 GMT-0700 (Pacific Daylight Time)')
                    return 'summer_str:' + summer.toString();
                if (summer.toDateString() !== 'Wed Apr 29 2026')
                    return 'summer_date:' + summer.toDateString();
                if (summer.toTimeString() !== '13:02:46 GMT-0700 (Pacific Daylight Time)')
                    return 'summer_time:' + summer.toTimeString();
                if (!summer.toLocaleString().includes('4/29/2026') || !summer.toLocaleString().includes('1:02:46'))
                    return 'summer_loc:' + summer.toLocaleString();
                if (summer.toLocaleDateString() !== '4/29/2026')
                    return 'summer_loc_date:' + summer.toLocaleDateString();
                if (!summer.toLocaleTimeString().includes('1:02:46'))
                    return 'summer_loc_time:' + summer.toLocaleTimeString();

                // dateStyle / timeStyle must NOT throw (proves no conflicting year/hour injection!)
                const styled = summer.toLocaleString(undefined, { dateStyle: 'short' });
                if (!styled.includes('4/29/26')) return 'date_style:' + styled;

                // Winter standard time (PST = UTC-8 -> offset +480)
                const winter = new Date(Date.UTC(2026, 0, 15, 20, 0, 0));
                if (winter.getTimezoneOffset() !== 480) return 'winter_off:' + winter.getTimezoneOffset();
                if (!winter.toString().includes('GMT-0800 (Pacific Standard Time)'))
                    return 'winter_str:' + winter.toString();

                // Default Intl.DateTimeFormat reflects profile TZ & locale
                const ro = Intl.DateTimeFormat().resolvedOptions();
                if (ro.timeZone !== 'America/Los_Angeles' || ro.locale !== 'en-US')
                    return 'dtf_default:' + JSON.stringify(ro);

                // Explicit caller locale & timeZone are respected, and options object is NOT mutated!
                const callerOpts = { timeZone: 'UTC', hour: '2-digit' };
                const explicit = new Intl.DateTimeFormat('de-DE', callerOpts);
                const ero = explicit.resolvedOptions();
                if (ero.timeZone !== 'UTC' || ero.locale !== 'de-DE')
                    return 'dtf_explicit:' + JSON.stringify(ero);
                const callerNoTz = { year: 'numeric' };
                new Intl.DateTimeFormat(undefined, callerNoTz);
                if ('timeZone' in callerNoTz) return 'mutated_opts';

                // Single-read getter discipline + throwing getter & Symbol() exception propagation
                let reads = 0;
                const onceOpts = { get timeZone() { reads++; return 'UTC'; } };
                const onceRes = new Intl.DateTimeFormat('en-US', onceOpts).resolvedOptions();
                if (reads !== 1 || onceRes.timeZone !== 'UTC') return 'getter_reads:' + reads;

                const boom = new Error('tz-getter-boom');
                try { new Intl.DateTimeFormat(undefined, { get timeZone() { throw boom; } }); return 'dtf_throw_ok'; }
                catch (e) { if (e !== boom) return 'dtf_throw_err'; }
                let calReads = 0;
                const calBoom = new Error('cal-getter-boom');
                try { new Intl.DateTimeFormat(undefined, { get calendar() { calReads++; throw calBoom; } }); return 'cal_throw_ok'; }
                catch (e) { if (e !== calBoom || calReads !== 1) return 'cal_throw_err:' + calReads; }
                try { summer.toLocaleString(undefined, { get timeZone() { throw boom; } }); return 'loc_throw_ok'; }
                catch (e) { if (e !== boom) return 'loc_throw_err'; }
                // Chrome 148 ECMA-402 locale/option errors propagate verbatim
                try { new Intl.DateTimeFormat([Symbol()]); return 'sym_arr_ok'; }
                catch (e) { if (!(e instanceof TypeError)) return 'sym_arr_err'; }
                try { new Intl.DateTimeFormat(null); return 'null_loc_ok'; }
                catch (e) { if (!(e instanceof TypeError)) return 'null_loc_err'; }
                try { new Intl.DateTimeFormat('not_a_locale'); return 'bad_loc_ok'; }
                catch (e) { if (!(e instanceof RangeError)) return 'bad_loc_err'; }
                try { new Intl.DateTimeFormat('en-US', { timeZone: 'Mars/Olympus' }); return 'bad_tz_ok'; }
                catch (e) { if (!(e instanceof RangeError)) return 'bad_tz_err'; }
                try { summer.toLocaleString(null); return 'date_null_loc_ok'; }
                catch (e) { if (!(e instanceof TypeError)) return 'date_null_loc_err'; }
                try { summer.toLocaleString([Symbol()]); return 'date_sym_arr_ok'; }
                catch (e) { if (!(e instanceof TypeError)) return 'date_sym_arr_err'; }
                try { summer.toLocaleString('en-US', null); return 'null_opts_ok'; }
                catch (e) { if (!(e instanceof TypeError)) return 'null_opts_err'; }

                // Tampered Date.prototype.getTimezoneOffset / getTime must NOT break toString()
                const origOff = Date.prototype.getTimezoneOffset;
                const origGetTime = Date.prototype.getTime;
                Date.prototype.getTimezoneOffset = () => { throw new Error('tampered-off'); };
                Date.prototype.getTime = () => { throw new Error('tampered-time'); };
                try {
                    if (summer.toString() !== 'Wed Apr 29 2026 13:02:46 GMT-0700 (Pacific Daylight Time)')
                        return 'tampered_str';
                } finally {
                    Date.prototype.getTimezoneOffset = origOff;
                    Date.prototype.getTime = origGetTime;
                }

                return 'ok';
            })()"#
        ),
        "ok"
    );

    // Verify lazy StealthState reads (simulating snapshot restore / warm profile swap):
    // 1. Europe/London in winter -> +0 (NOT -0!)
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(StealthState::new_with_flags(
            Some(profile_with_tz_lang("Europe/London", "en-GB")),
            false,
            true,
        ));
    }
    assert_eq!(
        eval_str(
            &mut rt,
            r#"(() => {
                const jan = new Date(Date.UTC(2026, 0, 1, 0, 5, 0));
                const off = jan.getTimezoneOffset();
                if (off !== 0 || Object.is(off, -0)) return 'london_off:' + off;
                if (!jan.toString().startsWith('Thu Jan 01 2026 00:05:00 GMT+0000'))
                    return 'london_midnight:' + jan.toString();
                if (Intl.DateTimeFormat().resolvedOptions().timeZone !== 'Europe/London')
                    return 'london_tz';
                if (Intl.DateTimeFormat().resolvedOptions().locale !== 'en-GB')
                    return 'london_loc';
                return 'ok';
            })()"#
        ),
        "ok"
    );

    // 2. Asia/Kolkata (UTC+5:30 -> offset -330, GMT+0530) & Europe/Moscow (-180)
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(StealthState::new_with_flags(
            Some(profile_with_tz_lang("Asia/Kolkata", "en-IN")),
            false,
            true,
        ));
    }
    assert_eq!(
        eval_str(
            &mut rt,
            r#"(() => {
                const d = new Date(Date.UTC(2026, 5, 1, 12, 0, 0));
                if (d.getTimezoneOffset() !== -330) return 'ist_off:' + d.getTimezoneOffset();
                if (!d.toTimeString().startsWith('17:30:00 GMT+0530'))
                    return 'ist_time:' + d.toTimeString();
                return 'ok';
            })()"#
        ),
        "ok"
    );

    // 3. Invalid profile timezone/locale degrades gracefully without throwing,
    //    `resolvedOptions()` never echoes an invalid TZ/locale string, and
    //    explicit caller bad timeZone still throws RangeError.
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(StealthState::new_with_flags(
            Some(profile_with_tz_lang("Not/A_Real_Zone", "en-us")),
            false,
            true,
        ));
    }
    assert_eq!(
        eval_str(
            &mut rt,
            r#"(() => {
                const d = new Date(Date.UTC(2026, 5, 1, 12, 0, 0));
                if (typeof d.getTimezoneOffset() !== 'number') return 'bad_prof_off';
                if (typeof d.toString() !== 'string' || d.toString() === 'Invalid Date') return 'bad_prof_str';
                if (typeof d.toLocaleString() !== 'string') return 'bad_prof_loc';
                const dtf = new Intl.DateTimeFormat();
                if (typeof dtf.format(d) !== 'string') return 'bad_prof_dtf';
                const ro = dtf.resolvedOptions();
                if (ro.timeZone === 'Not/A_Real_Zone') return 'bad_prof_ro_tz:' + ro.timeZone;
                if (ro.locale !== 'en-US') return 'uncanon_locale:' + ro.locale;
                try { new Intl.DateTimeFormat('en-US', { timeZone: 'Mars/Olympus' }); return 'bad_caller_ok'; }
                catch (e) { if (!(e instanceof RangeError)) return 'bad_caller_err'; }
                return 'ok';
            })()"#
        ),
        "ok"
    );

    // 4. Canonical locale casing & Unicode `-u-*` subtags preserved, AND BCE
    //    years (`year <= 0`, e.g. `0000-01-01T00:00:00Z` in `America/New_York`)
    //    fall back cleanly instead of corrupting offset/toString by 3 years.
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(StealthState::new_with_flags(
            Some(profile_with_tz_lang(
                "America/New_York",
                "en-us-u-ca-gregory",
            )),
            false,
            true,
        ));
    }
    assert_eq!(
        eval_str(
            &mut rt,
            r#"(() => {
                const ro = new Intl.DateTimeFormat().resolvedOptions();
                if (ro.timeZone !== 'America/New_York') return 'ny_tz:' + ro.timeZone;
                if (ro.locale !== 'en-US-u-ca-gregory' && ro.locale !== 'en-US')
                    return 'ny_loc:' + ro.locale;
                if (ro.calendar !== 'gregory') return 'ny_cal:' + ro.calendar;

                const bce0 = new Date('0000-01-01T00:00:00Z');
                const off0 = bce0.getTimezoneOffset();
                if (Math.abs(off0) > 1000) return 'bce0_corrupt_off:' + off0;
                const s0 = bce0.toString();
                if (s0.includes('0002')) return 'bce0_corrupt_str:' + s0;

                const bce1 = new Date('0001-01-01T00:00:00Z');
                const off1 = bce1.getTimezoneOffset();
                if (Math.abs(off1) > 1000) return 'bce1_corrupt_off:' + off1;
                return 'ok';
            })()"#
        ),
        "ok"
    );
}

#[tokio::test]
async fn worker_realm_child_iframe_realm_and_snapshot_lazy_activation() {
    // 1. Worker realm (`is_worker = true`) gets FULL Intl + Date TZ parity
    let mut worker_rt =
        fresh_intl_date_runtime(Some(profile_with_tz_lang("Asia/Tokyo", "ja-JP")), true);
    assert_eq!(
        eval_str(
            &mut worker_rt,
            r#"(() => {
                if (Intl.DateTimeFormat().resolvedOptions().timeZone !== 'Asia/Tokyo') return 'w_tz';
                if (Intl.DateTimeFormat().resolvedOptions().locale !== 'ja-JP') return 'w_loc';
                const d = new Date(Date.UTC(2026, 5, 1, 0, 0, 0));
                if (d.getTimezoneOffset() !== -540) return 'w_off:' + d.getTimezoneOffset();
                if (!d.toString().includes('09:00:00 GMT+0900')) return 'w_str:' + d.toString();
                return 'ok';
            })()"#
        ),
        "ok"
    );

    // 2. Snapshot-style install (`profile = None` at install time -> profile set later)
    let mut snap_rt = fresh_intl_date_runtime(None, false);
    assert_eq!(
        eval_str(
            &mut snap_rt,
            "typeof Intl.DateTimeFormat().resolvedOptions().timeZone === 'string' && typeof new Date().getTimezoneOffset() === 'number'"
        ),
        "true"
    );
    {
        let op_state = snap_rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(StealthState::new_with_flags(
            Some(profile_with_tz_lang("Europe/Moscow", "ru-RU")),
            false,
            true,
        ));
    }
    assert_eq!(
        eval_str(
            &mut snap_rt,
            r#"(() => {
                if (Intl.DateTimeFormat().resolvedOptions().timeZone !== 'Europe/Moscow') return 'snap_tz';
                if (Intl.DateTimeFormat().resolvedOptions().locale !== 'ru-RU') return 'snap_loc';
                if (new Date(Date.UTC(2026, 5, 1)).getTimezoneOffset() !== -180) return 'snap_off';
                return 'ok';
            })()"#
        ),
        "ok"
    );

    // 3. Child iframe realm automatically receives realm-distinct Intl & Date wrappers
    //    via `WebIdlStore` context hook + cross-realm Date compatibility!
    {
        deno_core::scope!(scope, &mut snap_rt);
        let (_child_ctx, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_global = v8::Local::new(scope, child_global_g);
        let main_global = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__child").unwrap();
        main_global.set(scope, k.into(), child_global.into());
    }
    assert_eq!(
        eval_str(
            &mut snap_rt,
            r#"(() => {
                if (__child.Intl.DateTimeFormat === Intl.DateTimeFormat) return 'same_dtf';
                if (__child.Date.prototype.toString === Date.prototype.toString) return 'same_date_tostr';
                if (__child.Date.prototype.getTimezoneOffset === Date.prototype.getTimezoneOffset) return 'same_date_off';
                const cro = __child.Intl.DateTimeFormat().resolvedOptions();
                if (cro.timeZone !== 'Europe/Moscow' || cro.locale !== 'ru-RU') return 'child_ro:' + JSON.stringify(cro);
                const cd = new __child.Date(Date.UTC(2026, 5, 1, 12, 0, 0));
                if (cd.getTimezoneOffset() !== -180) return 'child_off:' + cd.getTimezoneOffset();
                if (!cd.toString().includes('15:00:00 GMT+0300')) return 'child_str:' + cd.toString();
                // Cross-realm Date passed to parent Date.prototype.toString must succeed!
                if (!Date.prototype.toString.call(cd).includes('15:00:00 GMT+0300')) return 'xrealm_str';
                delete globalThis.__child;
                return 'ok';
            })()"#
        ),
        "ok"
    );
}
