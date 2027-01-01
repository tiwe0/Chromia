//! ES-module loader for document scripts and dynamic `import(...)`, with
//! WHATWG HTML `<script type="importmap">` (`imports` and `scopes`) resolution.
//!
//! Resolves import-map bare/prefix/scoped specifiers first, then relative
//! specifiers (`/_app/...`, `./chunk.js`, `../shared.js`, `//cdn/...`) against
//! the module referrer or — when V8 reports an anonymous, empty, or internal
//! `ext:` referrer from classic scripts / `eval()` — against the document that
//! the modules belong to, `ModuleDocument`.
//!
//! Fetches HTTP(S) modules through the page's isolated [`HttpClient`] (with
//! CSP `script-src-elem` enforcement, 30 s fetch timeout, and RAII
//! `active_fetch_count` tracking for `wait_for_network_idle_ms`) and decodes
//! `data:` modules inline via `script_runner` with the 16 MiB pre-allocation cap.
//!
//! Errors say what Chrome says, as pages look for these words to load a new
//! version of themselves. The reason is in the log.

#[path = "module_prefetch.rs"]
pub(crate) mod prefetch;

use crate::dom::{Dom, NodeId};
use crate::js_runtime::extensions::fetch_ext::check_csp;
use crate::js_runtime::extensions::worker_ext::get_blob_bytes;
use crate::js_runtime::script_cache;
use crate::net::HttpClient;
use crate::net::csp::Directive;
use crate::script_runner::{decode_data_uri, is_data_uri, is_js_mime};
use crate::stealth::StealthProfile;
use deno_core::error::ModuleLoaderError;
use deno_core::{
    ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader, ModuleSource,
    ModuleSourceCode, ModuleSpecifier, ModuleType, RequestedModuleType, ResolutionKind,
    resolve_import,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

/// Normalized specifier-prefix map (`specifier_key -> resolved_target_url_or_null`)
/// sorted by descending key length so longest prefix matches first per HTML
/// Import Maps §8.1.6.
#[derive(Debug, Clone, Default)]
struct SpecifierMap {
    /// `(key, Option<target_url>)` sorted longest key first (ties lexicographically).
    entries: Vec<(String, Option<String>)>,
}

/// Parsed & URL-normalized WHATWG HTML Import Map of one document.
#[derive(Debug, Clone, Default)]
struct ParsedImportMap {
    imports: SpecifierMap,
    /// `(normalized_scope_prefix_url, SpecifierMap)` sorted longest scope prefix first.
    scopes: Vec<(String, SpecifierMap)>,
}

/// The document that modules belong to. A `BrowserJsRuntime` and its module
/// loader share it.
#[derive(Clone, Default)]
pub(crate) struct ModuleDocument(Rc<RefCell<Document>>);

#[derive(Default)]
struct Document {
    /// Without its fragment, and only if it is on the web.
    address: Option<url::Url>,
    /// What addresses in the document are relative to.
    base: Option<url::Url>,
    import_map: ParsedImportMap,
}

impl ModuleDocument {
    /// From now on the modules belong to `dom`, a document at `address`.
    pub(crate) fn enter(&self, dom: &Dom, address: Option<&str>) {
        let mut address = address.and_then(|address| url::Url::parse(address).ok());
        let base = address.clone().map(|address| {
            let base = dom.base_url(NodeId::DOCUMENT, &address);
            base.unwrap_or(address)
        });
        if let Some(address) = &mut address {
            address.set_fragment(None);
        }
        let mut import_map = ParsedImportMap::default();
        if let Some(base) = &base {
            for json in crate::script_runner::find_import_maps(dom) {
                parse_and_merge_import_map(&mut import_map, &json, base);
            }
        }
        *self.0.borrow_mut() = Document {
            address: address.filter(is_http),
            base: base.filter(is_http),
            import_map,
        };
    }

    /// For the modules of a worker whose script is at `address`.
    pub(crate) fn at(address: &str) -> Self {
        let address = url::Url::parse(address).ok().filter(is_http);
        Self(Rc::new(RefCell::new(Document {
            base: address.clone(),
            address,
            import_map: ParsedImportMap::default(),
        })))
    }

    fn address(&self) -> Option<String> {
        self.0.borrow().address.clone().map(Into::into)
    }

    /// What the specifiers in the code at `referrer` are relative to. Code in the
    /// document has its address, or none that V8 knows, such as `<anonymous>`.
    fn base_of(&self, referrer: &str) -> String {
        let document = self.0.borrow();
        let is_own = |address: &url::Url| {
            let mut address = address.clone();
            address.set_fragment(None);
            !is_http(&address) || document.address.as_ref() == Some(&address)
        };
        let base = match url::Url::parse(referrer) {
            Ok(address) if !is_own(&address) => None,
            _ => document.base.as_ref(),
        };
        base.map_or_else(|| referrer.to_string(), ToString::to_string)
    }

    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Result<Option<url::Url>, ModuleLoaderError> {
        self.0.borrow().import_map.resolve(specifier, referrer)
    }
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

fn is_http(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

fn is_http_url(candidate: &str) -> bool {
    url::Url::parse(candidate).is_ok_and(|url| is_http(&url))
}

/// The error of an import whose specifier means no address.
fn not_resolved(specifier: &str, kind: &ResolutionKind) -> ModuleLoaderError {
    ModuleLoaderError::type_error(match kind {
        ResolutionKind::DynamicImport => {
            format!("Failed to resolve module specifier '{specifier}'")
        }
        _ => format!(
            "Failed to resolve module specifier \"{specifier}\". Relative references must \
             start with either \"/\", \"./\", or \"../\"."
        ),
    })
}

/// The error of an import that no module came for.
fn not_loaded(address: &ModuleSpecifier) -> ModuleLoaderError {
    ModuleLoaderError::type_error(format!(
        "Failed to fetch dynamically imported module: {address}"
    ))
}

/// Fetches ES-module sources through chromia's active HTTP session.
pub struct BrowserModuleLoader {
    profile: StealthProfile,
    /// Cached client on the active session jar (cookie- and proxy-consistent
    /// with the page nav). `None` only if the connector failed to build.
    client: Option<HttpClient>,
    document: ModuleDocument,
}

impl BrowserModuleLoader {
    pub fn new(profile: StealthProfile) -> Self {
        let client = HttpClient::shared(&profile).ok();
        Self {
            profile,
            client,
            document: ModuleDocument::default(),
        }
    }

    /// Construct a module loader bound to a caller-provided [`HttpClient`]
    /// (preserving per-instance cookie and proxy isolation for `<script type="module">`).
    pub fn with_client(profile: StealthProfile, client: HttpClient) -> Self {
        Self {
            profile,
            client: Some(client),
            document: ModuleDocument::default(),
        }
    }

    /// Load the modules of `document`, which the runtime keeps up to date.
    pub(crate) fn with_document(mut self, document: ModuleDocument) -> Self {
        self.document = document;
        self
    }

    /// The address that the code at `referrer` means with `trimmed`.
    fn find(&self, trimmed: &str, referrer: &str) -> Result<ModuleSpecifier, ModuleLoaderError> {
        // Inline `data:` module URLs must never be joined onto the referrer.
        if is_data_uri(trimmed) {
            return ModuleSpecifier::parse(trimmed)
                .map_err(|e| ModuleLoaderError::generic(format!("invalid data: module URI: {e}")));
        }

        let effective_referrer = self.document.base_of(referrer);

        // Check the import maps of the document before falling back to standard
        // URL / relative resolution.
        if let Some(mapped) = self.document.resolve(trimmed, &effective_referrer)? {
            return Ok(mapped);
        }

        if trimmed.starts_with("//") {
            let base = url::Url::parse(&effective_referrer).map_err(|e| {
                ModuleLoaderError::generic(format!(
                    "cannot resolve protocol-relative specifier '{trimmed}': {e}"
                ))
            })?;
            base.join(trimmed)
                .map_err(|e| ModuleLoaderError::generic(e.to_string()))
        } else {
            resolve_import(trimmed, &effective_referrer)
                .map_err(|e| ModuleLoaderError::generic(e.to_string()))
        }
    }

    fn request(
        &self,
        module_specifier: &ModuleSpecifier,
        maybe_referrer: Option<&ModuleLoadReferrer>,
        wants_json: bool,
    ) -> ModuleLoadResponse {
        let refused = |why: String| ModuleLoadResponse::Sync(Err(ModuleLoaderError::generic(why)));
        let spec = module_specifier.clone();
        let url = module_specifier.to_string();

        // CSP `script-src-elem` (`parser_inserted = false`) holds for dynamic and
        // static ES module dependencies, wherever they come from.
        if let Err(violated) = check_csp(Directive::ScriptSrcElem, &spec, None, false) {
            return refused(format!("it violates the CSP directive \"{violated}\""));
        }
        if is_data_uri(&url) {
            return match decode_data_uri(&url) {
                Some(data) => {
                    let client = self.client.as_ref();
                    let module = source(&spec, data.body, &data.content_type, wants_json, client);
                    ModuleLoadResponse::Sync(module)
                }
                None => refused("it is no data, or too much".into()),
            };
        }
        if url.starts_with("blob:") {
            return match get_blob_bytes(&url) {
                Some((text, kind)) => {
                    let text = String::from_utf8_lossy(&text).into_owned();
                    let client = self.client.as_ref();
                    ModuleLoadResponse::Sync(source(&spec, text, &kind, wants_json, client))
                }
                None => refused("there is no such blob".into()),
            };
        }

        let profile = self.profile.clone();
        let client = self.client.clone();
        let referer = maybe_referrer
            .map(|r| r.specifier.to_string())
            .filter(|r| is_http_url(r))
            .or_else(|| self.document.address())
            .unwrap_or_else(|| url.clone());

        // Only validated HTTP(S) URLs may be fetched over the network.
        let Some(clean_url) = crate::script_runner::resolve_http_url(&referer, &url) else {
            return refused("it is not on the web".into());
        };

        // Fast-path check against per-client prefetched ES modules (strictly
        // AFTER `resolve_http_url` and CSP `script-src-elem` validation above).
        let pending_waiter = match prefetch::try_sync_response(client.as_ref(), &clean_url, &spec) {
            Ok(sync_resp) => return sync_resp,
            Err(waiter) => waiter,
        };

        // Acquire the RAII active-resource guard immediately so `wait_for_network_idle_ms`
        // sees the in-flight ES module load until it completes or is cancelled.
        let active_guard = crate::js_runtime::extensions::fetch_ext::track_active_resource();

        let fut = async move {
            let _active_guard = active_guard;
            let _hp_mod = crate::perf_profile::scope(crate::perf_profile::OpKind::EsModuleFetch);
            if let Some(src) = prefetch::await_pending(client.as_ref(), pending_waiter, &spec).await
            {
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
            crate::perf_profile::record_op_bytes(
                crate::perf_profile::OpKind::EsModuleFetch,
                resp.body.len() as u64,
            );
            let kind = resp.headers.get("content-type").map_or("", String::as_str);
            source(&spec, resp.text(), kind, wants_json, Some(&client))
        };
        ModuleLoadResponse::Async(Box::pin(fut))
    }
}

/// The module in an answer of the type `kind`. A server that sends its home page
/// for a script it does not have must not make a module of it.
fn source(
    address: &ModuleSpecifier,
    text: String,
    kind: &str,
    wants_json: bool,
    client: Option<&HttpClient>,
) -> Result<ModuleSource, ModuleLoaderError> {
    let essence = kind.split(';').next().unwrap_or_default().trim();
    let essence = essence.to_ascii_lowercase();
    let is_json =
        matches!(&*essence, "application/json" | "text/json") || essence.ends_with("+json");
    match wants_json {
        true if is_json => Ok(ModuleSource::new(
            ModuleType::Json,
            ModuleSourceCode::String(text.into()),
            address,
            None,
        )),
        false if is_js_mime(&essence) => Ok(script_cache::module_source(text, address, client)),
        _ => Err(ModuleLoaderError::generic(format!(
            "it is of type '{kind}'"
        ))),
    }
}

impl ModuleLoader for BrowserModuleLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
        kind: ResolutionKind,
    ) -> Result<ModuleSpecifier, ModuleLoaderError> {
        let address = self.find(specifier.trim(), referrer).map_err(|why| {
            tracing::debug!(specifier, referrer, %why, "[module] not resolved");
            not_resolved(specifier, &kind)
        })?;
        // Dynamic imports must never find out which local files there are.
        match address.scheme() {
            "http" | "https" | "data" | "blob" => Ok(address),
            _ => Err(not_loaded(&address)),
        }
    }

    fn load(
        &self,
        module_specifier: &ModuleSpecifier,
        maybe_referrer: Option<&ModuleLoadReferrer>,
        options: ModuleLoadOptions,
    ) -> ModuleLoadResponse {
        let address = module_specifier.clone();
        let failed = move |why: ModuleLoaderError| {
            tracing::debug!(%address, %why, "[module] not loaded");
            not_loaded(&address)
        };
        let wants_json = matches!(options.requested_module_type, RequestedModuleType::Json);
        match self.request(module_specifier, maybe_referrer, wants_json) {
            ModuleLoadResponse::Sync(module) => ModuleLoadResponse::Sync(module.map_err(failed)),
            ModuleLoadResponse::Async(module) => {
                ModuleLoadResponse::Async(Box::pin(async { module.await.map_err(failed) }))
            }
        }
    }

    fn code_cache_ready(
        &self,
        _specifier: ModuleSpecifier,
        number: u64,
        code: &[u8],
    ) -> Pin<Box<dyn Future<Output = ()>>> {
        script_cache::keep_module_code(number, code);
        Box::pin(std::future::ready(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loader_for(address: &str, html: &str) -> BrowserModuleLoader {
        let document = ModuleDocument::default();
        let dom = crate::html_parser::parse_html(html);
        document.enter(&dom, Some(address));
        BrowserModuleLoader::new(crate::stealth::presets::chrome_160_macos())
            .with_document(document)
    }

    #[test]
    fn resolve_falls_back_to_document_url_for_anonymous_referrers() {
        let loader = loader_for("https://crates.io/crates/tokio", "");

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
        let loader = loader_for(
            "https://www.browserscan.net/",
            r##"<script type="importmap">{ not valid json !!!</script>
            <script type="importmap">{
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
            }</script>"##,
        );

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

        let other = Dom::new();
        let address = Some("https://www.browserscan.net/");
        loader.document.enter(&other, address);
        assert!(
            loader
                .resolve(
                    "#entry",
                    "https://www.browserscan.net/",
                    ResolutionKind::Import
                )
                .is_err(),
            "another document must not see the import map of the last one"
        );
    }
}
