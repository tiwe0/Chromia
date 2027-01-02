//! Waiting for a page, or for one of its frames, to be as the caller wants it.

use std::time::{Duration, Instant};

use deno_core::v8;

use crate::event_loop::evaluate::text;
use crate::js_runtime::extensions::fetch_ext;
use crate::js_runtime::webidl::dom::iframe_realm::frame_bridge::with_same_origin_chain;
use crate::js_runtime::webidl::dom::spa_loader::progress;
use crate::page::Page;
use crate::page_frames::{FrameError, ResolvedFrame};
use crate::page_frames_actions::{validate_selector, validate_timeout_ms};
use crate::page_interact::{DEFAULT_WAIT_FOR_TIMEOUT_MS, WaitForOptions, WaitForResult};
use crate::page_spa::SpaWaitOptions;
use crate::stealth::humanize::actions::{self, ActionError};

/// What a caller waits for.
pub(crate) struct Conditions<'a> {
    selector: Option<&'a str>,
    function: Option<Function<'a>>,
    /// For how long the network has to be quiet.
    quiet: Option<Duration>,
    /// As many requests of scripts do not count.
    max_requests: usize,
    quiet_since: Option<Instant>,
    /// Which of the three the last check has found: the element, the function
    /// and the quiet network.
    found: [bool; 3],
}

impl<'a> Conditions<'a> {
    pub(crate) fn after_navigation(options: &'a SpaWaitOptions) -> Self {
        Self {
            selector: options.wait_for_selector.as_deref(),
            function: options.wait_for_function.as_deref().map(Function::new),
            quiet: options.wait_for_network_idle_ms.map(Duration::from_millis),
            max_requests: options.network_idle_max_inflight.unwrap_or(0),
            quiet_since: None,
            found: [false; 3],
        }
    }

    fn of(options: &'a WaitForOptions) -> Result<Self, FrameError> {
        let invalid = |message: &str| Err(FrameError::InvalidOptions(message.to_string()));
        let selector = options.selector.as_deref();
        let selector = selector.map(validate_selector).transpose()?;
        let function = options.function.as_deref();
        if function.is_some_and(|function| function.trim().is_empty()) {
            return invalid("function must be non-empty");
        }
        if options.network_idle_ms == Some(0) {
            return invalid("network_idle_ms must be greater than 0");
        }
        if selector.is_none() && function.is_none() && options.network_idle_ms.is_none() {
            return invalid("at least one of selector, function, or network_idle_ms must be set");
        }
        Ok(Self {
            selector,
            function: function.map(Function::new),
            quiet: options.network_idle_ms.map(Duration::from_millis),
            max_requests: options.network_idle_max_inflight.unwrap_or(0),
            quiet_since: None,
            found: [false; 3],
        })
    }

    /// The names of the conditions, of those that the last check has `found` or
    /// not found.
    pub(crate) fn names(&self, found: bool) -> Vec<String> {
        let selector = self
            .selector
            .map(|selector| format!("selector '{selector}'"));
        let function = self
            .function
            .as_ref()
            .map(|function| match &function.error {
                Some(error) if !found => format!("function ({error})"),
                _ => "function".to_string(),
            });
        let quiet = self.quiet.map(|quiet| quiet.as_millis());
        let quiet = quiet.map(|quiet| format!("network_idle({quiet}ms)"));
        let names = [selector, function, quiet].into_iter().zip(self.found);
        let names = names.filter(|&(_, is_found)| is_found == found);
        names.filter_map(|(name, _)| name).collect()
    }

