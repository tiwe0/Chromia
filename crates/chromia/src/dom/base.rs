//! `<base>`, which says what relative addresses in a document are relative to.

use url::Url;

use super::arena::Dom;
use super::node::NodeId;

impl Dom {
    /// What relative addresses are relative to in the tree of `document`, if it
    /// has a `<base>` that says so. That one can be relative to `address`, the
    /// address of the document.
    pub(crate) fn base_url(&self, document: NodeId, address: &Url) -> Option<Url> {
        let written = self.first_base(document)?;
        let base = address.join(written).ok()?;
        let counts = !written.trim().is_empty() && !matches!(base.scheme(), "data" | "javascript");
        counts.then_some(base)
    }

    /// Makes the addresses in the markup of the page at `address` absolute.
    /// What cannot be read as an address stays as it is.
    pub(crate) fn absolute_addresses(&self, address: &str) -> impl Fn(&str) -> String + use<> {
        let address = Url::parse(address).ok();
        let base = address.map(|address| {
            let base = self.base_url(NodeId::DOCUMENT, &address);
            base.unwrap_or(address)
        });
        move |written| {
            let is_data = crate::script_runner::is_data_uri(written);
            let base = base
                .as_ref()
                .filter(|_| !is_data && !written.trim().is_empty());
            let address = base.and_then(|base| base.join(written).ok());
            address.map_or_else(|| written.to_string(), Into::into)
        }
    }

    fn first_base(&self, document: NodeId) -> Option<&str> {
        let href = |id: NodeId| self.get(id)?.as_element()?.attribute("href");
        let up = |id: &NodeId| self.get(*id)?.parent;
        let counts = |id: &NodeId| {
            href(*id).is_some() && std::iter::successors(Some(*id), up).last() == Some(document)
        };
        let mut bases = self.bases.iter().copied().filter(counts);
        let base = bases.next()?;
        let first = match bases.next() {
            None => Some(base),
            Some(_) => self
                .preorder(document)
                .map(|node| node.id)
                .find(|id| self.bases.contains(id) && href(*id).is_some()),
        };
        href(first?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_parser::parse_html;

    fn base(html: &str) -> Option<String> {
        let address = Url::parse("https://a.example/b/c?d#e").unwrap();
        let base = parse_html(html).base_url(NodeId::DOCUMENT, &address);
        base.map(Into::into)
    }

    #[test]
    fn the_first_base_with_an_address_counts() {
        for (html, expected) in [
            ("<p>", None),
            ("<base target=_blank>", None),
            ("<base href=/x/>", Some("https://a.example/x/")),
            ("<base href='x/'>", Some("https://a.example/b/x/")),
            ("<base href=//cdn.example/y>", Some("https://cdn.example/y")),
            (
                "<base><base href=/1/><base href=/2/>",
                Some("https://a.example/1/"),
            ),
            ("<body><base href=/body/>", Some("https://a.example/body/")),
            ("<base href=' '><base href=/2/>", None),
            ("<base href='javascript:1'>", None),
            ("<base href='data:,x'>", None),
            ("<base href='http://['>", None),
            ("<svg><base href=/svg/></svg>", None),
            ("<template><base href=/template/></template>", None),
        ] {
            assert_eq!(base(html).as_deref(), expected, "{html}");
        }
    }

    #[test]
    fn addresses_in_markup_become_absolute() {
        let html = "<base href=/app/>";
        let absolute = parse_html(html).absolute_addresses("https://a.example/deep/link");
        for (written, expected) in [
            ("main.js", "https://a.example/app/main.js"),
            (" /main.js ", "https://a.example/main.js"),
            ("//cdn.example/x", "https://cdn.example/x"),
            ("https://b.example", "https://b.example/"),
            ("data:,a\nb", "data:,a\nb"),
            ("http://[", "http://["),
            ("", ""),
        ] {
            assert_eq!(absolute(written), expected, "{written}");
        }
        let absolute = parse_html(html).absolute_addresses("about:blank");
        assert_eq!(absolute("main.js"), "main.js");
    }

    #[test]
    fn a_base_counts_as_long_as_it_is_there() {
        let address = Url::parse("https://a.example/").unwrap();
        let mut dom = parse_html("<base href=/1/><base href=/2/>");
        let bases = dom.bases.clone();
        dom.detach(bases[0]);
        let base = dom.base_url(NodeId::DOCUMENT, &address).unwrap();
        assert_eq!(base.path(), "/2/");

        let head = dom.get(bases[1]).unwrap().parent.unwrap();
        dom.append_child(head, bases[0]);
        let base = dom.base_url(NodeId::DOCUMENT, &address).unwrap();
        assert_eq!(base.path(), "/2/");

        dom.remove(bases[1]);
        assert_eq!(dom.bases, [bases[0]]);
        dom.remove(bases[0]);
        assert_eq!(dom.base_url(NodeId::DOCUMENT, &address), None);
    }
}
