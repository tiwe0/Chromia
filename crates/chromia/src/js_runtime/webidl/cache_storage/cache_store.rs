//! Pure-POD `CacheStorage` backing store, request/options parsing, Vary/URL
//! matching, and native `Request`/`Response` reconstruction helpers.

use crate::js_runtime::webidl::builder::{
    get_prop, to_rust_string, try_get_opt_bool, try_get_opt_string, v8_str,
};
use crate::js_runtime::webidl::store::{
    InterfaceId, NativeResponseSnapshot, NativeResponseSpec, WebIdlStore,
};
use deno_core::v8;
use std::collections::HashMap;
use url::Url;

pub(super) const MAX_CACHE_TOTAL_BYTES: usize = 64 * 1024 * 1024;
pub(super) const MAX_CACHE_ENTRIES: usize = 10_000;

#[derive(Clone)]
pub(super) struct CachedRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone)]
pub(super) struct CachedResponse {
    pub resp_type: String,
    pub url: String,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Clone)]
pub(super) struct CachedEntry {
    pub request: CachedRequest,
    pub response: CachedResponse,
    pub approx_bytes: usize,
}

pub(super) struct NamedCache {
    pub name: String,
    pub entries: Vec<CachedEntry>,
}

pub(super) struct PendingAddBatch {
    pub cache_name: String,
    pub requests: Vec<CachedRequest>,
    pub responses: Vec<Option<CachedResponse>>,
}

/// Pure-POD per-isolate `CacheStorage` backing store (insertion-ordered).
#[derive(Default)]
pub(crate) struct CacheStoreState {
    pub(super) is_worker: bool,
    pub(super) caches: Vec<NamedCache>,
    pub(super) total_bytes: usize,
    pub(super) total_entries: usize,
    next_token: u64,
    pub(super) pending_puts: HashMap<u64, (String, CachedRequest, CachedResponse)>,
    pub(super) pending_batches: HashMap<u64, PendingAddBatch>,
}

impl CacheStoreState {
    pub(super) fn alloc_token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1).max(1);
        self.next_token
    }

    pub(super) fn find_cache(&self, name: &str) -> Option<&NamedCache> {
        self.caches.iter().find(|c| c.name == name)
    }

    pub(super) fn find_cache_mut(&mut self, name: &str) -> Option<&mut NamedCache> {
        self.caches.iter_mut().find(|c| c.name == name)
    }

    pub(super) fn open_or_create(&mut self, name: &str) {
        if !self.caches.iter().any(|c| c.name == name) {
            self.caches.push(NamedCache {
                name: name.to_string(),
                entries: Vec::new(),
            });
        }
    }

    pub(super) fn delete_cache(&mut self, name: &str) -> bool {
        if let Some(idx) = self.caches.iter().position(|c| c.name == name) {
            let removed = self.caches.remove(idx);
            let freed_bytes: usize = removed.entries.iter().map(|e| e.approx_bytes).sum();
            self.total_bytes = self.total_bytes.saturating_sub(freed_bytes);
            self.total_entries = self.total_entries.saturating_sub(removed.entries.len());
            true
        } else {
            false
        }
    }

    pub(super) fn put_entry(
        &mut self,
        cache_name: &str,
        entry: CachedEntry,
    ) -> Result<(), &'static str> {
        self.open_or_create(cache_name);
        let Some(cache_idx) = self.caches.iter().position(|c| c.name == cache_name) else {
            return Ok(());
        };
        let norm_url = strip_fragment(&entry.request.url);
        let existing_idx = self.caches[cache_idx].entries.iter().position(|e| {
            e.request.method.eq_ignore_ascii_case(&entry.request.method)
                && strip_fragment(&e.request.url) == norm_url
        });
        let replaced_bytes = existing_idx
            .map(|i| self.caches[cache_idx].entries[i].approx_bytes)
            .unwrap_or(0);
        let added_entries = usize::from(existing_idx.is_none());
        let new_total_bytes = self
            .total_bytes
            .saturating_sub(replaced_bytes)
            .saturating_add(entry.approx_bytes);
        if new_total_bytes > MAX_CACHE_TOTAL_BYTES
            || self.total_entries + added_entries > MAX_CACHE_ENTRIES
        {
            return Err("Cache storage quota exceeded.");
        }
        self.total_bytes = new_total_bytes;
        self.total_entries += added_entries;
        if let Some(i) = existing_idx {
            self.caches[cache_idx].entries[i] = entry;
        } else {
            self.caches[cache_idx].entries.push(entry);
        }
        Ok(())
    }

    pub(super) fn put_batch(
        &mut self,
        cache_name: &str,
        entries: Vec<CachedEntry>,
    ) -> Result<(), &'static str> {
        if entries.is_empty() {
            return Ok(());
        }
        // Compute net byte and entry deltas across the entire batch before
        // mutating `self.caches` so quota errors leave the cache untouched.
        let mut simulated: HashMap<(String, String), usize> = self
            .find_cache(cache_name)
            .map(|c| {
                c.entries
                    .iter()
                    .map(|e| {
                        (
                            (
                                e.request.method.to_ascii_uppercase(),
                                strip_fragment(&e.request.url).to_string(),
                            ),
                            e.approx_bytes,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut sim_bytes = self.total_bytes;
        let mut sim_entries = self.total_entries;
        for entry in &entries {
            let key = (
                entry.request.method.to_ascii_uppercase(),
                strip_fragment(&entry.request.url).to_string(),
            );
            if let Some(prev_bytes) = simulated.insert(key, entry.approx_bytes) {
                sim_bytes = sim_bytes
                    .saturating_sub(prev_bytes)
                    .saturating_add(entry.approx_bytes);
            } else {
                sim_bytes = sim_bytes.saturating_add(entry.approx_bytes);
                sim_entries += 1;
            }
        }
        if sim_bytes > MAX_CACHE_TOTAL_BYTES || sim_entries > MAX_CACHE_ENTRIES {
            return Err("Cache storage quota exceeded.");
        }
        for entry in entries {
            self.put_entry(cache_name, entry)?;
        }
        Ok(())
    }

    pub(super) fn clear(&mut self) {
        self.caches.clear();
        self.total_bytes = 0;
        self.total_entries = 0;
        self.pending_puts.clear();
        self.pending_batches.clear();
    }
}

pub(super) fn validate_cacheable_request(req: &CachedRequest, op: &str) -> Result<(), String> {
    let scheme = Url::parse(&req.url)
        .map(|u| u.scheme().to_string())
        .unwrap_or_default();
    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "Failed to execute '{op}' on 'Cache': Request scheme '{scheme}' is unsupported"
        ));
    }
    if !req.method.eq_ignore_ascii_case("GET") {
        return Err(format!(
            "Failed to execute '{op}' on 'Cache': Request method '{}' is unsupported",
            req.method
        ));
    }
    Ok(())
}