    /// Look at the page or the frame that `scope` is in. `None` if something is
    /// missing.
    pub(crate) fn check(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<Result<(), FrameError>> {
        let has_work = fetch_ext::active_resource_count() > 0
            || progress::missing(scope) > 0
            || fetch_ext::active_short_lived_fetch_count(fetch_ext::LONG_POLL_EXEMPT_AGE)
                > self.max_requests;
        if has_work {
            self.quiet_since = None;
        } else {
            self.quiet_since.get_or_insert_with(Instant::now);
        }
        let quiet_for = self.quiet_since.map(|since| since.elapsed());

        let element = self.selector.map(|s| actions::query_selector(scope, s));
        let has_element = match element {
            None | Some(Ok(_)) => true,
            Some(Err(ActionError::NotFound(_))) => false,
            Some(Err(error)) => return Some(Err(error.into())),
        };
        let holds = match &mut self.function {
            None => true,
            Some(function) => match function.holds(scope) {
                Ok(holds) => holds,
                Err(error) => return Some(Err(error)),
            },
        };
        self.found = [
            has_element,
            holds,
            self.quiet.is_none_or(|quiet| quiet_for >= Some(quiet)),
        ];
        (self.found == [true; 3]).then_some(Ok(()))
    }
}

/// What a caller wants to be true: an expression, or a function without
/// parameters, which may be `async`.
struct Function<'a> {
    source: &'a str,
    /// What it has returned, if that is a promise.
    promise: Option<v8::Global<v8::Promise>>,
    /// What it has thrown the last time. It is called again then, as it may need
    /// something that the page does not have yet.
    error: Option<String>,
}

impl<'a> Function<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            promise: None,
            error: None,
        }
    }

    /// Whether it is true now. An error says that it never will be.
    fn holds(&mut self, scope: &mut v8::PinScope<'_, '_>) -> Result<bool, FrameError> {
        v8::tc_scope!(let scope, scope);
        if self.promise.is_none() {
            let script = match compile(scope, self.source) {
                Ok(script) => script,
                Err(error) => {
                    let message = format!("function is not JavaScript: {error}");
                    return Err(FrameError::InvalidOptions(message));
                }
            };
            let value = script.run(scope).and_then(|value| {
                let Ok(function) = v8::Local::<v8::Function>::try_from(value) else {
                    return Some(value);
                };
                let receiver = v8::undefined(scope).into();
                function.call(scope, receiver, &[])
            });
            let Some(value) = value else {
                self.error = scope.exception().map(|error| text(scope, error));
                return Ok(false);
            };
            let Ok(promise) = v8::Local::<v8::Promise>::try_from(value) else {
                self.error = None;
                return Ok(value.boolean_value(scope));
            };
            promise.mark_as_handled();
            self.promise = Some(v8::Global::new(scope, promise));
        }

        let Some(promise) = self.promise.take() else {
            return Ok(false);
        };
        let now = v8::Local::new(scope, &promise);
        match now.state() {
            v8::PromiseState::Pending => {
                self.promise = Some(promise);
                Ok(false)
            }
            v8::PromiseState::Fulfilled => {
                self.error = None;
                Ok(now.result(scope).boolean_value(scope))
            }
            v8::PromiseState::Rejected => {
                let reason = now.result(scope);
                self.error = Some(text(scope, reason));
                Ok(false)
            }
        }
    }
}

/// The script for `source`, which is an expression or else a list of statements.
fn compile<'s>(
    scope: &mut v8::PinnedRef<'_, v8::TryCatch<'s, '_, v8::HandleScope<'_>>>,
    source: &str,
) -> Result<v8::Local<'s, v8::Script>, String> {
    let sources = [format!("({source}\n)"), format!("{{{source}\n}}")];
    for source in &sources {
        scope.reset();
        let source = v8::String::new(scope, source);
        let script = source.and_then(|source| v8::Script::compile(scope, source, None));
        if let Some(script) = script {
            return Ok(script);
        }
    }
    let error = scope.exception();
    Err(error.map_or_else(String::new, |error| text(scope, error)))
}

impl Page {
    /// Go on with the page until `check` brings something in `frame`, or in the
    /// page itself if that is `None`. After `limit`, it is `None`.
    pub(crate) async fn wait_in<T>(
        &mut self,
        frame: Option<&ResolvedFrame>,
        limit: Duration,
        mut check: impl FnMut(&mut v8::PinScope<'_, '_>) -> Option<T>,
    ) -> Result<Option<T>, FrameError> {
        let gone = || FrameError::FrameNotFound("the frame is no longer attached".to_string());
        let (event_loop, frames) = self.event_loop_of(frame).ok_or_else(gone)?;
        let found = event_loop.wait_until(limit, |runtime| {
            let found = runtime
                .with_scope(|scope| with_same_origin_chain(scope, frames, |scope| check(scope)));
            match found {
                Some(found) => found.map(Ok),
                None => Some(Err(gone())),
            }
        });
        found.await.transpose()
    }

