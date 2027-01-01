//! ES-module loader for document scripts and dynamic `import(...)`, with
//! WHATWG HTML `<script type="importmap">` (`imports` and `scopes`) resolution.
//!
//! Resolves import-map bare/prefix/scoped specifiers first, then relative
//! specifiers (`/_app/...`, `./chunk.js`, `../shared.js`, `//cdn/...`) against
//! the module referrer or — when V8 reports an anonymous, empty, or internal
//! `ext:` referrer from classic scripts / `eval()` — against the thread-local
//! active document URL set via [`set_document_url`].
//!
//! Fetches HTTP(S) modules through the page's isolated [`HttpClient`] (with
//! CSP `script-src-elem` enforcement, 30 s fetch timeout, and RAII
//! `active_fetch_count` tracking for `wait_for_network_idle_ms`) and decodes
//! `data:` modules inline via `script_runner` with the 16 MiB pre-allocation cap.

#[path = "module_prefetch.rs"]
pub(crate) mod prefetch;

use crate::net::HttpClient;
use crate::stealth::StealthProfile;
use deno_core::error::ModuleLoaderError;
use deno_core::{
    ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader, ModuleSource,
    ModuleSourceCode, ModuleSpecifier, ModuleType, ResolutionKind, resolve_import,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

const MAX_IMPORT_MAP_DOCS: usize = 16;

/// Normalized specifier-prefix map (`specifier_key -> resolved_target_url_or_null`)
/// sorted by descending key length so longest prefix matches first per HTML
/// Import Maps §8.1.6.
#[derive(Debug, Clone, Default)]
struct SpecifierMap {
    /// `(key, Option<target_url>)` sorted longest key first (ties lexicographically).
    entries: Vec<(String, Option<String>)>,
}

/// Parsed & URL-normalized WHATWG HTML Import Map for one document URL.
#[derive(Debug, Clone, Default)]
struct ParsedImportMap {
    imports: SpecifierMap,
    /// `(normalized_scope_prefix_url, SpecifierMap)` sorted longest scope prefix first.
    scopes: Vec<(String, SpecifierMap)>,
}

#[derive(Default)]
struct ImportMapSlot {
    /// Raw inline `<script type="importmap">` JSON payloads owned by one
    /// `BrowserJsRuntime` DOM (updated atomically by `replace_dom`).
    raw_maps: Vec<String>,
    /// Document base URL against which `cached_map` was parsed.
    cached_base: Option<String>,
    cached_map: Option<ParsedImportMap>,
}

/// Per-runtime shared handle connecting `BrowserJsRuntime` (`OpState`) to its
/// `BrowserModuleLoader`, completely eliminating thread-local staging races
/// across iframes and concurrent pages.
#[derive(Clone, Default)]
pub(crate) struct ImportMapHandle {
    inner: Rc<RefCell<ImportMapSlot>>,
}

impl ImportMapHandle {
    pub(crate) fn from_dom(raw_maps: Vec<String>) -> Self {
        Self {
            inner: Rc::new(RefCell::new(ImportMapSlot {
                raw_maps,
                cached_base: None,
                cached_map: None,
            })),
        }
    }

    /// Replace the active DOM's raw `<script type="importmap">` payloads on
    /// `replace_dom` / warm page reuse, invalidating any previously parsed map.
    pub(crate) fn replace_raw(&self, raw_maps: Vec<String>) {
        let mut slot = self.inner.borrow_mut();
        slot.raw_maps = raw_maps;
        slot.cached_base = None;
        slot.cached_map = None;
    }

    fn resolve(
        &self,
        specifier: &str,
        effective_referrer: &str,
        doc_base: Option<&str>,
    ) -> Result<Option<url::Url>, ModuleLoaderError> {
        let mut slot = self.inner.borrow_mut();
        if slot.raw_maps.is_empty() {
            return Ok(None);
        }
        let base_str = doc_base
            .filter(|u| is_http_url(u))
            .unwrap_or(effective_referrer);
        if slot.cached_base.as_deref() != Some(base_str) || slot.cached_map.is_none() {
            let Ok(base_url) = url::Url::parse(base_str) else {
                return Ok(None);
            };
            let mut parsed = ParsedImportMap::default();
            for raw in &slot.raw_maps {
                parse_and_merge_import_map(&mut parsed, raw, &base_url);
            }
            slot.cached_base = Some(base_str.to_string());
            slot.cached_map = Some(parsed);
        }
        match slot.cached_map.as_ref() {
            Some(map) => map.resolve(specifier, effective_referrer),
            None => Ok(None),
        }
    }
}

#[derive(Default)]
struct ImportMapThreadState {
    active_doc_url: Option<String>,
    /// Explicitly registered import maps for standalone `BrowserModuleLoader`
    /// callers using [`register_import_map_json`] (bounded).
    by_doc_url: HashMap<String, ParsedImportMap>,
}

thread_local! {
    static MODULE_STATE: RefCell<ImportMapThreadState> = RefCell::new(ImportMapThreadState::default());
}

fn parse_url_like_specifier(specifier: &str, base: &url::Url) -> Option<url::Url> {
    if specifier.starts_with('/') || specifier.starts_with("./") || specifier.starts_with("../") {
        return base.join(specifier).ok();
    }
    url::Url::parse(specifier).ok()
}

fn normalize_specifier_key(raw_key: &str, base: &url::Url) -> Option<String> {
    if raw_key.is_empty() {
        return None;
    }
    if let Some(u) = parse_url_like_specifier(raw_key, base) {
        Some(u.into())
    } else {
        Some(raw_key.to_string())
    }
}

fn parse_specifier_map_object(
    obj: &serde_json::Map<String, serde_json::Value>,
    base: &url::Url,
) -> SpecifierMap {
    let mut map: HashMap<String, Option<String>> = HashMap::new();
    for (raw_key, raw_val) in obj {
        let Some(norm_key) = normalize_specifier_key(raw_key, base) else {
            continue;
        };
        let Some(val_str) = raw_val.as_str() else {
            map.insert(norm_key, None);
            continue;
        };
        let Some(resolved) = parse_url_like_specifier(val_str, base) else {
            map.insert(norm_key, None);
            continue;
        };
        let target_str = resolved.to_string();
        if norm_key.ends_with('/') && !target_str.ends_with('/') {
            tracing::warn!(
                key = %norm_key,
                target = %target_str,
                "importmap trailing-slash key mapped to non-trailing-slash target; ignoring"
            );
            map.insert(norm_key, None);
            continue;
        }
        map.insert(norm_key, Some(target_str));
    }
    let mut entries: Vec<(String, Option<String>)> = map.into_iter().collect();
    entries.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    SpecifierMap { entries }
}

fn merge_specifier_maps(dst: &mut SpecifierMap, src: SpecifierMap) {
    let mut merged: HashMap<String, Option<String>> = dst.entries.drain(..).collect();
    for (k, v) in src.entries {
        merged.entry(k).or_insert(v);
    }
    let mut entries: Vec<(String, Option<String>)> = merged.into_iter().collect();
    entries.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    dst.entries = entries;
}

fn parse_and_merge_import_map(dst: &mut ParsedImportMap, raw_json: &str, base: &url::Url) {
    let parsed: serde_json::Value = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "Ignoring malformed <script type=\"importmap\"> JSON");
            return;
        }
    };
    let Some(root) = parsed.as_object() else {
        tracing::warn!("Ignoring non-object <script type=\"importmap\"> JSON");
        return;
    };
    if let Some(imports_val) = root.get("imports") {
        if let Some(imports_obj) = imports_val.as_object() {
            merge_specifier_maps(
                &mut dst.imports,
                parse_specifier_map_object(imports_obj, base),
            );
        } else {
            tracing::warn!("Ignoring non-object importmap \"imports\" field");
        }
    }
    if let Some(scopes_val) = root.get("scopes") {
        if let Some(scopes_obj) = scopes_val.as_object() {
            let mut scope_map: HashMap<String, SpecifierMap> = dst.scopes.drain(..).collect();
            for (raw_prefix, raw_sub) in scopes_obj {
                let Some(sub_obj) = raw_sub.as_object() else {
                    continue;
                };
                let Ok(prefix_url) = base.join(raw_prefix) else {
                    continue;
                };
                let sub_map = parse_specifier_map_object(sub_obj, base);
                let entry = scope_map.entry(prefix_url.into()).or_default();
                merge_specifier_maps(entry, sub_map);
            }
            let mut scopes: Vec<(String, SpecifierMap)> = scope_map.into_iter().collect();
            scopes.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
            dst.scopes = scopes;
        } else {
            tracing::warn!("Ignoring non-object importmap \"scopes\" field");
        }
    }
}

