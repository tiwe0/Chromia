//! Whether a policy lets a script run whose code is in the page itself.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256, Sha384, Sha512};

use super::{Directive, HashAlgo, Policy, PolicySet, Source};

/// A script without an address.
#[derive(Clone, Copy)]
pub(crate) struct InlineScript<'a> {
    pub(crate) code: &'a str,
    pub(crate) nonce: &'a str,
    /// Whether it stands in the markup, and has not been added by another script.
    pub(crate) is_of_markup: bool,
}

impl PolicySet {
    /// Whether all of these policies let `script` run.
    pub(crate) fn allows_inline(&self, script: InlineScript) -> bool {
        let mut enforced = self.policies.iter().filter(|policy| !policy.report_only);
        enforced.all(|policy| policy.allows_inline(script))
    }
}

impl Policy {
    fn allows_inline(&self, script: InlineScript) -> bool {
        let mut directives = Directive::ScriptSrcElem.fallback_chain().iter();
        let sources = directives.find_map(|directive| self.directives.get(directive));
        sources.is_none_or(|sources| allow_inline(sources, script))
    }
}

fn allow_inline(sources: &[Source], script: InlineScript) -> bool {
    // With one of these `'unsafe-inline'` is only there for old browsers.
    let is_exact = |source: &Source| {
        use Source::{Hash, Nonce, StrictDynamic};
        matches!(source, Nonce(_) | Hash(..) | StrictDynamic)
    };
    let has_exact = sources.iter().any(is_exact);
    sources.iter().any(|source| match source {
        Source::UnsafeInline => !has_exact,
        Source::Nonce(nonce) => !nonce.is_empty() && nonce == script.nonce,
        Source::Hash(kind, hash) => is_hash_of(script.code, kind, hash),
        // What may run may also add others.
        Source::StrictDynamic => !script.is_of_markup,
        _ => false,
    })
}

/// Whether `hash` is that of `code`, in either of the two alphabets of Base64.
fn is_hash_of(code: &str, kind: &HashAlgo, hash: &str) -> bool {
    let own = match kind {
        HashAlgo::Sha256 => STANDARD.encode(Sha256::digest(code)),
        HashAlgo::Sha384 => STANDARD.encode(Sha384::digest(code)),
        HashAlgo::Sha512 => STANDARD.encode(Sha512::digest(code)),
    };
    let hash = hash.replace('-', "+").replace('_', "/");
    own.trim_end_matches('=') == hash.trim_end_matches('=')
}
