//! HTML that scripts and agents read back is what Chrome returns.

use chromia::Page;

async fn eval(html: &str, js: &str) -> String {
    let mut page = Page::from_html(html, None).await.expect("page");
    page.evaluate(js).expect("evaluate")
}

/// Template libraries keep markup in `<script>` and read it with `innerHTML`.
#[tokio::test]
async fn script_templates_are_not_escaped() {
    assert_eq!(
        eval(
            "<script id=t type=\"text/template\"><b>{{ a && b }}</b></script>",
            "document.getElementById('t').innerHTML",
        )
        .await,
        "<b>{{ a && b }}</b>"
    );
}

#[tokio::test]
async fn outer_html_escapes_text_and_attributes_only() {
    assert_eq!(
        eval(
            "<div id=d title=\"a<b\">1 < 2 &amp; 3&nbsp;<style>a > b {}</style></div>",
            "document.getElementById('d').outerHTML",
        )
        .await,
        "<div id=\"d\" title=\"a&lt;b\">1 &lt; 2 &amp; 3&nbsp;<style>a > b {}</style></div>"
    );
}

/// SVG icons are drawn with `<use xlink:href="#icon">`.
#[tokio::test]
async fn svg_links_keep_their_prefix() {
    let js = "
        const XLINK = 'http://www.w3.org/1999/xlink';
        const use = document.querySelector('use');
        const read = () => [use.outerHTML, use.getAttribute('xlink:href'),
                            use.getAttributeNS(XLINK, 'href')].join(' ');
        const parsed = read();
        use.setAttributeNS(XLINK, 'xlink:href', '#b');
        const changed = read();
        use.removeAttributeNS(XLINK, 'href');
        [parsed, changed, use.outerHTML].join('\\n')";
    assert_eq!(
        eval("<svg><use xlink:href=\"#a\"></use></svg>", js).await,
        "<use xlink:href=\"#a\"></use> #a #a\n\
         <use xlink:href=\"#b\"></use> #b #b\n\
         <use></use>"
    );
}

#[tokio::test]
async fn page_content_keeps_inline_scripts_intact() {
    let mut page = Page::from_html("<script>window.ok = 1 < 2 && true;</script>", None)
        .await
        .expect("page");
    assert!(
        page.content()
            .contains("<script>window.ok = 1 < 2 && true;</script>")
    );
}
