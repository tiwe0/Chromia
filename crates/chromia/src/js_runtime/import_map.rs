//! Import maps of a document (`<script type="importmap">`): which address the
//! specifier of a module means, by `imports` and `scopes`.

use std::collections::HashMap;

use deno_core::error::ModuleLoaderError;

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
pub(super) struct ParsedImportMap {
    imports: SpecifierMap,
    /// `(normalized_scope_prefix_url, SpecifierMap)` sorted longest scope prefix first.
    scopes: Vec<(String, SpecifierMap)>,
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

pub(super) fn parse_and_merge_import_map(
    dst: &mut ParsedImportMap,
    raw_json: &str,
    base: &url::Url,
) {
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
    pub(super) fn resolve(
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
