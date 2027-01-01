//! What the hosts tell about a page once it has loaded.

use serde::{Deserialize, Serialize};

use crate::Page;

/// A `Send` snapshot of a rendered page (the `Page` itself stays on the engine
/// thread).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageSnapshot {
    pub url: String,
    pub title: String,
    /// The HTML of the page, or nothing if [`Contents`] leaves it out.
    pub html: String,
    /// The text that a reader sees, or nothing if [`Contents`] leaves it out.
    pub text: String,
    /// Honest outcome tag: `pass`, `thin-shell`, `render-incomplete`,
    /// `edge-block`, `sensor-fail`, `challenge-incomplete`.
    pub verdict: String,
    /// Whether `verdict` is one of the challenge classes.
    pub is_challenge: bool,
}

/// Which contents of the page a [`PageSnapshot`] holds.
///
/// To write out an article and hand it over takes a fifth of the CPU time of its
/// load, so leave out what nobody reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contents {
    pub html: bool,
    pub text: bool,
}

impl Contents {
    pub const ALL: Self = Self {
        html: true,
        text: true,
    };
    pub const NONE: Self = Self {
        html: false,
        text: false,
    };
}

impl Default for Contents {
    fn default() -> Self {
        Self::ALL
    }
}

impl PageSnapshot {
    /// Looks at a page.
    pub(crate) fn of(page: &mut Page, contents: Contents) -> Self {
        let verdict = page.challenge_verdict();
        Self {
            url: page.url(),
            title: page.title(),
            html: if contents.html {
                page.content()
            } else {
                String::new()
            },
            text: if contents.text {
                page.text_content()
            } else {
                String::new()
            },
            verdict: verdict.as_str().to_string(),
            is_challenge: verdict.is_challenge(),
        }
    }
}