fn resolve_in_specifier_map(
    normalized_specifier: &str,
    as_url: Option<&url::Url>,
    map: &SpecifierMap,
) -> Result<Option<url::Url>, ModuleLoaderError> {
    let as_url_str = as_url.map(url::Url::as_str);
    for (key, target_opt) in &map.entries {
        if key == normalized_specifier || as_url_str == Some(key.as_str()) {
            let Some(target) = target_opt else {
                return Err(ModuleLoaderError::generic(format!(
                    "importmap explicitly mapped '{normalized_specifier}' to null"
                )));
            };
            return url::Url::parse(target)
                .map(Some)
                .map_err(|e| ModuleLoaderError::generic(format!("invalid importmap target: {e}")));
        }
        if key.ends_with('/') {
            let matched_suffix = normalized_specifier
                .strip_prefix(key.as_str())
                .or_else(|| as_url_str.and_then(|u| u.strip_prefix(key.as_str())));
            if let Some(after_prefix) = matched_suffix {
                let Some(target) = target_opt else {
                    return Err(ModuleLoaderError::generic(format!(
                        "importmap prefix '{key}' explicitly mapped to null"
                    )));
                };
                let target_base = url::Url::parse(target).map_err(|e| {
                    ModuleLoaderError::generic(format!("invalid importmap target '{target}': {e}"))
                })?;
                let joined = target_base.join(after_prefix).map_err(|e| {
                    ModuleLoaderError::generic(format!("importmap prefix join error: {e}"))
                })?;
                // WHATWG Import Maps §8.1.6.7 backtracking guard: resolved URL
                // must remain within the target prefix.
                if !joined.as_str().starts_with(target.as_str()) {
                    return Err(ModuleLoaderError::generic(format!(
                        "importmap resolution for '{normalized_specifier}' backtracked above '{target}'"
                    )));
                }
                return Ok(Some(joined));
            }
        }
    }
    Ok(None)
}

