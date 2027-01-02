//! The modules in the markup of a page.

use deno_core::error::{AnyError, CoreError, CoreErrorKind};
use deno_core::futures::FutureExt;
use deno_core::{ModuleId, ModuleSpecifier};

use super::module_document::ModuleDocument;
use super::webidl::dom::spa_loader::{Writes, set_writes};
use super::{BrowserJsRuntime, IsolateEnterGuard};

/// What V8 says of a module that waits while nothing goes on that could end that.
const WAITS: &str = "Top-level await promise never resolved";

/// Whether `error` only tells that a module waits at its top level for something
/// of which the event loop does not know, such as a click. In a page this is no
/// error: there is nothing to do until then.
pub(super) fn only_waits(error: &CoreError) -> bool {
    match error.as_kind() {
        CoreErrorKind::Js(error) => error.exception_message == WAITS,
        CoreErrorKind::ModuleEvaluationDeadlock => true,
        _ => false,
    }
}

/// What a run of the event loop of a page has come to.
pub(super) fn outcome_of(run: Result<(), CoreError>) -> Result<(), AnyError> {
    match run {
        Err(error) if !only_waits(&error) => Err(AnyError::msg(error.to_string())),
        _ => Ok(()),
    }
}

impl BrowserJsRuntime {
    /// Load the module at `url` with everything that it imports, and run it.
    ///
    /// As in a browser it is run as far as it comes by itself: nobody waits for
    /// what it awaits at its top level. An error is for the caller to log, as the
    /// page goes on without the module.
    pub async fn load_eval_module_url(&mut self, url: &str) -> Result<(), AnyError> {
        let address = address(url)?;
        // While the module is loaded, the runtime of a frame may have become the
        // current one of this thread.
        let _entered = IsolateEnterGuard::enter(self.inner.v8_isolate());
        let module = self.inner.load_side_es_module(&address).await?;
        self.run_module(module).await
    }

    /// Like [`Self::load_eval_module_url`], for a module whose `code` is known.
    /// An inline one needs an address of its own on which its imports can be
    /// resolved, such as `https://site/p#oxide-mod-3`.
    pub async fn load_eval_module_code(
        &mut self,
        specifier: &str,
        code: String,
    ) -> Result<(), AnyError> {
        let address = address(specifier)?;
        let _entered = IsolateEnterGuard::enter(self.inner.v8_isolate());
        let document = self.module_document();
        let module = if document.is_first() {
            // The module loader may know the compiled code.
            document.give(address.as_str(), code);
            let module = self.inner.load_side_es_module(&address).await;
            // It is still there if the module has been loaded before.
            document.take_code(address.as_str());
            module?
        } else {
            // A module of the last document would not run again under its address.
            let load = self.inner.load_side_es_module_from_code(&address, code);
            load.await?
        };
        self.run_module(module).await
    }

    fn module_document(&mut self) -> ModuleDocument {
        let state = self.inner.op_state();
        let state = state.borrow();
        state.borrow::<ModuleDocument>().clone()
    }

    async fn run_module(&mut self, module: ModuleId) -> Result<(), AnyError> {
        // One that has thrown before, for another script, must not run again.
        self.inner.get_module_namespace(module)?;
        self.with_scope(|scope| set_writes(scope, Writes::Nowhere));
        let end = self.inner.mod_evaluate(module);
        self.with_scope(|scope| set_writes(scope, Writes::AtTheEnd));
        // What the module throws comes out of the event loop.
        self.run_what_is_due().await?;
        match end.now_or_never() {
            Some(Err(error)) => Err(AnyError::msg(error.to_string())),
            Some(Ok(())) | None => Ok(()),
        }
    }
}

fn address(text: &str) -> Result<ModuleSpecifier, AnyError> {
    ModuleSpecifier::parse(text)
        .map_err(|error| AnyError::msg(format!("the address {text} of a module: {error}")))
}
