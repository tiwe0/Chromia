//! Extracted navigation & page-build helpers keeping legacy `page.rs` compact
//! (net Δ `<= 0`) while supporting clean phase telemetry in `perf_profile`.

use crate::event_loop::BrowserEventLoop;
use crate::page_persistence::NavBudget;
use crate::script_runner::ScriptInfo;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Log known anti-bot vendor response markers for post-run observability.
pub(crate) fn log_challenge_response_markers(resp: &crate::net::Response) {
    if let Some(waf) = resp.headers.get("x-amzn-waf-action") {
        tracing::debug!(waf = %waf, url = %resp.url, "[challenge-detect] aws-waf");
    }
    if resp.headers.contains_key("x-datadome") {
        tracing::debug!(url = %resp.url, "[challenge-detect] interstitial-vendor");
    }
    if resp.headers.contains_key("x-wbaas-token") {
        tracing::debug!(url = %resp.url, "[challenge-detect] token-vendor");
    }
    if let Some(v) = resp.headers.get("cf-mitigated") {
        tracing::debug!(value = %v, url = %resp.url, "[challenge-detect] managed-mitigated");
    }
    if let Some(v) = resp.headers.get("cf-ray")
        && matches!(resp.status, 403 | 429 | 498 | 503)
    {
        tracing::debug!(cf_ray = %v, status = resp.status, url = %resp.url, "[challenge-detect] managed");
    }
    if let Some(v) = resp.headers.get("x-iinfo") {
        tracing::debug!(value = %v, url = %resp.url, "[challenge-detect] edge-vendor-a");
    }
    if resp
        .headers
        .get("x-cdn")
        .is_some_and(|v| v.to_ascii_lowercase().contains("imperva"))
    {
        tracing::debug!(url = %resp.url, "[challenge-detect] edge-vendor-a-cdn");
    }
    if let Some(v) = resp.headers.get("x-perimeterx-id") {
        tracing::debug!(value = %v, url = %resp.url, "[challenge-detect] behavior-vendor");
    }
    if let Some(v) = resp.headers.get("x-sucuri-id") {
        tracing::debug!(value = %v, url = %resp.url, "[challenge-detect] edge-vendor-b");
    }
    if let Some(v) = resp.headers.get("x-akamai-transformed") {
        tracing::debug!(value = %v, url = %resp.url, "[challenge-detect] sensor-edge");
    }
    if resp
        .headers
        .iter()
        .any(|(k, _)| k.to_ascii_lowercase().starts_with("x-kpsdk"))
    {
        tracing::debug!(url = %resp.url, "[challenge-detect] script-vendor (x-kpsdk-*)");
    }
    if let Some(v) = resp.headers.get("x-armor-shield-zone") {
        tracing::debug!(value = %v, url = %resp.url, "[challenge-detect] edge-vendor-c");
    }
    if resp
        .headers
        .get("server")
        .is_some_and(|v| v.to_ascii_lowercase().contains("cloudflare"))
        && !resp.headers.contains_key("cf-mitigated")
        && !resp.headers.contains_key("cf-ray")
    {
        tracing::debug!(url = %resp.url, "[challenge-detect] managed-edge");
    }
    if resp
        .headers
        .get("via")
        .is_some_and(|v| v.to_ascii_lowercase().contains("varnish"))
    {
        tracing::debug!(url = %resp.url, "[challenge-detect] cdn-edge (via: varnish)");
    }
}

