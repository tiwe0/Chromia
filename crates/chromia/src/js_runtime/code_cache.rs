//! Bounded LRU V8 script & ES module bytecode cache (`v8::ScriptCompiler::CachedData`).
//!
//! Caches deterministic V8 bytecode keyed strictly by
//! `(source_len, sha256(source), v8_version_tag, is_module)` so repeated loads
//! of large third-party bundles (e.g. X.com ES modules or Wikipedia MediaWiki
//! bundles) across navigations or tabs skip V8 parsing and bytecode generation
//! with zero cross-profile state leakage and zero hash-collision risk.
//!
//! Set `CHROMIA_NO_CODE_CACHE=1` to disable caching for deterministic A/B
//! benchmarks or debugging.

use deno_core::{ModuleSpecifier, SourceCodeCacheInfo, v8};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

/// Minimum script source length (`4 KiB`) eligible for bytecode caching.
/// Smaller scripts compile faster from source than hashing/copying bytecode.
pub const MIN_SCRIPT_BYTES: usize = 4 * 1024;
/// Maximum cached bytecode size for a single entry (`4 MiB`).
pub const MAX_SINGLE_ENTRY_BYTES: usize = 4 * 1024 * 1024;
/// Default maximum number of cached bytecode entries.
pub const DEFAULT_MAX_ENTRIES: usize = 256;
/// Default maximum aggregate cached bytecode budget (`32 MiB`).
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
/// Maximum pending ES module `(specifier, u64_hash) -> CodeCacheKey` mappings.
const MAX_PENDING_MODULES: usize = 256;
/// Maximum prevented module specifiers remembered after V8 warning purge.
const MAX_PREVENTED_MODULES: usize = 256;

/// Returns `true` unless `CHROMIA_NO_CODE_CACHE` is set to a truthy value.
pub fn is_enabled() -> bool {
    !std::env::var_os("CHROMIA_NO_CODE_CACHE")
        .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
}

/// Collision-resistant bytecode cache key.
///
/// Includes exact source byte length, full 256-bit SHA-256 content hash,
/// V8's runtime [`v8::script_compiler::cached_data_version_tag`], and whether
/// the compilation unit is an ES module or classic script.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CodeCacheKey {
    pub source_len: usize,
    pub sha256: [u8; 32],
    pub v8_version_tag: u32,
    pub is_module: bool,
}

impl CodeCacheKey {
    /// Compute the canonical cache key for `source` under the active V8 build.
    pub fn for_source(source: &str, is_module: bool) -> Self {
        let digest = Sha256::digest(source.as_bytes());
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&digest);
        Self {
            source_len: source.len(),
            sha256,
            v8_version_tag: v8::script_compiler::cached_data_version_tag(),
            is_module,
        }
    }

    /// Derive a 64-bit tag for `deno_core::SourceCodeCacheInfo::hash`.
    pub(crate) fn short_hash(&self) -> u64 {
        u64::from_le_bytes([
            self.sha256[0],
            self.sha256[1],
            self.sha256[2],
            self.sha256[3],
            self.sha256[4],
            self.sha256[5],
            self.sha256[6],
            self.sha256[7],
        ])
    }
}

/// Point-in-time metrics snapshot for [`CodeCacheStore`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodeCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub stores: u64,
    pub rejections: u64,
    pub evictions: u64,
    pub entries: usize,
    pub total_bytes: usize,
}

/// Outcome returned by [`compile_classic_script_with_store`] for diagnostics and testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileCacheOutcome {
    /// Caching disabled or script shorter than [`MIN_SCRIPT_BYTES`].
    Bypassed,
    /// Cache miss; compiled from source and stored fresh bytecode.
    MissStored,
    /// Cache miss; compiled from source (or failed), no bytecode stored.
    MissNotCached,
    /// Cache hit; V8 accepted the cached bytecode (`rejected() == false`).
    HitAccepted,
    /// Cache hit; V8 rejected stale/corrupt bytecode and fell back cleanly.
    HitRejectedFallback,
}

struct CacheEntry {
    data: Arc<[u8]>,
    access_seq: u64,
}