pub(super) fn validate_cacheable_response(
    snap: &NativeResponseSnapshot,
    op: &str,
    require_ok: bool,
) -> Result<(), String> {
    if require_ok && !(200..300).contains(&snap.status) {
        return Err(format!(
            "Failed to execute '{op}' on 'Cache': Request failed (HTTP {})",
            snap.status
        ));
    }
    if snap.status == 206 {
        return Err(format!(
            "Failed to execute '{op}' on 'Cache': Partial response (status code 206) is unsupported"
        ));
    }
    if header_value_ci(&snap.headers, "vary")
        .split(',')
        .any(|v| v.trim() == "*")
    {
        return Err(format!(
            "Failed to execute '{op}' on 'Cache': Vary header contains *"
        ));
    }
    if snap.body_used {
        return Err(format!(
            "Failed to execute '{op}' on 'Cache': Response body is already used"
        ));
    }
    Ok(())
}

pub(super) fn make_cached_entry(req: CachedRequest, resp: CachedResponse) -> CachedEntry {
    let approx_bytes = req.url.len()
        + resp.body.as_ref().map_or(0, Vec::len)
        + resp
            .headers
            .iter()
            .map(|(k, v)| k.len() + v.len())
            .sum::<usize>();
    CachedEntry {
        request: req,
        response: resp,
        approx_bytes,
    }
}

#[derive(Default)]
pub(super) struct CacheQueryOpts {
    pub ignore_search: bool,
    pub ignore_method: bool,
    pub ignore_vary: bool,
    pub cache_name: Option<String>,
}

/// Live byte usage of the isolate's `CacheStorage` for `StorageManager.estimate()`.
pub(crate) fn estimated_cache_bytes(scope: &v8::PinScope) -> u64 {
    WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope)
        .map(|rc| rc.borrow().total_bytes as u64)
        .unwrap_or(0)
}

pub(super) fn reset_store(scope: &v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope) {
        rc.borrow_mut().clear();
    }
}

pub(super) fn strip_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

fn strip_search_and_fragment(url: &str) -> &str {
    let no_frag = strip_fragment(url);
    no_frag.split('?').next().unwrap_or(no_frag)
}

