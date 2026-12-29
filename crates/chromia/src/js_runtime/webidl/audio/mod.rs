//! Native V8 WebIDL Web Audio API interfaces (15 interfaces + Window-only
//! `webkitAudioContext` and `webkitOfflineAudioContext` aliases, all
//! `[Exposed=Window]` only).
//!
//! Preserves bit-identical Blink/Chrome audio fingerprint calibration
//! (`seed=0` baseline `124.04347527516074`, per-seed stealth jitter,
//! `sampleRate`/`baseLatency`/`outputLatency` formulas) directly via Rust
//! `audio_ext` DSP helpers and `StealthState` in `OpState`.

pub(crate) mod analyser;
pub(crate) mod biquad;
pub(crate) mod buffer;
pub(crate) mod context;
pub(crate) mod nodes;
pub(crate) mod offline;
pub(crate) mod param;
pub(crate) mod sources;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::define_alias_on_global;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{JsRuntime, v8};

/// Register and install all 15 native Web Audio interfaces and Window aliases
/// (`webkitAudioContext`, `webkitOfflineAudioContext`) on Window realms.
/// No-op when `is_worker == true`.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }

    buffer::install(scope);
    param::install(scope);
    nodes::install(scope);
    sources::install(scope);
    biquad::install(scope);
    analyser::install(scope);
    context::install(scope);
    offline::install(scope);

    install_webkit_aliases(scope);
    WebIdlStore::register_context_hook(scope, install_webkit_aliases);
}

fn install_webkit_aliases(scope: &mut v8::PinScope) {
    define_alias_on_global(scope, "webkitAudioContext", InterfaceId::AudioContext);
    define_alias_on_global(
        scope,
        "webkitOfflineAudioContext",
        InterfaceId::OfflineAudioContext,
    );
}

/// Read `(sample_rate, audio_seed_u64, base_latency, output_latency)` directly
/// from `StealthState.profile` in `OpState` using the exact deterministic
/// formulas calibrated for Chrome hardware fingerprints.
pub(crate) fn read_profile_audio_metrics(scope: &mut v8::PinScope) -> (f64, Option<u64>, f64, f64) {
    let (sample_rate, seed_opt) = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        op_state
            .try_borrow::<StealthState>()
            .and_then(|s| s.profile.as_ref())
            .map(|p| {
                let sr = if p.audio_sample_rate > 0 {
                    f64::from(p.audio_sample_rate)
                } else {
                    44_100.0
                };
                (sr, Some(p.audio_seed))
            })
            .unwrap_or((44_100.0, None))
    };

    let base_bits = seed_opt.map(|s| (s & 0x3ff) as f64).unwrap_or(512.0);
    let base_raw = 0.005 + (base_bits / 1023.0) * 0.025;
    let base_latency = (base_raw * 1000.0).round() / 1000.0;

    let out_bits = seed_opt
        .map(|s| ((s >> 10) & 0x3ff) as f64)
        .unwrap_or(512.0);
    let out_raw = base_latency + 0.005 + (out_bits / 1023.0) * 0.025;
    let output_latency = (out_raw * 1000.0).round() / 1000.0;

    (sample_rate, seed_opt, base_latency, output_latency)
}

/// Read exact 32-bit truncated `audio_seed` from `StealthState.profile` (0 when
/// no stealth profile is installed, matching the `seed=0` Chrome reference).
pub(crate) fn read_profile_audio_seed_i32(scope: &mut v8::PinScope) -> i32 {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .map(|p| p.audio_seed as u32 as i32)
        .unwrap_or(0)
}
