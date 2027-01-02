//! Keeps the search for one element and one selector within bounds.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use crate::css_selectors::ast::PseudoClass;
use crate::css_selectors::element::Element;
use crate::v8_deadline::must_stop;

/// How much was looked at so far to find out whether a selector describes an
/// element, and what came out.
///
/// Every part of `:is(:is(:is(a *) *) *) *` looks at all ancestors of an element,
/// and for each of them the next part does so again. Without a memory a few words
/// like these would keep a thread busy for ever, and V8 cannot end native code.
#[derive(Default)]
pub(super) struct Effort {
    steps: Cell<u64>,
    is_over: Cell<bool>,
    /// What is known about an element and a pseudo-class. Only a long search has
    /// it, as most are over after a few steps.
    known: RefCell<Option<Box<Known>>>,
}

type Known = HashMap<(u32, *const PseudoClass), bool>;

thread_local! {
    /// How many searches of this thread have been given up.
    static GIVEN_UP: Cell<u32> = const { Cell::new(0) };
}

/// Do `work`, and tell whether all searches in it have come to their end. If not,
/// something may be missing in what it brings, which must not be kept then.
pub(crate) fn completely<T>(work: impl FnOnce() -> T) -> (T, bool) {
    let before = GIVEN_UP.get();
    let result = work();
    (result, GIVEN_UP.get() == before)
}

impl Effort {
    /// Steps from one look at the time to the next, as each takes a lock.
    const PAUSE: u64 = 1 << 10;
    /// Steps that are done without a memory.
    const SHORT: u64 = 1 << 10;
    /// Answers that are remembered at the same time.
    const MOST: usize = 1 << 16;

    /// To be asked for every element that is looked at.
    pub(super) fn is_over(&self) -> bool {
        let steps = self.steps.get() + 1;
        self.steps.set(steps);
        if steps.is_multiple_of(Self::PAUSE) && must_stop() && !self.is_over.replace(true) {
            GIVEN_UP.set(GIVEN_UP.get().wrapping_add(1));
        }
        self.is_over.get()
    }

    /// Whether the search has come to its end, so that its answer counts.
    pub(super) fn is_done(&self) -> bool {
        !self.is_over.get()
    }

    /// What `ask` says about whether `class` fits `element`.
    pub(super) fn once<E: Element>(
        &self,
        element: &E,
        class: &PseudoClass,
        ask: impl FnOnce() -> bool,
    ) -> bool {
        let key = match element.number() {
            Some(number) if self.steps.get() > Self::SHORT => (number, std::ptr::from_ref(class)),
            _ => return ask(),
        };
        if let Some(known) = &*self.known.borrow()
            && let Some(&fits) = known.get(&key)
        {
            return fits;
        }
        let fits = ask();
        let mut known = self.known.borrow_mut();
        let known = known.get_or_insert_default();
        if known.len() >= Self::MOST {
            known.clear();
        }
        known.insert(key, fits);
        fits
    }
}

#[cfg(test)]
mod tests {
    use crate::css_selectors::{matches_selector, parse_selector_list};
    use crate::dom::DomElement;
    use crate::html_parser::parse_html;
    use std::time::{Duration, Instant};

    /// Whether `selector`, put into `level` again and again, describes the `<p>`.
    fn fits(html: &str, selector: &str, level: &str, times: usize) -> bool {
        let dom = parse_html(html);
        let p = dom.get_element_by_id("p").unwrap();
        let selector = (0..times).fold(selector.to_string(), |s, _| level.replace('$', &s));
        let selectors = parse_selector_list(&selector).unwrap();
        matches_selector(&DomElement::new(&dom, p).unwrap(), &selectors[0])
    }

    #[test]
    fn lists_in_lists_do_not_multiply_the_work() {
        let start = Instant::now();
        let deep = format!("<body>{}<p id=p>", "<div><b></b>".repeat(60));
        let wide = format!("<body>{}<p id=p>", "<div></div>".repeat(60));
        for (html, level) in [
            (&deep, ":is($) *"),
            (&deep, ":where(b, $) > *"),
            (&deep, ":is(:has(> b ~ div) $) *"),
            (&wide, ":is($) ~ *"),
            (&wide, ":is(b + *, $) + *"),
        ] {
            assert!(fits(html, "*", level, 16), "{level}");
            assert!(!fits(html, "i *", level, 16), "{level}");
        }
        // Two in a row say what was said without them.
        assert!(fits(&deep, "div *", ":not(:not($))", 16));
        assert!(!fits(&deep, "i *", ":not(:not($))", 16));
        for level in [":not(:not($) *) *", ":nth-child(n of $) *"] {
            fits(&deep, "i *", level, 16);
        }
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}