fn current_base_url(scope: &mut v8::PinScope) -> Option<Url> {
    let global = scope.get_current_context().global(scope);
    let loc = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let href = get_prop(scope, loc, "href").and_then(|v| to_rust_string(scope, v))?;
    Url::parse(&href).ok()
}

fn resolve_request_url(scope: &mut v8::PinScope, raw: &str) -> Result<Url, String> {
    if let Ok(u) = Url::parse(raw) {
        return Ok(u);
    }
    if let Some(base) = current_base_url(scope)
        && let Ok(joined) = base.join(raw)
    {
        return Ok(joined);
    }
    Err(format!("Failed to parse URL from {raw}"))
}

fn headers_foreach_collect_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let pair = v8::Array::new(scope, 2);
    let _ = pair.set_index(scope, 0, args.get(1));
    let _ = pair.set_index(scope, 1, args.get(0));
    let idx = arr.length();
    let _ = arr.set_index(scope, idx, pair.into());
}

fn extract_headers_list(
    scope: &mut v8::PinScope,
    headers_obj: v8::Local<v8::Object>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(for_each_fn) = get_prop(scope, headers_obj, "forEach")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return out;
    };
    let pairs = v8::Array::new(scope, 0);
    let Some(cb) = v8::Function::builder(headers_foreach_collect_cb)
        .data(pairs.into())
        .build(scope)
    else {
        return out;
    };
    v8::tc_scope!(let tc, scope);
    let _ = for_each_fn.call(tc, headers_obj.into(), &[cb.into()]);
    for i in 0..pairs.length() {
        let Some(item) = pairs.get_index(tc, i) else {
            continue;
        };
        let Ok(pair) = v8::Local::<v8::Array>::try_from(item) else {
            continue;
        };
        let Some(k) = pair.get_index(tc, 0).and_then(|v| to_rust_string(tc, v)) else {
            continue;
        };
        let v = pair
            .get_index(tc, 1)
            .and_then(|v| to_rust_string(tc, v))
            .unwrap_or_default();
        out.push((k, v));
    }
    out
}

pub(super) enum ParseErr<'s> {
    TypeErr(String),
    JsException(v8::Local<'s, v8::Value>),
}

pub(super) fn parse_request_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Result<CachedRequest, ParseErr<'s>> {
    v8::tc_scope!(let tc, scope);
    if WebIdlStore::is_instance(tc, val, InterfaceId::Request) {
        let obj = v8::Local::<v8::Object>::try_from(val)
            .map_err(|_| ParseErr::TypeErr("Invalid Request object".to_string()))?;
        let url_str = get_prop(tc, obj, "url")
            .and_then(|v| to_rust_string(tc, v))
            .unwrap_or_default();
        let method = get_prop(tc, obj, "method")
            .and_then(|v| to_rust_string(tc, v))
            .unwrap_or_else(|| "GET".to_string());
        let headers = get_prop(tc, obj, "headers")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .map(|h| extract_headers_list(tc, h))
            .unwrap_or_default();
        let parsed = resolve_request_url(tc, &url_str).map_err(ParseErr::TypeErr)?;
        return Ok(CachedRequest {
            url: parsed.to_string(),
            method,
            headers,
        });
    }
    let Some(raw) = to_rust_string(tc, val) else {
        if let Some(exc) = tc.exception() {
            return Err(ParseErr::JsException(exc));
        }
        return Err(ParseErr::TypeErr(
            "Failed to convert RequestInfo".to_string(),
        ));
    };
    let parsed = resolve_request_url(tc, &raw).map_err(ParseErr::TypeErr)?;
    Ok(CachedRequest {
        url: parsed.to_string(),
        method: "GET".to_string(),
        headers: Vec::new(),
    })
}