/// Bounded LRU store of V8 bytecode blobs.
pub struct CodeCacheStore {
    max_entries: usize,
    max_total_bytes: usize,
    total_bytes: usize,
    seq: u64,
    entries: HashMap<CodeCacheKey, CacheEntry>,
    pending_modules: HashMap<(String, u64), (CodeCacheKey, u64)>,
    prevented_modules: HashSet<String>,
    hits: u64,
    misses: u64,
    stores: u64,
    rejections: u64,
    evictions: u64,
}

impl Default for CodeCacheStore {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_ENTRIES, DEFAULT_MAX_TOTAL_BYTES)
    }
}

impl CodeCacheStore {
    /// Create a bounded bytecode LRU store with explicit entry and byte caps.
    pub fn new(max_entries: usize, max_total_bytes: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            max_total_bytes: max_total_bytes.max(1),
            total_bytes: 0,
            seq: 0,
            entries: HashMap::new(),
            pending_modules: HashMap::new(),
            prevented_modules: HashSet::new(),
            hits: 0,
            misses: 0,
            stores: 0,
            rejections: 0,
            evictions: 0,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    /// Look up cached bytecode for `key`, refreshing its LRU position on hit.
    pub fn get(&mut self, key: &CodeCacheKey) -> Option<Arc<[u8]>> {
        let seq = self.next_seq();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.access_seq = seq;
            self.hits = self.hits.saturating_add(1);
            Some(Arc::clone(&entry.data))
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }

    /// Insert or replace cached bytecode for `key`, evicting LRU entries as
    /// needed to honor `max_entries` and `max_total_bytes`.
    pub fn insert(&mut self, key: CodeCacheKey, data: Arc<[u8]>) -> bool {
        let size = data.len();
        if size == 0 || size > MAX_SINGLE_ENTRY_BYTES || size > self.max_total_bytes {
            return false;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.data.len());
        }
        while self.entries.len() >= self.max_entries
            || self.total_bytes.saturating_add(size) > self.max_total_bytes
        {
            let lru_key = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.access_seq)
                .map(|(k, _)| k.clone());
            let Some(evict_key) = lru_key else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&evict_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.data.len());
                self.evictions = self.evictions.saturating_add(1);
            }
        }
        let seq = self.next_seq();
        self.total_bytes = self.total_bytes.saturating_add(size);
        self.entries.insert(
            key,
            CacheEntry {
                data,
                access_seq: seq,
            },
        );
        self.stores = self.stores.saturating_add(1);
        true
    }

    /// Evict a single key (e.g. after V8 rejects stale cached bytecode).
    pub fn remove(&mut self, key: &CodeCacheKey) -> bool {
        if let Some(old) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.data.len());
            true
        } else {
            false
        }
    }

    /// Record a rejected cache attempt.
    pub fn record_rejection(&mut self) {
        self.rejections = self.rejections.saturating_add(1);
    }

    /// Snapshot current occupancy and counters.
    pub fn stats(&self) -> CodeCacheStats {
        CodeCacheStats {
            hits: self.hits,
            misses: self.misses,
            stores: self.stores,
            rejections: self.rejections,
            evictions: self.evictions,
            entries: self.entries.len(),
            total_bytes: self.total_bytes,
        }
    }

    /// Clear all cached entries and pending module mappings.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.pending_modules.clear();
        self.prevented_modules.clear();
        self.total_bytes = 0;
    }

    fn remember_pending_module(&mut self, spec: &str, hash: u64, key: CodeCacheKey) {
        while self.pending_modules.len() >= MAX_PENDING_MODULES {
            let oldest = self
                .pending_modules
                .iter()
                .min_by_key(|(_, (_, seq))| *seq)
                .map(|(k, _)| k.clone());
            let Some(k) = oldest else {
                break;
            };
            self.pending_modules.remove(&k);
        }
        let seq = self.next_seq();
        self.pending_modules
            .insert((spec.to_string(), hash), (key, seq));
    }

    fn take_pending_module(&mut self, spec: &str, hash: u64) -> Option<CodeCacheKey> {
        self.pending_modules
            .remove(&(spec.to_string(), hash))
            .map(|(k, _)| k)
    }

    fn purge_module(&mut self, spec: &str) {
        let stale_keys: Vec<CodeCacheKey> = self
            .pending_modules
            .iter()
            .filter(|((s, _), _)| s == spec)
            .map(|(_, (k, _))| k.clone())
            .collect();
        for key in stale_keys {
            if self.remove(&key) {
                self.record_rejection();
            }
        }
        self.pending_modules.retain(|(s, _), _| s != spec);
        if self.prevented_modules.len() >= MAX_PREVENTED_MODULES {
            self.prevented_modules.clear();
        }
        self.prevented_modules.insert(spec.to_string());
    }
}

