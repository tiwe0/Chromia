use super::*;

fn parse(source: &str) -> Dom {
    let mut dom = Dom::new();
    dom.parse_xml_into(NodeId::DOCUMENT, source);
    dom
}

fn error(source: &str) -> String {
    let dom = parse(source);
    let report = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "parsererror");
    let text = report
        .first()
        .map(|id| dom.text_content(dom.children(*id)[1]));
    text.unwrap_or_default().trim_end().to_string()
}

/// What Chrome 159 says about each of these.
#[test]
fn errors_are_those_of_chrome() {
    for (source, expected) in [
        ("", "error on line 1 at column 1: Document is empty"),
        (
            "abc",
            "error on line 1 at column 1: Start tag expected, '<' not found",
        ),
        (
            "<a>",
            "error on line 1 at column 4: Premature end of data in tag a line 1",
        ),
        (
            "<a>\n<b>x</a>",
            "error on line 2 at column 9: Opening and ending tag mismatch: b line 2 and a",
        ),
        (
            "<a/><b/>",
            "error on line 1 at column 5: Extra content at the end of the document",
        ),
        (
            "<r><p:i/></r>",
            "error on line 1 at column 8: Namespace prefix p on i is not defined",
        ),
        (
            "<r p:a=\"1\"/>",
            "error on line 1 at column 11: Namespace prefix p for a on r is not defined",
        ),
        (
            "<:a/>",
            "error on line 1 at column 4: Failed to parse QName ':a'",
        ),
        (
            "<a>x&nbsp;y</a>",
            "error on line 1 at column 11: Entity 'nbsp' not defined",
        ),
        (
            "<a>x & y</a>",
            "error on line 1 at column 7: xmlParseEntityRef: no name",
        ),
        (
            "<a>&amp</a>",
            "error on line 1 at column 8: EntityRef: expecting ';'",
        ),
        (
            "<a b=\"1\" b=\"2\"/>",
            "error on line 1 at column 15: Attribute b redefined",
        ),
        (
            "<a b/>",
            "error on line 1 at column 5: Specification mandates value for attribute b",
        ),
        (
            "<a b=1/>",
            "error on line 1 at column 6: AttValue: \" or ' expected",
        ),
        (
            "<a b=\"<\"/>",
            "error on line 1 at column 7: Unescaped '<' not allowed in attributes values",
        ),
        (
            "<a b=\"1\"c=\"2\"/>",
            "error on line 1 at column 9: attributes construct error",
        ),
        (
            "<1a/>",
            "error on line 1 at column 2: StartTag: invalid element name",
        ),
        (
            "<a>]]></a>",
            "error on line 1 at column 4: Sequence ']]>' not allowed in content",
        ),
        (
            "<a><!-- a -- b --></a>",
            "error on line 1 at column 11: Double hyphen within comment: <!-- a",
        ),
        (
            "<a>\u{1}</a>",
            "error on line 1 at column 4: PCDATA invalid Char value 1",
        ),
        (
            "<a xmlns:xmlns=\"urn:x\"/>",
            "error on line 1 at column 23: redefinition of the xmlns prefix is forbidden",
        ),
        (
            "<a xmlns:p=\"\"/>",
            "error on line 1 at column 14: xmlns:p: Empty XML namespace is not allowed",
        ),
        ("<r/>", ""),
    ] {
        assert_eq!(error(source), expected, "{source}");
    }
}

#[test]
fn prefixes_become_namespaces() {
    let dom =
        parse("<r xmlns=\"urn:d\" xmlns:p=\"urn:p\"><p:a p:b=\"1\" c=\"2\"/><d xmlns=\"\"/></r>");
    let name = |tag: &str| {
        let id = dom.get_elements_by_tag_name(NodeId::DOCUMENT, tag)[0];
        dom.get(id)
            .and_then(|n| n.as_element())
            .expect("an element")
    };
    assert!(name("r").name.is(Some("urn:d"), "r"));
    let a = name("a");
    assert!(a.name.is(Some("urn:p"), "a"));
    assert!(a.attrs[0].name.is(Some("urn:p"), "b"));
    assert!(a.attrs[1].name.is(None, "c"));
    assert!(name("d").name.is(Some(""), "d"));
}

#[test]
fn a_fragment_sees_the_prefixes_around_it() {
    let mut dom = parse("<r xmlns=\"urn:d\" xmlns:p=\"urn:p\"><i/></r>");
    let inner = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "i")[0];
    let nodes = dom.parse_xml_fragment(Some(inner), "<a/><p:b/>text");
    let nodes = nodes.expect("well-formed markup");
    assert_eq!(nodes.len(), 3);
    let ns = |id: NodeId| dom.get(id)?.as_element()?.name.ns.as_deref();
    assert_eq!(ns(nodes[0]), Some("urn:d"));
    assert_eq!(ns(nodes[1]), Some("urn:p"));
    for broken in ["<a>", "</i>", "a & b"] {
        assert!(
            dom.parse_xml_fragment(Some(inner), broken).is_none(),
            "{broken}"
        );
    }
}

#[test]
fn a_prefix_gets_its_outer_meaning_back() {
    let dom = parse(
        "<p:a xmlns:p=\"urn:1\"><p:b xmlns:p=\"urn:2\"><p:c xmlns:p=\"urn:3\"/><p:d/></p:b><p:e/></p:a>",
    );
    for (tag, ns) in [("a", 1), ("b", 2), ("c", 3), ("d", 2), ("e", 1)] {
        let id = dom.get_elements_by_tag_name(NodeId::DOCUMENT, tag)[0];
        let element = dom.get(id).and_then(|n| n.as_element());
        let ns = format!("urn:{ns}");
        assert_eq!(
            element.expect("an element").name.ns.as_deref(),
            Some(&*ns),
            "{tag}"
        );
    }
}

/// With a copy of all namespaces for each of them, this took 1.5 GB.
#[test]
fn every_element_can_declare_a_namespace() {
    let n = MAX_DEPTH - 1;
    let start: String = (0..n)
        .map(|i| format!("<p{i}:a xmlns:p{i}=\"urn:{i}\">"))
        .collect();
    let end: String = (0..n).rev().map(|i| format!("</p{i}:a>")).collect();
    let started = std::time::Instant::now();
    let dom = parse(&format!("{start}<p0:b/>{end}"));
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    let inner = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "b")[0];
    let element = dom.get(inner).and_then(|n| n.as_element());
    assert!(element.expect("an element").name.is(Some("urn:0"), "b"));
}

#[test]
fn deep_documents_do_not_overflow_the_stack() {
    let deep = |n: usize| format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
    assert_eq!(error(&deep(MAX_DEPTH)), "");
    assert!(error(&deep(MAX_DEPTH + 1)).ends_with("Excessive node nesting."));
}
