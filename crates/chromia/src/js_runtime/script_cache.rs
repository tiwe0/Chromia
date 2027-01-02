//! The scripts of all pages of the process.
//!
//! Most pages of a site load the same scripts, and many sites the same
//! libraries. So the text of a script is in memory once, and the isolates of all
//! pages read it there. When a script comes for the second time its compiled
//! code is kept, and from then on V8 does not have to parse it again. Chrome
//! does the same with the files of its cache.
//!
//! A page can measure how long a script takes. If one session found what another
//! one has left here, a site could leave a number in the first and read it in the
//! second, and so find out that the same machine is behind both. Therefore each
//! session has a script of its own at first, and all sessions share it only after
//! several of them have brought it.

use crate::js_runtime::extensions::fetch_ext::with_client_of;
use crate::net::{ENOUGH_SESSIONS, HttpClient, Session};
use deno_core::{
    JsRuntime, ModuleSource, ModuleSourceCode, ModuleSpecifier, ModuleType, SourceCodeCacheInfo, v8,
};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::c_char;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

/// Shorter scripts are not worth it.
const MIN_LEN: usize = 4096;
/// How many bytes of compiled code are kept.
const MAX_CODE: usize = 32 << 20;
/// How many of them one script may have. A single one should not take the place
/// of all others.
const MAX_CODE_OF_ONE: usize = MAX_CODE / 4;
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

/// What is kept of a script.
#[derive(Default)]
struct Kept {
    /// The text, as long as a page uses it. That of modules is not shared.
    text: Option<Text>,
    code: Option<Arc<[u8]>>,
    /// How often the script was compiled since its code was dropped.
    times: u32,
    /// The number that `deno_core` has for a module whose code is kept.
    number: Option<u64>,
}

enum Owners {
    /// At most [`ENOUGH_SESSIONS`], each with what it has brought itself.
    Sessions(Vec<(Session, Kept)>),
    All(Kept),
}

struct Known {
    owners: Owners,
    /// [`Cache::now`] when the script was compiled last.
    used: u64,
}

#[derive(Default)]
struct Cache {
    scripts: HashMap<Key, Known>,
    /// Whose text is at an address.
    texts: HashMap<usize, Key>,
    /// Which module has a number.
    modules: HashMap<u64, Key>,
    /// How many scripts were compiled.
    now: u64,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// `CHROMIA_NO_CODE_CACHE=1` switches the cache off, to compare measurements.
static IS_ON: LazyLock<bool> = LazyLock::new(|| {
    let off = std::env::var("CHROMIA_NO_CODE_CACHE").unwrap_or_default();
    matches!(off.to_ascii_lowercase().as_str(), "" | "0" | "false")
});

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
    if !is_worth_it(script) {
        let text = v8::String::new(scope, script)?;
        return v8::Script::compile(scope, text, origin);
    }
    let key = Key::new(script, false);
    let session = session_of(scope);
    let ((code, times), text) = with_cache(|cache| {
        let met = cache.meet(key, &session);
        (met, cache.share(key, &session, script))
    });
    let text = text.to_v8(scope)?;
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
            with_cache(|cache| cache.keep_code(&key, &session, None));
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
    let session = session_of(scope);
    for (key, script) in scripts {
        let code = v8::Local::new(scope, script).create_code_cache();
        let code = code.map(|code| Arc::from(&**code));
        with_cache(|cache| cache.keep_code(&key, &session, code));
    }
}

/// Another document starts in this runtime. The code of the last one's scripts is
/// not kept if that page never came to rest.
pub(crate) fn forget_new_code(scope: &mut v8::PinScope) {
    let state = JsRuntime::op_state_from(scope);
    drop(state.borrow_mut().try_take::<NewCode>());
}