fn global_store() -> &'static Mutex<CodeCacheStore> {
    static STORE: OnceLock<Mutex<CodeCacheStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(CodeCacheStore::default()))
}

/// Snapshot process-wide V8 bytecode cache statistics.
pub fn global_stats() -> CodeCacheStats {
    global_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stats()
}

/// Clear the process-wide V8 bytecode cache (intended for tests and benchmarks).
pub fn clear_global_cache() {
    global_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Compile a classic script using the process-wide V8 bytecode cache.
///
/// Scripts shorter than [`MIN_SCRIPT_BYTES`] (or when `CHROMIA_NO_CODE_CACHE=1`)
/// compile directly via `v8::Script::compile` with zero hashing overhead.
pub(crate) fn compile_classic_script<'s>(
    tc_scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::String>,
    code: &str,
    origin: Option<&v8::ScriptOrigin<'s>>,
) -> Option<v8::Local<'s, v8::Script>> {
    if !is_enabled() || code.len() < MIN_SCRIPT_BYTES {
        return v8::Script::compile(tc_scope, source, origin);
    }
    let (script, _) = compile_classic_script_with_store(
        tc_scope,
        source,
        code,
        origin,
        global_store(),
        MIN_SCRIPT_BYTES,
    );
    script
}

/// Compile a classic script against an explicit `store` and `min_bytes`
/// threshold, returning both the compiled script and the [`CompileCacheOutcome`].
pub fn compile_classic_script_with_store<'s>(
    tc_scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::String>,
    code: &str,
    origin: Option<&v8::ScriptOrigin<'s>>,
    store: &Mutex<CodeCacheStore>,
    min_bytes: usize,
) -> (Option<v8::Local<'s, v8::Script>>, CompileCacheOutcome) {
    if code.len() < min_bytes {
        return (
            v8::Script::compile(tc_scope, source, origin),
            CompileCacheOutcome::Bypassed,
        );
    }

    let key = CodeCacheKey::for_source(code, false);
    let cached = {
        let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&key)
    };

    if let Some(cached_bytes) = cached {
        let mut sc_source = v8::script_compiler::Source::new_with_cached_data(
            source,
            origin,
            v8::CachedData::new(&cached_bytes),
        );
        let maybe_script = v8::script_compiler::compile(
            tc_scope,
            &mut sc_source,
            v8::script_compiler::CompileOptions::ConsumeCodeCache,
            v8::script_compiler::NoCacheReason::NoReason,
        );
        let rejected = sc_source
            .get_cached_data()
            .is_none_or(v8::CachedData::rejected);
        if !rejected {
            return (maybe_script, CompileCacheOutcome::HitAccepted);
        }

        // V8 rejected the cached bytes (corrupt, version/flag mismatch, etc.).
        // Evict stale entry and refresh with freshly compiled bytecode if compilation succeeded.
        let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
        guard.record_rejection();
        guard.remove(&key);
        drop(guard);

        if let Some(script) = maybe_script {
            if let Some(fresh_cd) = script.get_unbound_script(tc_scope).create_code_cache() {
                let slice: &[u8] = &fresh_cd;
                let bytes: Arc<[u8]> = Arc::from(slice);
                let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                guard.insert(key, bytes);
            }
            return (Some(script), CompileCacheOutcome::HitRejectedFallback);
        }
        return (None, CompileCacheOutcome::HitRejectedFallback);
    }

    let mut sc_source = v8::script_compiler::Source::new(source, origin);
    let maybe_script = v8::script_compiler::compile(
        tc_scope,
        &mut sc_source,
        v8::script_compiler::CompileOptions::NoCompileOptions,
        v8::script_compiler::NoCacheReason::NoReason,
    );
    let Some(script) = maybe_script else {
        return (None, CompileCacheOutcome::MissNotCached);
    };

    let stored = if let Some(cd) = script.get_unbound_script(tc_scope).create_code_cache() {
        let slice: &[u8] = &cd;
        let bytes: Arc<[u8]> = Arc::from(slice);
        let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key, bytes)
    } else {
        false
    };
    let outcome = if stored {
        CompileCacheOutcome::MissStored
    } else {
        CompileCacheOutcome::MissNotCached
    };
    (Some(script), outcome)
}

