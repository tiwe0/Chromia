use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};

/// A stylesheet entry — either inline CSS or an external URL to fetch.
#[derive(Debug, Clone)]
pub enum StylesheetEntry {
    /// CSS text from a `<style>` block.
    Inline(String),
    /// href URL from `<link rel="stylesheet" href="...">`.
    External(String),
}

/// Parser-discovered `<link>` resource hints (`preconnect`, `modulepreload`,
/// `preload`) collected alongside stylesheets during initial HTML parsing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceHints {
    /// `<link rel="preconnect" href="...">` origins/URLs in document order.
    pub preconnects: Vec<String>,
    /// `<link rel="modulepreload" href="...">` `(href, optional_nonce)` pairs.
    pub modulepreloads: Vec<(String, Option<String>)>,
    /// `<link rel="preload" as="script" href="...">` `(href, optional_nonce)` pairs.
    pub script_preloads: Vec<(String, Option<String>)>,
    /// `<link rel="preload" as="style" href="...">` `(href, optional_nonce)` pairs.
    pub style_preloads: Vec<(String, Option<String>)>,
}

impl ResourceHints {
    /// Returns `true` when no resource hints were discovered in the document.
    pub fn is_empty(&self) -> bool {
        self.preconnects.is_empty()
            && self.modulepreloads.is_empty()
            && self.script_preloads.is_empty()
            && self.style_preloads.is_empty()
    }
}

/// Find all stylesheets of the document at `address`: `<style>` blocks and
/// `<link rel="stylesheet">` tags. Returns entries in document order. Mirrors the
/// `script_runner::find_scripts` pattern.
pub fn find_stylesheets(dom: &Dom, address: &str) -> Vec<StylesheetEntry> {
    let mut entries = Vec::new();
    let absolute = dom.absolute_addresses(address);
    collect_resources(dom, NodeId::DOCUMENT, &absolute, &mut entries, None);
    entries
}

/// Collect both stylesheets and `<link>` resource hints (`preconnect`,
/// `modulepreload`, `preload` for `script`/`style`) in a single DOM traversal.
pub fn collect_head_resources(dom: &Dom, address: &str) -> (Vec<StylesheetEntry>, ResourceHints) {
    let mut entries = Vec::new();
    let mut hints = ResourceHints::default();
    let absolute = dom.absolute_addresses(address);
    collect_resources(
        dom,
        NodeId::DOCUMENT,
        &absolute,
        &mut entries,
        Some(&mut hints),
    );
    (entries, hints)
}

fn attr_ci<'a>(attrs: &'a [crate::dom::node::Attribute], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|a| a.name.local.eq_ignore_ascii_case(name))
        .map(|a| a.value.as_str())
}

fn collect_resources(
    dom: &Dom,
    node_id: NodeId,
    absolute: &impl Fn(&str) -> String,
    entries: &mut Vec<StylesheetEntry>,
    mut hints: Option<&mut ResourceHints>,
) {
    let children = dom.children(node_id);
    for child_id in children {
        if let Some(node) = dom.get(child_id) {
            let mut is_template = false;
            if let NodeData::Element(elem) = &node.data {
                if elem.name.local.eq_ignore_ascii_case("template") {
                    is_template = true;
                }

                // <style> blocks
                if elem.name.local.eq_ignore_ascii_case("style") {
                    let type_attr = elem
                        .attrs
                        .iter()
                        .find(|a| a.name.local == "type")
                        .map(|a| a.value.as_str());
                    match type_attr {
                        None | Some("text/css") | Some("") => {
                            let css = dom.text_content(child_id);
                            if !css.trim().is_empty() {
                                entries.push(StylesheetEntry::Inline(css));
                            }
                        }
                        _ => {}
                    }
                }

                // <link ... href="...">
                if elem.name.local.eq_ignore_ascii_case("link")
                    && let Some(rel_raw) = attr_ci(&elem.attrs, "rel")
                    && let Some(href_raw) = attr_ci(&elem.attrs, "href")
                    && !href_raw.trim().is_empty()
                {
                    let href = absolute(href_raw);
                    if rel_raw.to_ascii_lowercase().contains("stylesheet") {
                        entries.push(StylesheetEntry::External(href.clone()));
                    }
                    if let Some(ref mut h) = hints {
                        let nonce = attr_ci(&elem.attrs, "nonce")
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string);
                        let mut has_preconnect = false;
                        let mut has_modulepreload = false;
                        let mut has_preload = false;
                        for tok in rel_raw.split_ascii_whitespace() {
                            if tok.eq_ignore_ascii_case("preconnect") {
                                has_preconnect = true;
                            } else if tok.eq_ignore_ascii_case("modulepreload") {
                                has_modulepreload = true;
                            } else if tok.eq_ignore_ascii_case("preload") {
                                has_preload = true;
                            }
                        }
                        if has_preconnect {
                            h.preconnects.push(href.clone());
                        }
                        if has_modulepreload {
                            h.modulepreloads.push((href.clone(), nonce.clone()));
                        }
                        if has_preload && let Some(as_raw) = attr_ci(&elem.attrs, "as") {
                            let as_val = as_raw.trim();
                            if as_val.eq_ignore_ascii_case("script") {
                                h.script_preloads.push((href, nonce));
                            } else if as_val.eq_ignore_ascii_case("style") {
                                h.style_preloads.push((href, nonce));
                            }
                        }
                    }
                }
            }
            if !is_template {
                collect_resources(dom, child_id, absolute, entries, hints.as_deref_mut());
            }
        }
    }
}