    /// Wait until `selector` matches an element, for `limit` at most.
    pub(crate) async fn wait_for_element(
        &mut self,
        frame: Option<&ResolvedFrame>,
        selector: &str,
        limit: Duration,
    ) -> Result<(), FrameError> {
        let found = self.wait_in(frame, limit, |scope| {
            match actions::query_selector(scope, selector) {
                Ok(_) => Some(Ok(())),
                Err(ActionError::NotFound(_)) => None,
                Err(error) => Some(Err(error)),
            }
        });
        match found.await? {
            Some(found) => Ok(found?),
            None => Err(FrameError::ElementNotFound(format!(
                "element not found for selector '{selector}' within {}ms",
                limit.as_millis()
            ))),
        }
    }

    /// Wait for what `options` ask for.
    pub(crate) async fn wait_for_conditions(
        &mut self,
        frame: Option<&ResolvedFrame>,
        options: &WaitForOptions,
    ) -> Result<WaitForResult, FrameError> {
        let started = Instant::now();
        let mut conditions = Conditions::of(options)?;
        let limit = validate_timeout_ms(options.timeout_ms)?;
        let limit = limit.unwrap_or(Duration::from_millis(DEFAULT_WAIT_FOR_TIMEOUT_MS));
        let met = self.wait_in(frame, limit, |scope| conditions.check(scope));
        match met.await? {
            Some(met) => met?,
            None => {
                return Err(FrameError::WaitTimeout(format!(
                    "wait_for timed out after {}ms: {}",
                    limit.as_millis(),
                    conditions.names(false).join(", ")
                )));
            }
        }
        Ok(WaitForResult {
            matched: true,
            elapsed_ms: started.elapsed().as_millis() as u64,
            reason: conditions.names(true).join(" + "),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn wait(page: &mut Page, function: &str, limit: u64) -> Result<(), String> {
        let options = WaitForOptions {
            function: Some(function.to_string()),
            timeout_ms: Some(limit),
            ..Default::default()
        };
        let result = page.wait_for_conditions(None, &options).await;
        result.map(|_| ()).map_err(|error| error.to_string())
    }

    async fn page() -> Page {
        let mut page = Page::from_html("<body></body>", None).await.unwrap();
        let script = "setTimeout(() => { document.body.innerHTML = '<p>done</p>'; }, 60)";
        page.evaluate(script).unwrap();
        page
    }

    #[tokio::test]
    async fn functions_and_expressions_become_true() {
        for function in [
            "document.querySelector('p')",
            "() => document.querySelector('p')",
            "function () { return document.querySelector('p') !== null; }",
            "const p = document.querySelector('p'); p !== null // a comment",
            // These fail until the element is there.
            "document.querySelector('p').textContent === 'done'",
            "() => document.querySelector('p').textContent === 'done'",
            "async () => document.querySelector('p').textContent === 'done'",
            "async () => {
                await new Promise((done) => setTimeout(done, 10));
                return document.querySelector('p') !== null;
            }",
        ] {
            let mut page = page().await;
            let has_content = "String(document.querySelector('p') !== null)";
            assert_eq!(page.evaluate(has_content).unwrap(), "false");
            assert_eq!(wait(&mut page, function, 5000).await, Ok(()), "{function}");
            assert_eq!(page.evaluate(has_content).unwrap(), "true", "{function}");
        }
    }

    #[tokio::test]
    async fn the_error_says_why_it_is_not_true() {
        let mut page = page().await;
        for (function, reason) in [
            ("() => false", "function"),
            ("() => { throw new Error('no') }", "function (Error: no)"),
            (
                "async () => { throw new Error('no') }",
                "function (Error: no)",
            ),
            ("() => new Promise(() => {})", "function"),
        ] {
            let error = wait(&mut page, function, 100).await.unwrap_err();
            let expected = format!("wait_for timed out after 100ms: {reason}");
            assert_eq!(error, expected, "{function}");
        }
        // This will never work, so there is no reason to wait.
        let started = Instant::now();
        let error = wait(&mut page, "() => { return", 5000).await.unwrap_err();
        assert_eq!(
            error,
            "function is not JavaScript: SyntaxError: Unexpected end of input"
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