/// Execute parser-collected `<script>` elements in document order using
/// pre-fetched external payloads, interleaving brief event-loop drains and
/// recording phase telemetry when `CHROMIA_PROFILE` is enabled.
pub(crate) async fn execute_build_scripts(
    event_loop: &mut BrowserEventLoop,
    url: &str,
    scripts: &[ScriptInfo],
    prefetched: &HashMap<usize, String>,
    explicit_budget: Option<&NavBudget>,
) {
    let mut _p_scripts = crate::perf_profile::PhaseGuard::start("build_scripts_loop");
    let mut prof_exec_us = 0u64;
    let mut prof_interleave_us = 0u64;
    let mut prof_ran = 0usize;
    let mut prof_nomodule = 0usize;
    let mut prof_missing = 0usize;
    let mut prof_modules = 0usize;

    for (i, script) in scripts.iter().enumerate() {
        if explicit_budget.is_some_and(|b| b.is_exhausted()) {
            break;
        }
        if script.is_nomodule {
            prof_nomodule += 1;
            continue;
        }
        let code = if script.src.is_some() {
            match prefetched.get(&i) {
                Some(code) => code.clone(),
                None => {
                    prof_missing += 1;
                    tracing::warn!(
                        script_index = i,
                        "Script not prefetched (fetch failed), skipping"
                    );
                    continue;
                }
            }
        } else {
            script.code.clone()
        };

        if code.trim().is_empty() {
            continue;
        }

        let name = script.src.as_deref().unwrap_or(url);
        let sc_prof = crate::perf_profile::ops_enabled();
        let sc_t0 = sc_prof.then(Instant::now);
        let sc_tc0 = if sc_prof {
            crate::perf_profile::thread_cpu_us()
        } else {
            0
        };
        let code_bytes = code.len();

        if script.is_module {
            prof_modules += 1;
            let module_timeout = crate::page_persistence::clamp_optional_budget(
                explicit_budget,
                Duration::from_secs(10),
            );
            crate::page_spa::eval_module_script(
                event_loop,
                url,
                script,
                i,
                code,
                module_timeout,
                "build",
            )
            .await;
        } else {
            crate::page_spa::set_current_script(event_loop, Some(script.node_id));
            if let Err(e) = event_loop.execute_script_with_name(&code, name) {
                tracing::warn!(script = %name, error = %e, "Script execution error");
                #[cfg(feature = "debug")]
                crate::page_diagnostics::record_script_error(event_loop, name, &e);
            }
            crate::page_spa::set_current_script(event_loop, None);
        }

        if let Some(t0) = sc_t0 {
            let w_us = t0.elapsed().as_micros() as u64;
            let c_us = crate::perf_profile::thread_cpu_us().saturating_sub(sc_tc0);
            prof_exec_us += w_us;
            prof_ran += 1;
            let label = script.src.as_deref().unwrap_or("<inline>");
            crate::perf_profile::record_init_script(label, code_bytes, w_us, c_us);
        }

        // Flush console logs for this script.
        {
            let logs = {
                let runtime = event_loop.runtime_mut().inner();
                let state = runtime.op_state();
                let mut state = state.borrow_mut();
                let dom_state = state.borrow_mut::<crate::js_runtime::state::DomState>();
                dom_state.take_console_output()
            };
            for log in logs {
                let prefix = match log.level {
                    crate::js_runtime::state::ConsoleLevel::Log => "[JS LOG]",
                    crate::js_runtime::state::ConsoleLevel::Warn => "[JS WARN]",
                    crate::js_runtime::state::ConsoleLevel::Error => "[JS ERROR]",
                    _ => "[JS INFO]",
                };
                tracing::debug!(
                    level = prefix,
                    message = %log.args.join(" "),
                    "JS console output"
                );
            }
        }

        let step_drain = crate::page_persistence::clamp_optional_budget(
            explicit_budget,
            Duration::from_millis(50),
        );
        let id_t0 = sc_prof.then(Instant::now);
        if !step_drain.is_zero()
            && let Err(e) = event_loop.run_until_idle(step_drain).await
        {
            #[cfg(feature = "debug")]
            crate::page_diagnostics::record_script_error(event_loop, name, &e);
            #[cfg(not(feature = "debug"))]
            let _ = e;
        }
        if let Some(t0) = id_t0 {
            prof_interleave_us += t0.elapsed().as_micros() as u64;
        }
    }

    _p_scripts.set_detail_with(|| {
        format!(
            "ran={prof_ran} mod={prof_modules} nomod={prof_nomodule} miss={prof_missing} exec={:.1}ms drain={:.1}ms",
            prof_exec_us as f64 / 1000.0,
            prof_interleave_us as f64 / 1000.0
        )
    });
}