/// Attach V8 bytecode cache lookup metadata onto a [`deno_core::ModuleSource`]
/// when its source code is eligible (`>= MIN_SCRIPT_BYTES` and enabled).
pub(crate) fn attach_module_code_cache(
    source: &mut deno_core::ModuleSource,
    specifier: &ModuleSpecifier,
) {
    if source.code_cache.is_some() {
        return;
    }
    if let deno_core::ModuleSourceCode::String(ref code) = source.code {
        source.code_cache = module_code_cache_info(specifier, code.as_str());
    }
}

/// Build `deno_core::SourceCodeCacheInfo` for an ES module loaded by
/// [`crate::js_runtime::module_loader::BrowserModuleLoader`].
pub(crate) fn module_code_cache_info(
    specifier: &ModuleSpecifier,
    code: &str,
) -> Option<SourceCodeCacheInfo> {
    if !is_enabled() || code.len() < MIN_SCRIPT_BYTES {
        return None;
    }
    let spec_str = specifier.as_str();
    let key = CodeCacheKey::for_source(code, true);
    let hash = key.short_hash();

    let mut guard = global_store().lock().unwrap_or_else(|e| e.into_inner());
    if guard.prevented_modules.contains(spec_str) {
        return None;
    }
    let data = guard.get(&key).map(|b| Cow::Owned(b.to_vec()));
    guard.remember_pending_module(spec_str, hash, key);
    Some(SourceCodeCacheInfo { hash, data })
}

/// Store V8-generated ES module bytecode delivered by `ModuleLoader::code_cache_ready`.
pub(crate) fn store_module_code_cache(specifier: &ModuleSpecifier, hash: u64, bytes: &[u8]) {
    if !is_enabled() || bytes.is_empty() || bytes.len() > MAX_SINGLE_ENTRY_BYTES {
        return;
    }
    let mut guard = global_store().lock().unwrap_or_else(|e| e.into_inner());
    if guard.prevented_modules.contains(specifier.as_str()) {
        return;
    }
    let Some(key) = guard.take_pending_module(specifier.as_str(), hash) else {
        return;
    };
    guard.insert(key, Arc::from(bytes));
}

/// Compile and execute a classic script inside `scope` using the process-wide
/// V8 bytecode cache, formatting any compile or runtime V8 exception cleanly.
pub(crate) fn compile_and_run_classic_script(
    scope: &mut v8::PinScope<'_, '_>,
    code: &str,
    name: Option<&str>,
) -> Result<String, deno_core::error::AnyError> {
    let source = v8::String::new(scope, code)
        .ok_or_else(|| deno_core::error::AnyError::msg("failed to create V8 string"))?;

    let script_origin = name.map(|n| {
        let resource_name: v8::Local<v8::Value> = v8::String::new(scope, n).unwrap().into();
        v8::ScriptOrigin::new(
            scope,
            resource_name,
            0,
            0,
            false,
            0,
            None,
            false,
            false,
            false,
            None,
        )
    });

    v8::tc_scope!(let tc_scope, scope);
    let script = compile_classic_script(tc_scope, source, code, script_origin.as_ref())
        .ok_or_else(|| {
            let exc = tc_scope.exception();
            format_tc_exception(tc_scope, exc, "script compilation failed")
        })?;
    match script.run(tc_scope) {
        Some(value) => Ok(value
            .to_string(tc_scope)
            .map(|s| s.to_rust_string_lossy(tc_scope))
            .unwrap_or_default()),
        None => {
            let exc = tc_scope.exception();
            Err(format_tc_exception(
                tc_scope,
                exc,
                "script execution failed",
            ))
        }
    }
}

fn format_tc_exception(
    scope: &mut v8::PinScope<'_, '_>,
    exception: Option<v8::Local<'_, v8::Value>>,
    fallback: &'static str,
) -> deno_core::error::AnyError {
    let Some(exception) = exception else {
        return deno_core::error::AnyError::msg(fallback);
    };
    let msg = exception
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    deno_core::error::AnyError::msg(msg)
}

