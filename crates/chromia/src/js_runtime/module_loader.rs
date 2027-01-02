//! ES-module loader for document scripts and dynamic `import(...)`.
//!
//! Resolves import-map bare/prefix/scoped specifiers first, then relative
//! specifiers (`/_app/...`, `./chunk.js`, `../shared.js`, `//cdn/...`) against
//! the module referrer or — when V8 reports an anonymous, empty, or internal
//! `ext:` referrer from classic scripts / `eval()` — against the document that
//! the modules belong to, `ModuleDocument`. Inline modules come from there too.
//!
//! Fetches HTTP(S) modules through the page's isolated [`HttpClient`] (with
//! CSP `script-src-elem` enforcement, 30 s fetch timeout, and RAII
//! `active_fetch_count` tracking for `wait_for_network_idle_ms`) and decodes
//! `data:` modules inline via `script_runner` with the 16 MiB pre-allocation cap.
//! A request ends with the document that it is for.
//!
//! Errors say what Chrome says, as pages look for these words to load a new
//! version of themselves. The reason is in the log.

#[path = "module_prefetch.rs"]
pub(crate) mod prefetch;

use crate::js_runtime::extensions::fetch_ext::{LONG_POLL_EXEMPT_AGE, check_csp};
use crate::js_runtime::extensions::worker_ext::get_blob_bytes;
use crate::js_runtime::module_document::{ModuleDocument, is_http};
use crate::js_runtime::script_cache;
use crate::net::HttpClient;
use crate::net::csp::Directive;
use crate::script_runner::{decode_data_uri, is_data_uri, is_js_mime};
use crate::stealth::StealthProfile;
use deno_core::error::ModuleLoaderError;
use deno_core::{
    ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader, ModuleSource,
    ModuleSourceCode, ModuleSpecifier, ModuleType, RequestedModuleType, ResolutionKind,
    resolve_import, unsync,
};
use std::pin::Pin;
use std::time::Duration;
use tokio::task::AbortHandle;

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

/// How the error of an import begins that no module came for.
pub(crate) const NOT_LOADED: &str = "Failed to fetch dynamically imported module: ";

fn not_loaded(address: &ModuleSpecifier) -> ModuleLoaderError {
    ModuleLoaderError::type_error(format!("{NOT_LOADED}{address}"))
}

/// Let `request` go on while nobody asks for its outcome, as the event loop of a
/// page stands still between two commands. Other tabs may wait for the connection
/// that it opens. It ends with the future that is returned.
async fn on_its_own<T: 'static>(
    request: impl Future<Output = Result<T, ModuleLoaderError>> + 'static,
) -> Result<T, ModuleLoaderError> {
    struct End(AbortHandle);

    impl Drop for End {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    let request = unsync::spawn(request);
    let _end = End(request.abort_handle());
    let outcome = request.await;
    outcome.unwrap_or_else(|error| Err(ModuleLoaderError::generic(error.to_string())))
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
                    let kind = data.content_type.clone();
                    let module = source(&spec, data.into_text(), &kind, wants_json, client);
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
            .map(|referrer| {
                let mut address = referrer.specifier.clone();
                address.set_fragment(None);
                address.to_string()
            })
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
        let load = self.document.load(LONG_POLL_EXEMPT_AGE, fut);
        ModuleLoadResponse::Async(Box::pin(on_its_own(load)))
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
        let parse = |address| {
            ModuleSpecifier::parse(address)
                .map_err(|error| ModuleLoaderError::generic(error.to_string()))
        };
        if self.document.has_given(specifier) {
            return parse(specifier);
        }
        let address = match self.document.is_starter(referrer) {
            true => parse(specifier),
            false => self.find(specifier.trim(), referrer),
        };
        let address = address.map_err(|why| {
            tracing::debug!(specifier, referrer, %why, "[module] not resolved");
            not_resolved(specifier, &kind)
        })?;
        // Dynamic imports must never find out which local files there are.
        match address.scheme() {
            "http" | "https" | "data" | "blob" => Ok(address),
            _ => Err(not_loaded(&address)),
        }
    }

    fn import_meta_resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Result<ModuleSpecifier, ModuleLoaderError> {
        if self.document.is_signal(referrer) {
            return ModuleSpecifier::parse(referrer)
                .map_err(|error| ModuleLoaderError::generic(error.to_string()));
        }
        self.resolve(specifier, referrer, ResolutionKind::DynamicImport)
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
        if let Some(code) = self.document.take_code(module_specifier.as_str()) {
            let text = ModuleSourceCode::String(code.text.into());
            let module = ModuleSource::new(ModuleType::JavaScript, text, module_specifier, None);
            return match code.turn {
                None => ModuleLoadResponse::Sync(Ok(module)),
                Some(turn) => ModuleLoadResponse::Async(Box::pin(async move {
                    let never = |_| failed(ModuleLoaderError::generic("its turn never came"));
                    turn.await.map(|()| module).map_err(never)
                })),
            };
        }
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
    use crate::dom::Dom;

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
