//! ES-module loader for document scripts and dynamic `import(...)`.
//!
//! Resolves relative specifiers (`/_app/...`, `./chunk.js`, `../shared.js`,
//! `//cdn/...`) against the module referrer or — when V8 reports an anonymous,
//! empty, or internal `ext:` referrer from classic scripts / `eval()` — against
//! the thread-local active document URL set via [`set_document_url`].
//!
//! Fetches HTTP(S) modules through the page's isolated [`HttpClient`] (with
//! CSP `script-src-elem` enforcement, 30 s fetch timeout, and RAII
//! `active_fetch_count` tracking for `wait_for_network_idle_ms`) and decodes
//! `data:` modules inline via `script_runner` with the 16 MiB pre-allocation cap.

use crate::net::HttpClient;
use crate::stealth::StealthProfile;
use deno_core::error::ModuleLoaderError;
use deno_core::{
    resolve_import, ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader,
    ModuleSource, ModuleSourceCode, ModuleSpecifier, ModuleType, ResolutionKind,
};
use std::cell::RefCell;
use std::time::Duration;

thread_local! {
    /// Active document URL for the V8 isolate running on the current OS thread.
    /// Used as the fallback base URL when V8 invokes `ModuleLoader::resolve`
    /// with `<anonymous>`, empty, or non-HTTP(S) referrers (e.g. dynamic
    /// `import("/_app/...")` from classic inline scripts or `evaluate()`).
    static ACTIVE_DOCUMENT_URL: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Update the active document URL on the current V8 thread for relative
/// dynamic `import(...)` resolution.
pub fn set_document_url(url: &str) {
    let trimmed = url.trim();
    ACTIVE_DOCUMENT_URL.with(|cell| {
        let mut slot = cell.borrow_mut();
        if trimmed.is_empty() {
            *slot = None;
        } else if slot.as_deref() != Some(trimmed) {
            *slot = Some(trimmed.to_string());
        }
    });
}

/// Return the active document URL recorded on the current V8 thread, if any.
pub fn current_document_url() -> Option<String> {
    ACTIVE_DOCUMENT_URL.with(|cell| cell.borrow().clone())
}

fn is_http_url(candidate: &str) -> bool {
    url::Url::parse(candidate)
        .map(|u| matches!(u.scheme(), "http" | "https"))
        .unwrap_or(false)
}

/// Fetches ES-module sources through browser_oxide's active HTTP session.
pub struct BrowserModuleLoader {
    profile: StealthProfile,
    /// Cached client on the active session jar (cookie- and proxy-consistent
    /// with the page nav). `None` only if the connector failed to build.
    client: Option<HttpClient>,
}

impl BrowserModuleLoader {
    pub fn new(profile: StealthProfile) -> Self {
        let client = HttpClient::shared(&profile).ok();
        Self { profile, client }
    }

    /// Construct a module loader bound to a caller-provided [`HttpClient`]
    /// (preserving per-instance cookie and proxy isolation for `<script type="module">`).
    pub fn with_client(profile: StealthProfile, client: HttpClient) -> Self {
        Self {
            profile,
            client: Some(client),
        }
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
        let effective_referrer = if is_http_url(referrer) {
            referrer.to_string()
        } else if let Some(doc_url) = current_document_url().filter(|u| is_http_url(u)) {
            doc_url
        } else {
            referrer.to_string()
        };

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
                    ModuleLoadResponse::Sync(Ok(ModuleSource::new(
                        ModuleType::JavaScript,
                        ModuleSourceCode::String(code.into()),
                        &spec,
                        None,
                    )))
                }
                crate::script_runner::DataScriptResolution::BlockedByCsp(violated) => {
                    eprintln!(
                        "[csp] Refused to load module '{}' because it violates Content Security Policy directive: \"{}\".",
                        url, violated
                    );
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
            eprintln!(
                "[csp] Refused to load module '{}' because it violates Content Security Policy directive: \"{}\".",
                clean_url, violated
            );
            return ModuleLoadResponse::Sync(Err(ModuleLoaderError::generic(format!(
                "Refused to load module '{clean_url}' because it violates CSP directive \"{violated}\""
            ))));
        }

        // Acquire the RAII active-fetch guard immediately so `wait_for_network_idle_ms`
        // sees the in-flight ES module load until it completes or is cancelled.
        let active_guard = crate::js_runtime::extensions::fetch_ext::track_active_fetch();

        let fut = async move {
            let _active_guard = active_guard;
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
            Ok(ModuleSource::new(
                ModuleType::JavaScript,
                ModuleSourceCode::String(code.into()),
                &spec,
                None,
            ))
        };
        ModuleLoadResponse::Async(Box::pin(fut))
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
}