/// Resolve inline entries into CSS strings, leaving externals as-is.
/// For use in contexts without an HTTP client (from_html, with_profile).
pub fn resolve_inline_only(entries: &[StylesheetEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|e| match e {
            StylesheetEntry::Inline(css) => Some(css.clone()),
            StylesheetEntry::External(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "https://a.example/deep/link";

    #[test]
    fn finds_inline_style() {
        let dom = crate::html_parser::parse_html(
            "<html><head><style>.a { color: red; }</style></head><body></body></html>",
        );
        let entries = find_stylesheets(&dom, ADDRESS);
        assert_eq!(entries.len(), 1);
        assert!(matches!(&entries[0], StylesheetEntry::Inline(css) if css.contains("color: red")));
    }

    #[test]
    fn finds_link_stylesheet() {
        let dom = crate::html_parser::parse_html(
            r#"<html><head><link rel="stylesheet" href="/style.css"></head><body></body></html>"#,
        );
        let entries = find_stylesheets(&dom, ADDRESS);
        assert_eq!(entries.len(), 1);
        assert!(
            matches!(&entries[0], StylesheetEntry::External(href) if href == "https://a.example/style.css")
        );
    }

    #[test]
    fn finds_both_in_order() {
        let dom = crate::html_parser::parse_html(
            r#"<html><head>
                <base href="//cdn.example/app/">
                <link rel="stylesheet" href="/a.css">
                <style>.b { color: blue; }</style>
                <link rel="stylesheet" href="c.css">
            </head><body></body></html>"#,
        );
        let entries = find_stylesheets(&dom, ADDRESS);
        assert_eq!(entries.len(), 3);
        assert!(
            matches!(&entries[0], StylesheetEntry::External(h) if h == "https://cdn.example/a.css")
        );
        assert!(matches!(&entries[1], StylesheetEntry::Inline(_)));
        assert!(
            matches!(&entries[2], StylesheetEntry::External(h) if h == "https://cdn.example/app/c.css")
        );
    }

    #[test]
    fn ignores_non_stylesheet_links() {
        let dom = crate::html_parser::parse_html(
            r#"<html><head><link rel="icon" href="/favicon.ico"></head><body></body></html>"#,
        );
        let entries = find_stylesheets(&dom, ADDRESS);
        assert!(entries.is_empty());
    }

    #[test]
    fn resolve_inline_only_skips_external() {
        let entries = vec![
            StylesheetEntry::External("/a.css".into()),
            StylesheetEntry::Inline(".b { color: blue }".into()),
            StylesheetEntry::External("/c.css".into()),
        ];
        let resolved = resolve_inline_only(&entries);
        assert_eq!(resolved.len(), 1);
        assert!(resolved[0].contains("color: blue"));
    }

    #[test]
    fn collects_preconnect_modulepreload_and_script_style_preloads() {
        let dom = crate::html_parser::parse_html(
            r#"<html><head>
                <link rel="preconnect" href="https://api.example.com" crossorigin>
                <link rel="dns-prefetch preconnect" href="https://cdn.example.com">
                <link rel="modulepreload" href="/chunks/a.mjs" nonce="n1">
                <link rel="preload" as="script" href="/bundles/main.js" nonce="n2">
                <link rel="preload" as="style" href="/styles/theme.css">
                <link rel="preload" as="image" href="/hero.png">
                <link rel="stylesheet" href="/styles/base.css">
                <template><link rel="modulepreload" href="/inert.mjs"></template>
            </head><body></body></html>"#,
        );
        let (styles, hints) = collect_head_resources(&dom, ADDRESS);
        let at = |path| format!("https://a.example{path}");
        assert_eq!(styles.len(), 1);
        assert_eq!(
            hints.preconnects,
            vec!["https://api.example.com/", "https://cdn.example.com/"]
        );
        assert_eq!(
            hints.modulepreloads,
            vec![(at("/chunks/a.mjs"), Some("n1".to_string()))]
        );
        assert_eq!(
            hints.script_preloads,
            vec![(at("/bundles/main.js"), Some("n2".to_string()))]
        );
        assert_eq!(hints.style_preloads, vec![(at("/styles/theme.css"), None)]);
    }
}