/// The source of a module that `client` has loaded, with its compiled code if
/// that is kept.
pub(crate) fn module_source(
    script: String,
    specifier: &ModuleSpecifier,
    client: Option<&HttpClient>,
) -> ModuleSource {
    let code = if is_worth_it(&script) {
        let session = client.map(HttpClient::session).unwrap_or_default();
        let key = Key::new(&script, true);
        with_cache(|cache| cache.meet_module(key, &session))
    } else {
        None
    };
    let script = ModuleSourceCode::String(script.into());
    ModuleSource::new(ModuleType::JavaScript, script, specifier, code)
}

/// Keep the compiled code of a module that came for the second time.
pub(crate) fn keep_module_code(number: u64, code: &[u8]) {
    with_cache(|cache| cache.keep_module_code(number, code));
}

fn is_worth_it(script: &str) -> bool {
    // V8 takes no longer string, and would not give its text back.
    (MIN_LEN..=v8::String::MAX_LENGTH).contains(&script.len()) && *IS_ON
}

/// The session of a page or of a worker.
fn session_of(scope: &v8::PinScope) -> Session {
    let state = JsRuntime::op_state_from(scope);
    with_client_of(&state.borrow(), HttpClient::session).unwrap_or_default()
}

/// Look into the cache, or change it. `run` must not call V8: that may collect
/// garbage and give a text back, which would wait for `run` to end. All pages
/// that start a script would wait with it.
fn with_cache<T>(run: impl FnOnce(&mut Cache) -> T) -> T {
    run(&mut CACHE.lock().unwrap_or_else(PoisonError::into_inner))
}

impl Key {
    fn new(script: &str, is_module: bool) -> Self {
        let hash = Sha256::digest(script).into();
        Self { hash, is_module }
    }
}

impl Kept {
    /// Keep `code`, or drop what is there. Too long code is not asked for again, as
    /// it is made only when the script comes for the second time.
    fn keep(&mut self, code: Option<Arc<[u8]>>) {
        match code {
            Some(code) => self.code = Some(code).filter(|code| code.len() <= MAX_CODE_OF_ONE),
            None => self.drop_code(),
        }
    }

    /// When the script has come twice again, its code is made anew.
    fn drop_code(&mut self) {
        self.code = None;
        self.times = 0;
    }
}

impl Known {
    /// What `session` may have of the script.
    fn of(&mut self, session: &Session) -> &mut Kept {
        if let Owners::Sessions(owners) = &mut self.owners
            && owners.len() >= ENOUGH_SESSIONS
            && !owners.iter().any(|(owner, _)| owner.ptr_eq(session))
        {
            let kept = owners.drain(..).map(|(_, kept)| kept);
            let most = kept.max_by_key(|kept| (kept.code.is_some(), kept.times));
            self.owners = Owners::All(most.unwrap_or_default());
        }
        match &mut self.owners {
            Owners::All(kept) => kept,
            Owners::Sessions(owners) => {
                let owner = owners.iter().position(|(owner, _)| owner.ptr_eq(session));
                let owner = owner.unwrap_or_else(|| {
                    owners.push((session.clone(), Kept::default()));
                    owners.len() - 1
                });
                &mut owners[owner].1
            }
        }
    }

    fn all(&self) -> impl Iterator<Item = &Kept> {
        let (sessions, all) = match &self.owners {
            Owners::Sessions(owners) => (&owners[..], None),
            Owners::All(kept) => (&[][..], Some(kept)),
        };
        sessions.iter().map(|(_, kept)| kept).chain(all)
    }

    fn all_mut(&mut self) -> impl Iterator<Item = &mut Kept> {
        let (sessions, all) = match &mut self.owners {
            Owners::Sessions(owners) => (&mut owners[..], None),
            Owners::All(kept) => (&mut [][..], Some(kept)),
        };
        sessions.iter_mut().map(|(_, kept)| kept).chain(all)
    }

    fn code_len(&self) -> usize {
        self.all()
            .filter_map(|kept| kept.code.as_ref())
            .map(|code| code.len())
            .sum()
    }
}

impl Cache {
    /// What `session` may have of a script.
    fn kept(&mut self, key: Key, session: &Session) -> &mut Kept {
        let known = self.scripts.entry(key).or_insert_with(|| Known {
            owners: Owners::Sessions(Vec::new()),
            used: 0,
        });
        known.used = self.now;
        known.of(session)
    }

