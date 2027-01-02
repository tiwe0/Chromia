//! The document that modules belong to: its address, its import map, the modules
//! in it that have no address on the web, and those that are being loaded for it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::pending;
use std::rc::Rc;
use std::time::Duration;

use deno_core::error::ModuleLoaderError;
use tokio::sync::{oneshot, watch};

use super::import_map::{ParsedImportMap, parse_and_merge_import_map};
use crate::dom::{Dom, NodeId};
use crate::script_runner::find_import_maps;

/// What the address of an inline module ends with, before its number.
const INLINE: &str = "#module-";

/// The same for a module of the engine that runs another one.
const START: &str = "#start-";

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
    /// How many documents there have been, this one included.
    documents: u32,
    /// How many modules without an address on the web there have been. This never
    /// starts again, as V8 knows a module by its address for ever.
    count: u64,
    /// The code of those that have not been loaded yet, by their address.
    code: HashMap<String, Code>,
    /// What to do when one of them asks for an address, see
    /// [`ModuleDocument::starter`].
    signals: HashMap<String, Box<dyn FnOnce()>>,
    /// How many modules are being loaded that a page which loads waits for.
    missing: Rc<Cell<usize>>,
    /// Fails for those who load them once another document comes.
    is_there: watch::Sender<()>,
}

/// A module that is being loaded, as long as the page waits for it.
struct Missing(Rc<Cell<usize>>);

impl Missing {
    fn new(count: &Rc<Cell<usize>>) -> Self {
        count.update(|count| count + 1);
        Self(Rc::clone(count))
    }
}

impl Drop for Missing {
    fn drop(&mut self) {
        self.0.update(|count| count - 1);
    }
}

/// The code of a module that has no address on the web.
pub(super) struct Code {
    pub(super) text: String,
    /// It can be loaded only when this has come, if it is there.
    pub(super) turn: Option<oneshot::Receiver<()>>,
}

impl Document {
    /// Take the base address and the import maps from `dom`. Rules that are there
    /// already stay.
    fn read(&mut self, dom: &Dom, address: &url::Url) {
        let base = dom.base_url(NodeId::DOCUMENT, address);
        let base = base.unwrap_or_else(|| address.clone());
        for json in find_import_maps(dom) {
            parse_and_merge_import_map(&mut self.import_map, &json, &base);
        }
        self.base = Some(base).filter(is_http);
    }

    fn address(&self) -> &str {
        let address = self.address.as_ref();
        address.map_or("about:blank", url::Url::as_str)
    }

    fn add(&mut self, kind: &str, code: String) -> String {
        self.count += 1;
        let address = format!("{}{kind}{}", self.address(), self.count);
        let code = Code {
            text: code,
            turn: None,
        };
        self.code.insert(address.clone(), code);
        address
    }

    /// The address of a module that calls `tell` when it runs.
    fn add_signal(&mut self, tell: impl FnOnce() + 'static) -> String {
        let signal = self.add(START, "import.meta.resolve('')".into());
        self.signals.insert(signal.clone(), Box::new(tell));
        signal
    }

    /// Whether [`Self::add`] has given `address` to a module of this `kind`.
    fn has_given(&self, kind: &str, address: &str) -> bool {
        let fragment = address.strip_prefix(self.address());
        let number = fragment.and_then(|fragment| fragment.strip_prefix(kind));
        let number = number.and_then(|number| number.parse().ok());
        number.is_some_and(|number: u64| (1..=self.count).contains(&number))
    }
}

impl ModuleDocument {
    /// From now on the modules belong to `dom`, a document at `address`.
    pub(crate) fn enter(&self, dom: &Dom, address: Option<&str>) {
        let address = address.and_then(|address| url::Url::parse(address).ok());
        let mut document = self.0.borrow_mut();
        *document = Document {
            count: document.count,
            documents: document.documents + 1,
            ..Document::default()
        };
        if let Some(mut address) = address {
            document.read(dom, &address);
            address.set_fragment(None);
            document.address = Some(address).filter(is_http);
        }
    }

    /// The document has got the new content `dom`.
    pub(crate) fn has_new_content(&self, dom: &Dom) {
        let mut document = self.0.borrow_mut();
        let address = document.address.clone();
        let blank = || url::Url::parse("about:blank").ok();
        if let Some(address) = address.or_else(blank) {
            document.read(dom, &address);
        }
    }

    /// For the modules of a worker whose script is at `address`.
    pub(crate) fn at(address: &str) -> Self {
        let address = url::Url::parse(address).ok().filter(is_http);
        Self(Rc::new(RefCell::new(Document {
            base: address.clone(),
            address,
            ..Document::default()
        })))
    }

    /// Load a module for this document. `request` ends with the document, and then
    /// nobody hears of it. A page that loads waits for it, but only for as long as
    /// its `patience`.
    pub(super) fn load<T, R: Future<Output = T>>(
        &self,
        patience: Duration,
        request: R,
    ) -> impl Future<Output = T> + use<T, R> {
        let document = self.0.borrow();
        let missing = Missing::new(&document.missing);
        let mut is_there = document.is_there.subscribe();
        async move {
            let lose_patience = async move {
                tokio::time::sleep(patience).await;
                drop(missing);
                pending().await
            };
            tokio::select! {
                biased;
                _ = is_there.changed() => pending().await,
                outcome = request => outcome,
                outcome = lose_patience => outcome,
            }
        }
    }

    /// Whether a module is being loaded that the page waits for.
    pub(super) fn is_loading(&self) -> bool {
        self.0.borrow().missing.get() > 0
    }