impl ParsedImportMap {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Result<Option<url::Url>, ModuleLoaderError> {
        let as_url = url::Url::parse(referrer)
            .ok()
            .and_then(|base| parse_url_like_specifier(specifier, &base));

        for (scope_prefix, scope_imports) in &self.scopes {
            let scope_matches = referrer == scope_prefix.as_str()
                || (scope_prefix.ends_with('/') && referrer.starts_with(scope_prefix.as_str()));
            if scope_matches
                && let Some(hit) =
                    resolve_in_specifier_map(specifier, as_url.as_ref(), scope_imports)?
            {
                return Ok(Some(hit));
            }
        }
        resolve_in_specifier_map(specifier, as_url.as_ref(), &self.imports)
    }
}

/// Parse and register an import map JSON string directly for `doc_url`
/// (used by standalone `BrowserModuleLoader` callers without a bound DOM).
pub fn register_import_map_json(doc_url: &str, raw_json: &str) {
    let trimmed = doc_url.trim();
    let Ok(base) = url::Url::parse(trimmed) else {
        return;
    };
    MODULE_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.by_doc_url.len() >= MAX_IMPORT_MAP_DOCS && !st.by_doc_url.contains_key(trimmed) {
            st.by_doc_url.clear();
        }
        let entry = st.by_doc_url.entry(trimmed.to_string()).or_default();
        parse_and_merge_import_map(entry, raw_json, &base);
    });
}