    /// Take note of a script that is to be compiled. Returns its compiled code,
    /// and how often it was compiled, now included.
    fn meet(&mut self, key: Key, session: &Session) -> (Option<Arc<[u8]>>, u32) {
        self.now += 1;
        if self.scripts.len() >= MAX_SCRIPTS && !self.scripts.contains_key(&key) {
            self.forget_half();
        }
        let kept = self.kept(key, session);
        kept.times += 1;
        (kept.code.clone(), kept.times)
    }

    /// Like [`Self::meet`]. The answer makes `deno_core` start the module from
    /// its code, or call [`keep_module_code`].
    fn meet_module(&mut self, key: Key, session: &Session) -> Option<SourceCodeCacheInfo> {
        let (code, times) = self.meet(key, session);
        if code.is_none() && times != 2 {
            return None;
        }
        let new_number = self.now;
        let number = *self.kept(key, session).number.get_or_insert(new_number);
        self.modules.insert(number, key);
        Some(SourceCodeCacheInfo {
            hash: number,
            data: code.map(|code| Cow::Owned(code.to_vec())),
        })
    }

    /// The text of a script in the memory that all its pages share.
    fn share(&mut self, key: Key, session: &Session, script: &str) -> Text {
        let text = self
            .kept(key, session)
            .text
            .get_or_insert_with(|| Text::new(script));
        let text = text.clone();
        self.texts.insert(text.address(), key);
        text
    }

    /// Forget a text if the page that gives it back was the last one.
    fn take_back(&mut self, text: Text) {
        if text.users() > 2 {
            return; // somebody besides the cache and `text`
        }
        let address = text.address();
        let key = self.texts.remove(&address);
        if let Some(known) = key.and_then(|key| self.scripts.get_mut(&key)) {
            for kept in known.all_mut() {
                kept.text.take_if(|text| text.address() == address);
            }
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
    }

    /// Keep `code` for a script, or drop what was kept.
    fn keep_code(&mut self, key: &Key, session: &Session, code: Option<Arc<[u8]>>) {
        if self.scripts.contains_key(key) {
            self.kept(*key, session).keep(code);
            self.make_room();
        }
    }

    fn keep_module_code(&mut self, number: u64, code: &[u8]) {
        let known = (self.modules.get(&number)).and_then(|key| self.scripts.get_mut(key));
        let kept = known.and_then(|known| known.all_mut().find(|kept| kept.number == Some(number)));
        if let Some(kept) = kept {
            kept.keep(Some(code.into()));
            self.make_room();
        }
    }

    /// Drop the code that was not used for the longest time if there is too much.
    fn make_room(&mut self) {
        let mut len: usize = self.scripts.values().map(Known::code_len).sum();
        while len > MAX_CODE {
            let with_code = self
                .scripts
                .values_mut()
                .filter(|known| known.code_len() > 0);
            let Some(oldest) = with_code.min_by_key(|known| known.used) else {
                break;
            };
            len -= oldest.code_len();
            oldest.all_mut().for_each(Kept::drop_code);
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

    /// A string that reads the text where it is. V8 only refuses a text that is longer
    /// than its longest string, and there is none of those here, see [`is_worth_it`].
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
    with_cache(|cache| cache.take_back(Text::Latin1(text)));
}

/// V8 calls this when a string that [`Text::to_v8`] made is gone.
unsafe extern "C" fn give_back_utf16(start: *mut u16, len: usize) {
    let text = std::ptr::slice_from_raw_parts(start.cast_const(), len);
    // SAFETY: `Text::to_v8` made the pointer from an `Arc<[u16]>` of this length.
    let text = unsafe { Arc::from_raw(text) };
    with_cache(|cache| cache.take_back(Text::Utf16(text)));
}

#[cfg(test)]
#[path = "script_cache_tests.rs"]
mod tests;