pub(super) fn parse_query_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    allow_cache_name: bool,
) -> Result<CacheQueryOpts, ParseErr<'s>> {
    if val.is_undefined() || val.is_null() {
        return Ok(CacheQueryOpts::default());
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Err(ParseErr::TypeErr(
            "The provided value is not of type 'CacheQueryOptions'.".to_string(),
        ));
    };
    v8::tc_scope!(let tc, scope);
    let Ok(ignore_search) = try_get_opt_bool(tc, obj, "ignoreSearch") else {
        return Err(tc
            .exception()
            .map(ParseErr::JsException)
            .unwrap_or_else(|| ParseErr::TypeErr("Failed to read ignoreSearch".to_string())));
    };
    let Ok(ignore_method) = try_get_opt_bool(tc, obj, "ignoreMethod") else {
        return Err(tc
            .exception()
            .map(ParseErr::JsException)
            .unwrap_or_else(|| ParseErr::TypeErr("Failed to read ignoreMethod".to_string())));
    };
    let Ok(ignore_vary) = try_get_opt_bool(tc, obj, "ignoreVary") else {
        return Err(tc
            .exception()
            .map(ParseErr::JsException)
            .unwrap_or_else(|| ParseErr::TypeErr("Failed to read ignoreVary".to_string())));
    };
    let cache_name = if allow_cache_name {
        match try_get_opt_string(tc, obj, "cacheName") {
            Ok(opt) => opt,
            Err(()) => {
                return Err(tc
                    .exception()
                    .map(ParseErr::JsException)
                    .unwrap_or_else(|| ParseErr::TypeErr("Failed to read cacheName".to_string())));
            }
        }
    } else {
        None
    };
    Ok(CacheQueryOpts {
        ignore_search: ignore_search.unwrap_or(false),
        ignore_method: ignore_method.unwrap_or(false),
        ignore_vary: ignore_vary.unwrap_or(false),
        cache_name,
    })
}

pub(super) fn header_value_ci(headers: &[(String, String)], name: &str) -> String {
    let mut parts = Vec::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(name) {
            parts.push(v.as_str());
        }
    }
    parts.join(", ")
}

pub(super) fn request_matches_entry(
    req: &CachedRequest,
    entry: &CachedEntry,
    opts: &CacheQueryOpts,
) -> bool {
    if !opts.ignore_method
        && (!req.method.eq_ignore_ascii_case("GET")
            || !req.method.eq_ignore_ascii_case(&entry.request.method))
    {
        return false;
    }
    let urls_match = if opts.ignore_search {
        strip_search_and_fragment(&req.url) == strip_search_and_fragment(&entry.request.url)
    } else {
        strip_fragment(&req.url) == strip_fragment(&entry.request.url)
    };
    if !urls_match {
        return false;
    }
    if !opts.ignore_vary {
        let vary = header_value_ci(&entry.response.headers, "vary");
        for field in vary.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if field == "*"
                || header_value_ci(&req.headers, field)
                    != header_value_ci(&entry.request.headers, field)
            {
                return false;
            }
        }
    }
    true
}

pub(super) fn build_response_from_cached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resp: &CachedResponse,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_native_response(
        scope,
        NativeResponseSpec {
            resp_type: resp.resp_type.clone(),
            url: resp.url.clone(),
            redirected: resp.redirected,
            status: resp.status,
            status_text: resp.status_text.clone(),
            headers: resp.headers.clone(),
            body: resp.body.clone(),
        },
    )
}

pub(super) fn build_request_from_cached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: &CachedRequest,
) -> Option<v8::Local<'s, v8::Object>> {
    let ctor = WebIdlStore::get_constructor(scope, InterfaceId::Request)?;
    let url_v = v8_str(scope, &req.url)?;
    let init = v8::Object::new(scope);
    if let (Some(mk), Some(mv)) = (v8_str(scope, "method"), v8_str(scope, &req.method)) {
        let _ = init.set(scope, mk.into(), mv.into());
    }
    if !req.headers.is_empty() {
        let hdrs = v8::Array::new(scope, req.headers.len() as i32);
        for (idx, (k, v)) in req.headers.iter().enumerate() {
            let pair = v8::Array::new(scope, 2);
            if let (Some(ks), Some(vs)) = (v8_str(scope, k), v8_str(scope, v)) {
                let _ = pair.set_index(scope, 0, ks.into());
                let _ = pair.set_index(scope, 1, vs.into());
                let _ = hdrs.set_index(scope, idx as u32, pair.into());
            }
        }
        if let Some(hk) = v8_str(scope, "headers") {
            let _ = init.set(scope, hk.into(), hdrs.into());
        }
    }
    ctor.new_instance(scope, &[url_v.into(), init.into()])
}

pub(super) fn store_put_entry(
    scope: &mut v8::PinScope,
    cache_name: &str,
    req: CachedRequest,
    resp: CachedResponse,
) -> Result<(), &'static str> {
    let entry = make_cached_entry(req, resp);
    let Some(rc) = WebIdlStore::clone_module_rc(scope, CacheStoreState::default) else {
        return Ok(());
    };
    let mut store = rc.borrow_mut();
    store.put_entry(cache_name, entry)
}