/// Update the active document URL on the current V8 thread for relative
/// dynamic `import(...)` and `<script type="importmap">` resolution.
pub fn set_document_url(url: &str) {
    let trimmed = url.trim();
    MODULE_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if trimmed.is_empty() {
            st.active_doc_url = None;
            return;
        }
        if st.active_doc_url.as_deref() != Some(trimmed) {
            st.active_doc_url = Some(trimmed.to_string());
        }
    });
}

/// Return the active document URL recorded on the current V8 thread, if any.
pub fn current_document_url() -> Option<String> {
    MODULE_STATE.with(|cell| cell.borrow().active_doc_url.clone())
}

fn resolve_via_registered_import_map(
    specifier: &str,
    effective_referrer: &str,
) -> Result<Option<url::Url>, ModuleLoaderError> {
    MODULE_STATE.with(|cell| {
        let st = cell.borrow();
        let doc_key = st.active_doc_url.as_deref();
        let map_opt = doc_key
            .and_then(|k| st.by_doc_url.get(k))
            .or_else(|| st.by_doc_url.get(effective_referrer));
        match map_opt {
            Some(map) => map.resolve(specifier, effective_referrer),
            None => Ok(None),
        }
    })
}

fn is_http_url(candidate: &str) -> bool {
    url::Url::parse(candidate)
        .map(|u| matches!(u.scheme(), "http" | "https"))
        .unwrap_or(false)
}

/// Fetches ES-module sources through chromia's active HTTP session.
pub struct BrowserModuleLoader {
    profile: StealthProfile,
    /// Cached client on the active session jar (cookie- and proxy-consistent
    /// with the page nav). `None` only if the connector failed to build.
    client: Option<HttpClient>,
    /// Per-runtime DOM import-map handle when bound to a `BrowserJsRuntime`.
    import_maps: Option<ImportMapHandle>,
}

impl BrowserModuleLoader {
    pub fn new(profile: StealthProfile) -> Self {
        let client = HttpClient::shared(&profile).ok();
        Self {
            profile,
            client,
            import_maps: None,
        }
    }

    /// Construct a module loader bound to a caller-provided [`HttpClient`]
    /// (preserving per-instance cookie and proxy isolation for `<script type="module">`).
    pub fn with_client(profile: StealthProfile, client: HttpClient) -> Self {
        Self {
            profile,
            client: Some(client),
            import_maps: None,
        }
    }

    /// Bind this module loader to a runtime-owned [`ImportMapHandle`].
    pub(crate) fn with_import_maps(mut self, import_maps: ImportMapHandle) -> Self {
        self.import_maps = Some(import_maps);
        self
    }
}