/// Construct a JavaScript [`deno_core::ModuleSource`] with V8 bytecode cache
/// lookup metadata attached when eligible.
pub(crate) fn make_js_module_source(
    specifier: &ModuleSpecifier,
    code: String,
) -> deno_core::ModuleSource {
    let cc = module_code_cache_info(specifier, &code);
    deno_core::ModuleSource::new(
        deno_core::ModuleType::JavaScript,
        deno_core::ModuleSourceCode::String(code.into()),
        specifier,
        cc,
    )
}

/// Purge cached/pending metadata for a module specifier flagged by V8.
pub(crate) fn purge_module_code_cache(specifier: &str) {
    let mut guard = global_store().lock().unwrap_or_else(|e| e.into_inner());
    guard.purge_module(specifier);
}

std::thread_local! {
    static STAGED_MODULE_SOURCE: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

/// RAII guard staging a prefetched or inline ES module body on the current
/// thread so `JsRuntime::load_side_es_module(&spec)` routes through
/// `BrowserModuleLoader::load` and participates in V8 bytecode caching
/// (unlike `load_side_es_module_from_code`, which passes `code_cache: None`).
pub(crate) struct StagedModuleGuard {
    specifier: String,
    prev: Option<(String, String)>,
}

impl StagedModuleGuard {
    pub(crate) fn stage(specifier: &str, code: String) -> Self {
        let prev = STAGED_MODULE_SOURCE
            .with(|cell| cell.borrow_mut().replace((specifier.to_string(), code)));
        Self {
            specifier: specifier.to_string(),
            prev,
        }
    }
}

impl Drop for StagedModuleGuard {
    fn drop(&mut self) {
        STAGED_MODULE_SOURCE.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.as_ref().is_some_and(|(s, _)| s == &self.specifier)
                || (slot.is_none() && self.prev.is_some())
            {
                *slot = self.prev.take();
            }
        });
    }
}

/// Consume staged ES module source matching `specifier` and wrap it as a sync
/// [`deno_core::ModuleLoadResponse`] with V8 bytecode cache metadata attached.
pub(crate) fn take_staged_module_response(
    specifier: &ModuleSpecifier,
) -> Option<deno_core::ModuleLoadResponse> {
    let code = STAGED_MODULE_SOURCE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_some_and(|(s, _)| s == specifier.as_str()) {
            slot.take().map(|(_, code)| code)
        } else {
            None
        }
    })?;
    Some(deno_core::ModuleLoadResponse::Sync(Ok(
        make_js_module_source(specifier, code),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_store_evicts_by_entry_and_byte_budget() {
        let mut store = CodeCacheStore::new(3, 100);
        let k1 = CodeCacheKey {
            source_len: 10,
            sha256: [1; 32],
            v8_version_tag: 1,
            is_module: false,
        };
        let k2 = CodeCacheKey {
            source_len: 10,
            sha256: [2; 32],
            v8_version_tag: 1,
            is_module: false,
        };
        let k3 = CodeCacheKey {
            source_len: 10,
            sha256: [3; 32],
            v8_version_tag: 1,
            is_module: false,
        };
        let k4 = CodeCacheKey {
            source_len: 10,
            sha256: [4; 32],
            v8_version_tag: 1,
            is_module: false,
        };

        assert!(store.insert(k1.clone(), Arc::from(vec![0u8; 40])));
        assert!(store.insert(k2.clone(), Arc::from(vec![0u8; 40])));
        // Touch k1 so k2 becomes LRU.
        assert!(store.get(&k1).is_some());
        // Adding 40B exceeds 100B budget -> evicts k2 (LRU).
        assert!(store.insert(k3.clone(), Arc::from(vec![0u8; 40])));
        assert!(store.get(&k2).is_none());
        assert_eq!(store.stats().total_bytes, 80);
        assert_eq!(store.stats().evictions, 1);

        // Adding 40B again evicts k1 (now older than k3 because k3 was inserted after k1 get).
        assert!(store.insert(k4.clone(), Arc::from(vec![0u8; 40])));
        assert_eq!(store.stats().total_bytes, 80);
        assert!(store.get(&k3).is_some());
        assert!(store.get(&k4).is_some());
        // Oversized single entry is rejected without corrupting state.
        assert!(!store.insert(k2, Arc::from(vec![0u8; 120])));
        assert_eq!(store.stats().total_bytes, 80);
    }
}