    /// The address of the document, if it is on the web.
    pub(super) fn address(&self) -> Option<String> {
        self.0.borrow().address.clone().map(Into::into)
    }

    /// What the specifiers in the code at `referrer` are relative to. Code in the
    /// document has its address, or none that V8 knows, such as `<anonymous>`.
    pub(super) fn base_of(&self, referrer: &str) -> String {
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

    /// What the import map says of `specifier`.
    pub(super) fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Result<Option<url::Url>, ModuleLoaderError> {
        self.0.borrow().import_map.resolve(specifier, referrer)
    }

    /// Give the module `code` an address. Another one with the same code gets
    /// another address, as each of them runs.
    pub(crate) fn add(&self, code: String) -> String {
        self.0.borrow_mut().add(INLINE, code)
    }

    /// The address of a module that runs the one at `address` once it `has_turn`.
    /// It calls `begins` right before, and `waits` when that has run as far as it
    /// comes by itself, while the promise of an `import()` waits for everything
    /// that it awaits. If the module throws until then, `waits` is not called.
    ///
    /// Modules that are imported side by side are loaded at once, and run one after
    /// the other when all of them are there. The last does not wait for what the
    /// one before awaits. All that a module can say to the engine without a word to
    /// the page is `import.meta.resolve()`.
    pub(crate) fn starter(
        &self,
        address: &str,
        has_turn: oneshot::Receiver<()>,
        begins: impl FnOnce() + 'static,
        waits: impl FnOnce() + 'static,
    ) -> String {
        let mut document = self.0.borrow_mut();
        let begins = document.add_signal(begins);
        if let Some(code) = document.code.get_mut(&begins) {
            code.turn = Some(has_turn);
        }
        let waits = document.add_signal(waits);
        let imports = [&begins, address, &waits].map(serde_json::Value::from);
        let [begins, address, waits] = imports;
        let code = format!("import {begins}; import {address}; import {waits};");
        document.add(START, code)
    }

    /// Whether the module at `referrer` is the signal of a [`Self::starter`],
    /// which is given then.
    pub(super) fn is_signal(&self, referrer: &str) -> bool {
        let signal = self.0.borrow_mut().signals.remove(referrer);
        signal.map(|tell| tell()).is_some()
    }

    /// Whether `address` is that of a module which has none on the web.
    pub(super) fn has_given(&self, address: &str) -> bool {
        let document = self.0.borrow();
        let mut kinds = [INLINE, START].into_iter();
        kinds.any(|kind| document.has_given(kind, address))
    }

    /// Whether the module at `address` is one of the engine, whose specifiers are
    /// the addresses of other modules.
    pub(super) fn is_starter(&self, address: &str) -> bool {
        self.0.borrow().has_given(START, address)
    }

    /// Whether no document has been there before. V8 knows each module by its
    /// address for ever, and runs it once.
    pub(super) fn is_first(&self) -> bool {
        self.0.borrow().documents <= 1
    }

    /// The module at `address` has this `code`, and nobody needs to load it.
    pub(super) fn give(&self, address: &str, code: String) {
        let code = Code {
            text: code,
            turn: None,
        };
        self.0.borrow_mut().code.insert(address.to_string(), code);
    }

    /// The code of the module at `address`, if it is here.
    pub(super) fn take_code(&self, address: &str) -> Option<Code> {
        self.0.borrow_mut().code.remove(address)
    }
}

pub(super) fn is_http(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn modules_with_the_same_code_have_addresses_of_their_own() {
        let document = ModuleDocument::default();
        let first = document.add("go()".into());
        let second = document.add("go()".into());
        assert_ne!(first, second);
        assert!(document.has_given(&first) && document.has_given(&second));
        assert_eq!(document.take_code(&first).unwrap().text, "go()");
        assert!(document.take_code(&first).is_none());
        assert!(!document.has_given("about:blank#module-3"));
        assert!(!document.has_given("file:///etc/passwd#module-1"));

        document.enter(&Dom::new(), Some("https://a.example/p?q#part"));
        let third = document.add("go()".into());
        assert_eq!(third, "https://a.example/p?q#module-3");
        assert_eq!(document.base_of(&third), "https://a.example/p?q#part");
    }

    #[test]
    fn a_signal_is_given_once() {
        let document = ModuleDocument::default();
        let calls = Rc::new(Cell::new((0, 0)));
        let (begins, waits) = (Rc::clone(&calls), Rc::clone(&calls));
        let (_turn, has_turn) = oneshot::channel();
        let starter = document.starter(
            r#"https://a.example/"x".js"#,
            has_turn,
            move || begins.update(|(first, second)| (first + 1, second)),
            move || waits.update(|(first, second)| (first, second + 1)),
        );
        let signals = ["about:blank#start-1", "about:blank#start-2"];
        let has_turn = signals.map(|signal| document.take_code(signal).unwrap().turn.is_some());
        assert_eq!(has_turn, [true, false]);
        let code = document.take_code(&starter).unwrap();
        let imports = [
            r#"import "about:blank#start-1";"#,
            r#"import "https://a.example/\"x\".js";"#,
            r#"import "about:blank#start-2";"#,
        ];
        assert_eq!(code.text, imports.join(" "));
        assert!(code.turn.is_none());
        assert!(document.is_starter(&starter) && !document.is_signal(&starter));
        assert!(signals.iter().all(|signal| document.has_given(signal)));
        assert!(document.is_signal(signals[0]) && !document.is_signal(signals[0]));
        assert_eq!(calls.get(), (1, 0));
        assert!(document.is_signal(signals[1]) && !document.is_signal(signals[1]));
        assert_eq!(calls.get(), (1, 1));
    }
}