impl ModuleLoader for BrowserModuleLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
        _kind: ResolutionKind,
    ) -> Result<ModuleSpecifier, ModuleLoaderError> {
        let trimmed = specifier.trim();

        // Inline `data:` module URLs must never be joined onto the referrer.
        if crate::script_runner::is_data_uri(trimmed) {
            return ModuleSpecifier::parse(trimmed)
                .map_err(|e| ModuleLoaderError::generic(format!("invalid data: module URI: {e}")));
        }

        // Prefer a valid HTTP(S) referrer; fall back to the active document URL
        // when V8 supplies `<anonymous>`, `""`, `ext:...`, or an opaque base.
        let doc_url = current_document_url();
        let effective_referrer = if is_http_url(referrer) {
            referrer.to_string()
        } else if let Some(u) = doc_url.as_deref().filter(|u| is_http_url(u)) {
            u.to_string()
        } else {
            referrer.to_string()
        };

        // Check active document `<script type="importmap">` before falling back
        // to standard URL / relative resolution. When bound to a runtime DOM,
        // consult ONLY this runtime's `ImportMapHandle` (immune to iframe or
        // sibling-page `find_scripts` calls).
        let mapped = if let Some(ref handle) = self.import_maps {
            handle.resolve(trimmed, &effective_referrer, doc_url.as_deref())?
        } else {
            resolve_via_registered_import_map(trimmed, &effective_referrer)?
        };
        if let Some(mapped) = mapped {
            return match mapped.scheme() {
                "http" | "https" | "data" | "blob" => Ok(mapped),
                other => Err(ModuleLoaderError::generic(format!(
                    "unsupported ES module scheme '{other}:' for importmap target '{trimmed}'"
                ))),
            };
        }

        let resolved = if trimmed.starts_with("//") {
            let base = url::Url::parse(&effective_referrer).map_err(|e| {
                ModuleLoaderError::generic(format!(
                    "cannot resolve protocol-relative specifier '{trimmed}': {e}"
                ))
            })?;
            base.join(trimmed)
                .map_err(|e| ModuleLoaderError::generic(e.to_string()))?
        } else {
            resolve_import(trimmed, &effective_referrer)
                .map_err(|e| ModuleLoaderError::generic(e.to_string()))?
        };

        // Block unsafe/local schemes (e.g. `file:`, `ftp:`, `javascript:`) at
        // resolution time so dynamic imports can never probe local files.
        match resolved.scheme() {
            "http" | "https" | "data" | "blob" => Ok(resolved),
            other => Err(ModuleLoaderError::generic(format!(
                "unsupported ES module scheme '{other}:' for '{trimmed}'"
            ))),
        }
    }

    fn load(
        &self,
        module_specifier: &ModuleSpecifier,
        maybe_referrer: Option<&ModuleLoadReferrer>,
        _options: ModuleLoadOptions,
    ) -> ModuleLoadResponse {
        let spec = module_specifier.clone();
        if let Some(staged) = crate::js_runtime::code_cache::take_staged_module_response(&spec) {
            return staged;
        }
        let url = module_specifier.to_string();
        let profile = self.profile.clone();
        let client = self.client.clone();
        let referer = maybe_referrer
            .map(|r| r.specifier.to_string())
            .filter(|r| is_http_url(r))
            .or_else(|| current_document_url().filter(|u| is_http_url(u)))
            .unwrap_or_else(|| url.clone());

        // `data:` modules: decode inline via `script_runner` (enforces 16 MiB
        // pre-allocation cap, forgiving base64 / percent-decoding, and
        // `script-src-elem` CSP with `parser_inserted = false`).
        if crate::script_runner::is_data_uri(&url) {
            return match crate::script_runner::resolve_data_script_with_csp(&url, None, false) {
                crate::script_runner::DataScriptResolution::Decoded(code) => {
                    ModuleLoadResponse::Sync(Ok(
                        crate::js_runtime::code_cache::make_js_module_source(&spec, code),
                    ))
                }
                crate::script_runner::DataScriptResolution::BlockedByCsp(violated) => {
                    tracing::debug!(url = %url, directive = %violated, "[csp] refused data module");
                    ModuleLoadResponse::Sync(Err(ModuleLoaderError::generic(format!(
                        "Refused to load module '{url}' because it violates CSP directive \"{violated}\""
                    ))))
                }
                crate::script_runner::DataScriptResolution::Rejected
                | crate::script_runner::DataScriptResolution::NotDataUri => {
                    ModuleLoadResponse::Sync(Err(ModuleLoaderError::generic(
                        "invalid, non-JS, or oversized data: module URI",
                    )))
                }
            };
        }

        // `blob:` modules: return an empty module rather than aborting the drain.
        if url.starts_with("blob:") {
            return ModuleLoadResponse::Sync(Ok(ModuleSource::new(
                ModuleType::JavaScript,
                ModuleSourceCode::String(String::new().into()),
                &spec,
                None,
            )));
        }

        // Only validated HTTP(S) URLs may be fetched over the network.
        let Some(clean_url) = crate::script_runner::resolve_http_url(&referer, &url) else {
            return ModuleLoadResponse::Sync(Err(ModuleLoaderError::generic(format!(
                "refused to load non-HTTP(S) or malformed module URL '{url}'"
            ))));
        };

        // Enforce CSP `script-src-elem` (`parser_inserted = false`) on dynamic
        // and static ES module dependency fetches.
        if let Err(violated) = crate::js_runtime::extensions::fetch_ext::check_csp(
            crate::net::csp::Directive::ScriptSrcElem,
            &spec,
            None,
            false,
        ) {
            tracing::debug!(url = %clean_url, directive = %violated, "[csp] refused module");
            return ModuleLoadResponse::Sync(Err(ModuleLoaderError::generic(format!(
                "Refused to load module '{clean_url}' because it violates CSP directive \"{violated}\""
            ))));
        }

        // Fast-path check against per-client prefetched ES modules (strictly
        // AFTER `resolve_http_url` and CSP `script-src-elem` validation above).
        let pending_waiter = match prefetch::try_sync_response(client.as_ref(), &clean_url, &spec) {
            Ok(mut sync_resp) => {
                if let ModuleLoadResponse::Sync(Ok(ref mut src)) = sync_resp {
                    crate::js_runtime::code_cache::attach_module_code_cache(src, &spec);
                }
                return sync_resp;
            }
            Err(waiter) => waiter,
        };

        // Acquire the RAII active-resource guard immediately so `wait_for_network_idle_ms`
        // sees the in-flight ES module load until it completes or is cancelled.
        let active_guard = crate::js_runtime::extensions::fetch_ext::track_active_resource();

        let fut = async move {
            let _active_guard = active_guard;
            let _hp_mod = crate::perf_profile::scope(crate::perf_profile::OpKind::EsModuleFetch);
            if let Some(mut src) = prefetch::await_pending(pending_waiter, &spec).await {
                crate::js_runtime::code_cache::attach_module_code_cache(&mut src, &spec);
                return Ok(src);
            }
            let client = client.ok_or_else(|| {
                ModuleLoaderError::generic("module loader: HTTP client unavailable")
            })?;
            let mut hdrs = crate::net::headers::nav_headers_for_url(&profile, &referer, false);
            hdrs.push(("referer".to_string(), referer));
            hdrs.push(("accept".to_string(), "*/*".to_string()));
            // ESM fetches: Chrome emits dest=script, mode=cors.
            hdrs.push(("sec-fetch-dest".to_string(), "script".to_string()));
            hdrs.push(("sec-fetch-mode".to_string(), "cors".to_string()));
            let resp = tokio::time::timeout(
                Duration::from_secs(30),
                client.get_follow_with_headers(&clean_url, &hdrs, 5),
            )
            .await
            .map_err(|_| ModuleLoaderError::generic(format!("module fetch timeout: {clean_url}")))?
            .map_err(|e| ModuleLoaderError::generic(format!("module fetch {clean_url}: {e}")))?;
            if !resp.ok() {
                return Err(ModuleLoaderError::generic(format!(
                    "module fetch {clean_url} -> status {}",
                    resp.status
                )));
            }
            let code = resp.text();
            crate::perf_profile::record_op_bytes(
                crate::perf_profile::OpKind::EsModuleFetch,
                code.len() as u64,
            );
            Ok(crate::js_runtime::code_cache::make_js_module_source(
                &spec, code,
            ))
        };
        ModuleLoadResponse::Async(Box::pin(fut))
    }

    fn code_cache_ready(
        &self,
        module_specifier: ModuleSpecifier,
        hash: u64,
        code_cache: &[u8],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()>>> {
        crate::js_runtime::code_cache::store_module_code_cache(&module_specifier, hash, code_cache);
        Box::pin(async {})
    }

    fn purge_and_prevent_code_cache(&self, module_specifier: &str) {
        crate::js_runtime::code_cache::purge_module_code_cache(module_specifier);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_falls_back_to_document_url_for_anonymous_referrers() {
        let loader = BrowserModuleLoader::new(crate::stealth::presets::chrome_160_ru());
        set_document_url("https://crates.io/crates/tokio");

        let abs_path = loader
            .resolve(
                "/_app/immutable/entry/start.js",
                "<anonymous>",
                ResolutionKind::DynamicImport,
            )
            .expect("leading-slash dynamic import from anonymous referrer");
        assert_eq!(
            abs_path.as_str(),
            "https://crates.io/_app/immutable/entry/start.js"
        );

        let rel_path = loader
            .resolve("./chunk.js", "", ResolutionKind::DynamicImport)
            .expect("relative dynamic import from empty referrer");
        assert_eq!(rel_path.as_str(), "https://crates.io/crates/chunk.js");

        let from_module = loader
            .resolve(
                "./dep.js",
                "https://crates.io/_app/immutable/entry/start.js",
                ResolutionKind::Import,
            )
            .expect("static relative import from module referrer");
        assert_eq!(
            from_module.as_str(),
            "https://crates.io/_app/immutable/entry/dep.js"
        );

        let proto_rel = loader
            .resolve(
                "//cdn.example.com/app.js",
                "<anonymous>",
                ResolutionKind::DynamicImport,
            )
            .expect("protocol-relative dynamic import");
        assert_eq!(proto_rel.as_str(), "https://cdn.example.com/app.js");

        let data_mod = loader
            .resolve(
                "data:text/javascript;base64,Cg==",
                "<anonymous>",
                ResolutionKind::DynamicImport,
            )
            .expect("data: module URI");
        assert_eq!(data_mod.scheme(), "data");

        assert!(
            loader
                .resolve(
                    "file:///etc/passwd",
                    "<anonymous>",
                    ResolutionKind::DynamicImport
                )
                .is_err(),
            "file: module import must be rejected"
        );
        assert!(
            loader
                .resolve(
                    "javascript:alert(1)",
                    "<anonymous>",
                    ResolutionKind::DynamicImport
                )
                .is_err(),
            "javascript: module import must be rejected"
        );
    }

    #[test]
    fn resolve_supports_importmap_bare_prefix_scopes_and_malformed_json() {
        let handle = ImportMapHandle::from_dom(vec![
            "{ not valid json !!!".to_string(),
            r##"{
                "imports": {
                    "#entry": "/dist/entry.123.js",
                    "pkg/": "/vendor/pkg/",
                    "blocked": null
                },
                "scopes": {
                    "/admin/": {
                        "#entry": "/dist/admin-entry.js"
                    }
                }
            }"##
            .to_string(),
        ]);
        let loader = BrowserModuleLoader::new(crate::stealth::presets::chrome_160_macos())
            .with_import_maps(handle.clone());
        set_document_url("https://www.browserscan.net/");

        assert_eq!(
            loader
                .resolve(
                    "#entry",
                    "https://www.browserscan.net/",
                    ResolutionKind::Import
                )
                .unwrap()
                .as_str(),
            "https://www.browserscan.net/dist/entry.123.js"
        );
        assert_eq!(
            loader
                .resolve(
                    "pkg/sub/mod.js",
                    "https://www.browserscan.net/",
                    ResolutionKind::Import
                )
                .unwrap()
                .as_str(),
            "https://www.browserscan.net/vendor/pkg/sub/mod.js"
        );
        assert_eq!(
            loader
                .resolve(
                    "#entry",
                    "https://www.browserscan.net/admin/app.js",
                    ResolutionKind::Import
                )
                .unwrap()
                .as_str(),
            "https://www.browserscan.net/dist/admin-entry.js"
        );
        assert!(
            loader
                .resolve(
                    "pkg/../../secret.js",
                    "https://www.browserscan.net/",
                    ResolutionKind::Import
                )
                .is_err(),
            "backtracking above importmap prefix target must be rejected"
        );
        assert!(
            loader
                .resolve(
                    "blocked",
                    "https://www.browserscan.net/",
                    ResolutionKind::Import
                )
                .is_err(),
            "null importmap target must fail resolution"
        );

        handle.replace_raw(Vec::new());
        assert!(
            loader
                .resolve(
                    "#entry",
                    "https://www.browserscan.net/",
                    ResolutionKind::Import
                )
                .is_err(),
            "replace_raw(vec![]) must clear previous document importmap"
        );
    }
}
