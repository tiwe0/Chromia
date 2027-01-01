//! The scripts of all pages of the process.
//!
//! Most pages of a site load the same scripts, and many sites the same
//! libraries. So the text of a script is in memory once, and the isolates of all
//! pages read it there. When a script comes for the second time its compiled
//! code is kept, and from then on V8 does not have to parse it again. Chrome
//! does the same with the files of its cache.

use deno_core::{
    JsRuntime, ModuleSource, ModuleSourceCode, ModuleSpecifier, ModuleType, SourceCodeCacheInfo, v8,
};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::c_char;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

/// Shorter scripts are not worth it.
const MIN_LEN: usize = 4096;
/// How many bytes of compiled code are kept.
const MAX_CODE: usize = 32 << 20;
/// How many scripts are remembered.
const MAX_SCRIPTS: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    /// The SHA-256 of the text. V8 only compares the lengths, so with a weaker
    /// hash a page could make other pages run its code in place of their own.
    hash: [u8; 32],
    is_module: bool,
}

/// A script in the form in which V8 reads it.
#[derive(Clone)]
enum Text {
    Latin1(Arc<[u8]>),
    Utf16(Arc<[u16]>),
}

#[derive(Default)]
struct Known {
    /// The text, as long as a page uses it. That of modules is not shared.
    text: Option<Text>,
    code: Option<Arc<[u8]>>,
    /// How often the script was compiled.
    times: u32,
    /// [`Cache::now`] when it was compiled last.
    used: u64,
}

#[derive(Default)]
struct Cache {
    scripts: HashMap<Key, Known>,
    /// Whose text is at an address.
    texts: HashMap<usize, Key>,
    /// The modules whose code is kept, by the number that `deno_core` has for
    /// them.
    modules: HashMap<u64, Key>,
    /// The bytes of all compiled code.
    code_len: usize,
    /// How many scripts were compiled.
    now: u64,
}

/// V8 may give a text back whenever it is called, so nothing calls it while
/// this is locked.
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// Scripts of a page whose code is to be kept when the page has started. By
/// then it includes the functions that were called.
#[derive(Default)]
struct NewCode(Vec<(Key, v8::Global<v8::UnboundScript>)>);

/// Compile a classic script.
pub(crate) fn compile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    script: &str,
    origin: Option<&v8::ScriptOrigin>,
) -> Option<v8::Local<'s, v8::Script>> {
    if script.len() < MIN_LEN {
        let text = v8::String::new(scope, script)?;
        return v8::Script::compile(scope, text, origin);
    }
    let key = Key::new(script, false);
    let (code, times) = cache().meet(key);
    let text = cache().share(key, script).to_v8(scope)?;
    if let Some(code) = code {
        let code = v8::CachedData::new(&code);
        let mut source = v8::script_compiler::Source::new_with_cached_data(text, origin, code);
        let script = v8::script_compiler::compile(
            scope,
            &mut source,
            v8::script_compiler::CompileOptions::ConsumeCodeCache,
            v8::script_compiler::NoCacheReason::NoReason,
        );
        if source.get_cached_data().is_some_and(|code| code.rejected()) {
            cache().keep_code(&key, None);
        }
        return script;
    }
    let script = v8::Script::compile(scope, text, origin)?;
    if times == 2 {
        let unbound = script.get_unbound_script(scope);
        let unbound = v8::Global::new(scope, unbound);
        let state = JsRuntime::op_state_from(scope);
        let mut state = state.borrow_mut();
        if !state.has::<NewCode>() {
            state.put(NewCode::default());
        }
        state.borrow_mut::<NewCode>().0.push((key, unbound));
    }
    Some(script)
}

/// Keep the compiled code of the scripts that came for the second time. Call
/// this when the page has nothing to do.
pub(crate) fn keep_new_code(scope: &mut v8::PinScope) {
    let state = JsRuntime::op_state_from(scope);
    let Some(NewCode(scripts)) = state.borrow_mut().try_take() else {
        return;
    };
    for (key, script) in scripts {
        let code = v8::Local::new(scope, script).create_code_cache();
        let code = code.map(|code| Arc::from(&**code));
        cache().keep_code(&key, code);
    }
}

/// The source of a module, with its compiled code if that is kept.
pub(crate) fn module_source(script: String, specifier: &ModuleSpecifier) -> ModuleSource {
    let code = if script.len() < MIN_LEN {
        None
    } else {
        cache().meet_module(Key::new(&script, true))
    };
    let script = ModuleSourceCode::String(script.into());
    ModuleSource::new(ModuleType::JavaScript, script, specifier, code)
}

/// Keep the compiled code of a module that came for the second time.
pub(crate) fn keep_module_code(number: u64, code: &[u8]) {
    let mut cache = cache();
    if let Some(key) = cache.modules.get(&number).copied() {
        cache.keep_code(&key, Some(code.into()));
    }
}

fn cache() -> MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Key {
    fn new(script: &str, is_module: bool) -> Self {
        let hash = Sha256::digest(script).into();
        Self { hash, is_module }
    }

    fn number(&self) -> u64 {
        let [a, b, c, d, e, f, g, h, ..] = self.hash;
        u64::from_ne_bytes([a, b, c, d, e, f, g, h])
    }
}

