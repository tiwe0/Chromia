use crate::Page;
use crate::js_runtime::runtime::{is_thread_isolate_suffix, is_thread_isolate_top};
use crate::stealth::StealthProfile;
use std::sync::Mutex;

impl Page {
    pub(crate) fn isolate_seq(&self) -> u64 {
        self.event_loop.isolate_seq()
    }

    /// Returns `true` iff this page and all of its materialized child iframes
    /// occupy the exact top suffix of this OS thread's V8 isolate LIFO stack,
    /// meaning dropping `self` right now strictly preserves V8 LIFO order.
    pub(crate) fn is_top_of_isolate_stack(&self) -> bool {
        let mut seqs = Vec::with_capacity(1 + self.children.len());
        seqs.push(self.isolate_seq());
        for child in &self.children {
            seqs.push(child.isolate_seq());
        }
        is_thread_isolate_suffix(&seqs)
    }

    /// Pop and drop the newest child iframe if it is currently at the very top
    /// of this OS thread's V8 isolate stack.
    pub(crate) fn pop_top_child_if_stack_top(&mut self) -> bool {
        if self
            .children
            .last()
            .is_some_and(|c| is_thread_isolate_top(c.isolate_seq()))
        {
            self.children.pop();
            true
        } else {
            false
        }
    }
}

/// Peel any top-of-stack `ChildIframe` isolates across `pages` and evict excess
/// newest idle pages (`pages.len() > max_size`) that occupy the top of this OS
/// thread's V8 isolate stack, iterating to a fixed point so interleaved child
/// isolates exposed by an eviction are also drained immediately.
fn drain_top_isolates(pages: &mut Vec<Page>, max_size: usize) {
    loop {
        let mut progress = false;
        for page in pages.iter_mut().rev() {
            while page.pop_top_child_if_stack_top() {
                progress = true;
            }
        }
        if pages.len() > max_size && pages.last().is_some_and(Page::is_top_of_isolate_stack) {
            pages.pop();
            progress = true;
        }
        if !progress {
            break;
        }
    }
}

/// A pool of warm Page instances.
/// Reusing pages skips V8 isolate creation and bootstrap JS execution.
///
/// V8 requires `OwnedIsolate` instances created on the same OS thread to be
/// dropped in strict reverse creation order (LIFO). `PagePool` keeps idle pages
/// sorted ascending by isolate creation sequence, pops newest-first on
/// [`Self::acquire`], evicts excess capacity only from the top of the thread's
/// isolate stack, and tears down remaining pages in strict reverse order on
/// `Drop`.
pub struct PagePool {
    idle_pages: Mutex<Vec<Page>>,
    max_size: usize,
}

impl PagePool {
    /// Create a new warm page pool retaining up to `max_size` idle pages.
    pub fn new(max_size: usize) -> Self {
        Self {
            idle_pages: Mutex::new(Vec::with_capacity(max_size)),
            max_size,
        }
    }

    /// Acquire a page from the pool or create a new one.
    /// The page is sanitized (swapped to empty DOM) before being returned.
    pub async fn acquire(
        &self,
        profile: Option<StealthProfile>,
    ) -> Result<Page, deno_core::error::AnyError> {
        let idle = {
            let mut pages = self.idle_pages.lock().unwrap_or_else(|e| e.into_inner());
            drain_top_isolates(&mut pages, self.max_size);
            if self.max_size == 0 {
                None
            } else {
                // Pick the newest idle page that has NO buried `ChildIframe`s
                // left (any top-of-stack children were just drained above). A
                // page still holding children buried underneath a live sibling
                // isolate stays parked in `idle_pages` so `reset_for_reuse()`
                // never drops a buried child isolate out of LIFO order.
                pages
                    .iter()
                    .rposition(|p| p.child_iframe_count() == 0)
                    .map(|idx| pages.remove(idx))
            }
        };

        if let Some(mut page) = idle {
            // `reset_for_reuse` FIRST: the reapers it runs (timers,
            // listeners, DOM registries, custom elements, page globals,
            // orphan Workers, child iframes) are all keyed to the outgoing
            // document, and every one of them was previously wired only to
            // `Page::drop` — which a pool, by definition, never reaches.
            page.reset_for_reuse();
            page.reload_html("<html><head></head><body></body></html>", "about:blank");
            return Ok(page);
        }

        // Create a new one if no reusable idle page is available
        Page::from_html("<html><head></head><body></body></html>", profile).await
    }

    /// Return a page to the pool.
    ///
    /// Maintains ascending isolate creation order and drains exposed
    /// top-of-stack child iframes and excess newest pages to a fixed point,
    /// deferring eviction while newer sibling isolates remain live.
    pub fn release(&self, page: Page) {
        let mut pages = self.idle_pages.lock().unwrap_or_else(|e| e.into_inner());
        let pos = pages
            .binary_search_by_key(&page.isolate_seq(), Page::isolate_seq)
            .unwrap_or_else(|i| i);
        pages.insert(pos, page);
        drain_top_isolates(&mut pages, self.max_size);
    }

    /// Acquire a warm Page and navigate it to `url`. Saves the V8-isolate +
    /// bootstrap cost (~150 ms) compared to calling [`crate::Page::navigate`]
    /// cold for every URL. The caller is expected to `release(page)` once
    /// done extracting content so the warm isolate stays in the pool.
    ///
    /// Profile note: the returned page reuses whatever profile its V8
    /// isolate was originally built with. The first call seeds the pool
    /// with the requested profile; subsequent calls return the same
    /// isolate regardless of profile argument. If your workload needs
    /// multiple profiles, run a `PagePool` per profile — V8 bootstrap
    /// is profile-baked, so per-profile pools are the correct unit
    /// anyway.
    ///
    /// Anti-bot pages: warm reuse is for benign content extraction. If
    /// the response is a challenge document, the engine's cookie-diff
    /// / pending-nav iteration loop is NOT run (warm path skips it for
    /// simplicity). Caller should `release(page)` and fall back to
    /// `Page::navigate(url, profile, max_iter)` for challenge-protected
    /// origins — the challenge VM dominates runtime anyway, so warm
    /// reuse offers little benefit there.
    pub async fn navigate(
        &self,
        url: &str,
        profile: StealthProfile,
    ) -> Result<Page, deno_core::error::AnyError> {
        let mut page = self.acquire(Some(profile.clone())).await?;
        if let Err(err) = page.navigate_warm(url).await {
            // Return `page` via `release` instead of dropping it inline: if a
            // newer `Page` is still checked out on this thread, dropping an
            // older acquired page here would violate V8 LIFO drop order.
            self.release(page);
            return Err(err);
        }

        // Warm-path challenge caveat: we deliberately do NOT cold-fall-back
        // by building a fresh `Page::navigate` here while the pool's isolates
        // are alive, because V8 requires isolates be dropped in reverse
        // creation order (LIFO). Challenge-protected origins should be
        // navigated with `Page::navigate(url, profile, max_iter)` directly.
        Ok(page)
    }
}

impl Drop for PagePool {
    fn drop(&mut self) {
        let mut pages = self.idle_pages.lock().unwrap_or_else(|e| e.into_inner());
        while !pages.is_empty() {
            let before = pages.len();
            drain_top_isolates(&mut pages, 0);
            if pages.len() == before {
                // Fallback when an external isolate still sits above the pool.
                pages.pop();
            }
        }
    }
}
