//! Where a page leads to while it is loaded: the documents that its scripts,
//! forms and links ask for.

use std::collections::HashMap;
use std::time::Duration;

use deno_core::error::AnyError;
use url::Url;

use crate::Page;
use crate::js_runtime::internal_state::{PendingNavigation, merge_js_cookies_str};
use crate::net::headers::nav_headers_reload;
use crate::net::lock::lock;
use crate::net::{HttpClient, Response};
use crate::page_persistence::NavBudget;
use crate::page_spa::{SpaWaitOptions, brings_document, compute_spa_wait_budget};
use crate::script_runner::resolve_http_url;
use crate::stealth::StealthProfile;
use crate::tab_context::NavigateTabOutcome;
use crate::v8_deadline::V8ActionGuard;

const MAX_REDIRECTS: u8 = 10;

/// Asks for the next document of a page.
pub(crate) struct Follower<'a> {
    pub(crate) profile: &'a StealthProfile,
    pub(crate) client: &'a HttpClient,
    /// The address of the page.
    pub(crate) address: &'a str,
    pub(crate) budget: &'a NavBudget,
    /// What the caller of the navigation waits for.
    pub(crate) wait: Option<&'a SpaWaitOptions>,
    /// How often the page may lead somewhere.
    pub(crate) tries: u8,
}

impl Follower<'_> {
    /// Ask for `next`, where `page` leads to, with the headers `extra`.
    ///
    /// The page stays until there is a document that takes its place. After an
    /// answer that brings none, such as a file to keep, it goes on, and may lead
    /// somewhere else. Returns the page, and the answer with the next document.
    pub(crate) async fn next_document(
        &self,
        mut page: Page,
        mut next: PendingNavigation,
        mut extra: HashMap<String, String>,
    ) -> (NavigateTabOutcome, Option<Response>) {
        for _ in 0..self.tries {
            match self.ask(&next, extra).await {
                Err(error) => return (NavigateTabOutcome::timed_out(page, error), None),
                Ok(answer) if brings_document(&answer) => {
                    return (NavigateTabOutcome::ok(page), Some(answer));
                }
                Ok(_) => {}
            }
            let stayed = self.stay(page).await;
            (page, next) = match stayed {
                (outcome, Some(next)) => (outcome.page, next),
                (outcome, None) => return (outcome, None),
            };
            extra = page.event_loop.runtime_mut().harvest_kpsdk_headers();
        }
        (NavigateTabOutcome::ok(page), None)
    }

    async fn ask(
        &self,
        next: &PendingNavigation,
        extra: HashMap<String, String>,
    ) -> Result<Response, AnyError> {
        let page = Url::parse(self.address).ok();
        if next.method == "POST" {
            let origin = page.map(|page| page.origin().ascii_serialization());
            let headers = [
                ("content-type", "application/x-www-form-urlencoded".into()),
                ("origin", origin.unwrap_or_default()),
                ("referer", self.address.into()),
            ]
            .map(|(name, value): (&str, String)| (name.to_string(), value));
            let body = next.body.as_deref().unwrap_or_default().as_bytes();
            let answer = (self.client).post_bytes_follow(&next.url, body, &headers, MAX_REDIRECTS);
            return self
                .budget
                .run_http("pending POST navigation", answer)
                .await;
        }

        let page_host = page.as_ref().and_then(Url::host_str);
        let next_host = Url::parse(&next.url).ok();
        if page_host.is_none() || next_host.as_ref().and_then(Url::host_str) != page_host {
            let answer = self.client.get_follow(&next.url, MAX_REDIRECTS);
            return self.budget.run_http("pending GET navigation", answer).await;
        }
        let wants_hints = self.client.has_accept_ch(page_host.unwrap_or_default());
        let mut headers = nav_headers_reload(self.profile, self.address, wants_hints.await);
        headers.extend(extra);
        let answer = (self.client).get_follow_exact_headers(&next.url, &headers, MAX_REDIRECTS);
        let answer = self.budget.run_http("same-origin reload", answer).await?;
        tracing::debug!(status = answer.status, headers = ?answer.headers, "answer to a reload");
        Ok(answer)
    }

    /// Go on with the page until it meets what the caller waits for, or has nothing
    /// more to do. If it wants to leave before that, tell where to.
    async fn stay(&self, mut page: Page) -> (NavigateTabOutcome, Option<PendingNavigation>) {
        page.event_loop.reset_nav_pending();
        self.show_cookies(&mut page).await;
        if let Some(wait) = self.wait {
            let limit = self.budget.explicit_ref().map(NavBudget::total);
            let limit = compute_spa_wait_budget(limit, self.budget.elapsed());
            if let Some(met) = page.wait_or_leave(wait, limit).await {
                return (NavigateTabOutcome::waited(page, met), None);
            }
        } else if !page.event_loop.runtime_mut().is_js_terminated() {
            run_until_idle(&mut page, self.budget.iteration_drain_timeout()).await;
        }
        let next = page.event_loop.runtime_mut().take_pending_navigation();
        let next = next.and_then(|next| {
            let url = resolve_http_url(self.address, &next.url)?;
            Some(PendingNavigation { url, ..next })
        });
        (NavigateTabOutcome::ok(page), next)
    }

    /// The page sees the cookies that came with an answer, whatever that was.
    async fn show_cookies(&self, page: &mut Page) {
        let Ok(address) = Url::parse(&page.url()) else {
            return;
        };
        let cookies = lock(&self.client.cookies()).js_cookies_for(&address);
        if let Some(cookies) = cookies {
            let runtime = page.event_loop.runtime_mut();
            runtime.with_scope(|scope| merge_js_cookies_str(scope, &cookies));
        }
    }
}

impl Page {
    /// The page leads elsewhere, but nobody follows it there. So its document is what
    /// the caller gets, and counts as loaded.
    pub(crate) async fn remain(&mut self) {
        self.event_loop.reset_nav_pending();
        if self.event_loop.runtime_mut().wait_no_longer_for_load()
            && let Err(error) = self.event_loop.drain_ready().await
        {
            tracing::warn!(%error, "the page goes on with an error");
        }
    }
}

async fn run_until_idle(page: &mut Page, limit: Duration) {
    let guard = V8ActionGuard::new(page.event_loop.runtime_mut().isolate_handle(), limit);
    if let Err(error) = page.event_loop.run_until_idle(limit).await {
        tracing::warn!(%error, "the page goes on with an error");
    }
    if guard.finish() {
        page.event_loop.runtime_mut().set_js_terminated(true);
    }
}