impl Cache {
    /// Take note of a script that is to be compiled. Returns its compiled code,
    /// and how often it was compiled, now included.
    fn meet(&mut self, key: Key) -> (Option<Arc<[u8]>>, u32) {
        self.now += 1;
        if self.scripts.len() >= MAX_SCRIPTS && !self.scripts.contains_key(&key) {
            self.forget_half();
        }
        let known = self.scripts.entry(key).or_default();
        known.times += 1;
        known.used = self.now;
        (known.code.clone(), known.times)
    }

    /// Like [`Self::meet`]. The answer makes `deno_core` start the module from
    /// its code, or call [`keep_module_code`].
    fn meet_module(&mut self, key: Key) -> Option<SourceCodeCacheInfo> {
        let (code, times) = self.meet(key);
        if code.is_none() && times != 2 {
            return None;
        }
        self.modules.insert(key.number(), key);
        Some(SourceCodeCacheInfo {
            hash: key.number(),
            data: code.map(|code| Cow::Owned(code.to_vec())),
        })
    }

    /// The text of a script in the memory that all pages share.
    fn share(&mut self, key: Key, script: &str) -> Text {
        let known = self.scripts.entry(key).or_default();
        let text = known.text.get_or_insert_with(|| Text::new(script));
        self.texts.insert(text.address(), key);
        text.clone()
    }

    /// Forget a text if the page that gives it back was the last one.
    fn take_back(&mut self, text: Text) {
        if text.users() > 2 {
            return; // somebody besides the cache and `text`
        }
        let key = self.texts.remove(&text.address());
        if let Some(known) = key.and_then(|key| self.scripts.get_mut(&key)) {
            known.text = None;
        }
    }

    /// Forget the scripts that were not compiled for the longest time.
    fn forget_half(&mut self) {
        let mut times: Vec<u64> = self.scripts.values().map(|known| known.used).collect();
        let middle = times.len() / 2;
        let (_, &mut limit, _) = times.select_nth_unstable(middle);
        self.scripts.retain(|_, known| known.used >= limit);
        self.texts.retain(|_, key| self.scripts.contains_key(key));
        self.modules.retain(|_, key| self.scripts.contains_key(key));
        let codes = self
            .scripts
            .values()
            .filter_map(|known| known.code.as_ref());
        self.code_len = codes.map(|code| code.len()).sum();
    }

    /// Keep `code` for a script, or drop what was kept.
    fn keep_code(&mut self, key: &Key, code: Option<Arc<[u8]>>) {
        let Some(known) = self.scripts.get_mut(key) else {
            return;
        };
        self.code_len += code.as_ref().map_or(0, |code| code.len());
        self.code_len -= known.code.take().map_or(0, |code| code.len());
        known.code = code;
        while self.code_len > MAX_CODE {
            let with_code = self
                .scripts
                .values_mut()
                .filter(|known| known.code.is_some());
            let Some(oldest) = with_code.min_by_key(|known| known.used) else {
                break;
            };
            self.code_len -= oldest.code.take().map_or(0, |code| code.len());
        }
    }
}

impl Text {
    fn new(script: &str) -> Self {
        if script.is_ascii() {
            return Self::Latin1(script.as_bytes().into());
        }
        let latin1: Result<Arc<[u8]>, _> = script.chars().map(u8::try_from).collect();
        match latin1 {
            Ok(text) => Self::Latin1(text),
            Err(_) => Self::Utf16(script.encode_utf16().collect()),
        }
    }

    fn address(&self) -> usize {
        match self {
            Self::Latin1(text) => text.as_ptr().addr(),
            Self::Utf16(text) => text.as_ptr().addr(),
        }
    }

    fn users(&self) -> usize {
        match self {
            Self::Latin1(text) => Arc::strong_count(text),
            Self::Utf16(text) => Arc::strong_count(text),
        }
    }

    /// A string that reads the text where it is.
    fn to_v8<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        match self.clone() {
            Self::Latin1(text) => {
                let len = text.len();
                let start = Arc::into_raw(text).cast::<c_char>().cast_mut();
                // SAFETY: V8 only reads the text, and `give_back_latin1` ends
                // the reference that V8 gets here.
                unsafe { v8::String::new_external_onebyte_raw(scope, start, len, give_back_latin1) }
            }
            Self::Utf16(text) => {
                let len = text.len();
                let start = Arc::into_raw(text).cast::<u16>().cast_mut();
                // SAFETY: V8 only reads the text, and `give_back_utf16` ends
                // the reference that V8 gets here.
                unsafe { v8::String::new_external_twobyte_raw(scope, start, len, give_back_utf16) }
            }
        }
    }
}

/// V8 calls this when a string that [`Text::to_v8`] made is gone.
unsafe extern "C" fn give_back_latin1(start: *mut c_char, len: usize) {
    let text = std::ptr::slice_from_raw_parts(start.cast::<u8>().cast_const(), len);
    // SAFETY: `Text::to_v8` made the pointer from an `Arc<[u8]>` of this length.
    let text = unsafe { Arc::from_raw(text) };
    cache().take_back(Text::Latin1(text));
}

/// V8 calls this when a string that [`Text::to_v8`] made is gone.
unsafe extern "C" fn give_back_utf16(start: *mut u16, len: usize) {
    let text = std::ptr::slice_from_raw_parts(start.cast_const(), len);
    // SAFETY: `Text::to_v8` made the pointer from an `Arc<[u16]>` of this length.
    let text = unsafe { Arc::from_raw(text) };
    cache().take_back(Text::Utf16(text));
}

#[cfg(test)]
#[path = "script_cache_tests.rs"]
mod tests;
