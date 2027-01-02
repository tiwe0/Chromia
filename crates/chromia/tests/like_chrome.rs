//! Scripts that Chrome 159 and Chromia must answer in the same way.
//!
//! `chrome/NAME.js` returns a JSON object with the result of each of its cases,
//! and `chrome/NAME.json` is what it returned in Chrome. To add a case, write it
//! into the script, run the script in Chrome and save the answer.

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;
use serde_json::{Map, Value};
use std::time::Duration;

const PAGE: &str = "<!DOCTYPE html><html><head></head><body></body></html>";

/// The answers to `script`, which may return a promise, on the page `html`.
async fn ask(html: &str, script: &str) -> Map<String, Value> {
    let profile = Some(chrome_160_macos());
    let mut page = Page::from_html_with_url(html, "http://127.0.0.1/", profile)
        .await
        .expect("the page loads");
    let answers = page
        .evaluate_with_options(script, true, Duration::from_secs(20))
        .await
        .expect("the script runs");
    match serde_json::from_str(&answers).expect("JSON") {
        Value::Object(answers) => answers,
        Value::String(answers) => serde_json::from_str(&answers).expect("JSON"),
        other => panic!("no object: {other}"),
    }
}

/// Compare with Chrome. `different` are the cases that are known to differ, so
/// this also fails when one of them gets right.
fn compare(answers: &Map<String, Value>, chrome: &str, different: &[&str]) {
    let chrome: Map<String, Value> = serde_json::from_str(chrome).expect("JSON");
    let wrong: Vec<String> = chrome
        .iter()
        .filter_map(|(name, expected)| {
            let answer = answers.get(name).unwrap_or(&Value::Null);
            match (answer == expected, different.contains(&name.as_str())) {
                (true, true) => Some(format!("{name}\n  is right now")),
                (false, false) => Some(format!("{name}\n  Chrome  {expected}\n  Chromia {answer}")),
                _ => None,
            }
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "{} cases:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

macro_rules! like_chrome {
    ($($(#[$doc:meta])* $name:ident on $page:expr, different: $different:expr;)*) => {$(
        $(#[$doc])*
        #[tokio::test]
        async fn $name() {
            let answers = ask($page, include_str!(concat!("chrome/", stringify!($name), ".js"))).await;
            let chrome = include_str!(concat!("chrome/", stringify!($name), ".json"));
            compare(&answers, chrome, &$different);
        }
    )*};
}

like_chrome! {
    selectors on PAGE, different: [];
    sheet_errors on PAGE, different: [
        ".a{color:blue\\9;}",              // values that are not valid are kept
        "style=\"color:{blue}\"",
        "style=\"color:blue}\"",
        "style=\"@foo{x:y}color:blue\"",  // the attribute is only split at `;`
        "@namespace \"x\";",              // not supported
    ];
    boxes on PAGE, different: [
        "w\\69 dth:30px", // names and units with escapes are not known
        "w\\69\r\ndth:30px",
        "width:30\\70\r\nx",
    ];
    conditions on PAGE, different: [];
    lazy_properties on PAGE, different: [];
    languages on PAGE, different: [];
    pseudo_elements on PAGE, different: [];
    names on PAGE, different: [];
    valid_names on PAGE, different: [];
    namespaces on PAGE, different: [];
    computed_values on PAGE, different: [
        // What one value leaves out is not added.
        "#p { position: absolute; background-position: 0 } background-position",
        "#p { position: absolute; background-size: 0 } background-size",
        "#p { position: absolute; letter-spacing: 0 } letter-spacing", // `normal`
    ];
    attribute_nodes on PAGE, different: [];
    attribute_records on PAGE, different: [
        "style",     // `left: 0` is written `left: 0px`
        "reflected", // `ariaLabel` and `part` are missing
        "input",     // a new type moves the value into the attribute
    ];
    /// Values that are not valid are kept instead of refused.
    style_records on PAGE, different: [
        "none color=bad",
        "\"\" color=bad",
        "\"color: red\" color=bad",
        "\"color:red;foo:bar\" color=\"\"",
        "\"color:red;foo:bar\" color=bad",
        "\"color:red;foo:bar\" remove",
        "\"color:red;foo:bar\" setProperty \"\"",
        "\"color:red;foo:bar\" setProperty important",
        "\"color:red;foo:bar\" --x",
        "\"color: red !important; top: 1px\" color=bad",
    ];
    markup on PAGE, different: [];
    processing_instructions on PAGE, different: [];
    fragments on PAGE, different: [];
    markup_methods on PAGE, different: [
        "setHTML",
        "setHTML in a shadow root",
        "setHTML without arguments",
        "xml template", // the content of a template has the type of the page
    ];
    shadow_trees on PAGE, different: [
        "attachShadow svg",              // `<div>` in the namespace of SVG
        "declared shadowrootmode=OPEN",  // html5ever wants it in small letters
        "template owner",                // the content of a template belongs to the page
        "fragment from a template",
    ];
    xml on PAGE, different: [
        // After the first error Chrome lists others that follow from it.
        "unclosed inside",
        "mismatch",
        "only text",
        "text before",
        "unknown entity",
        "bare ampersand",
        "declaration",           // `<?xml …?>` is not kept
        "cdata",                 // becomes text
        "rss",                   // the same
        "doctype with entities", // entities of the document itself
        "doc properties",        // the address and the encoding
    ];
    xml_documents on PAGE, different: [];
    placement on PAGE, different: [
        // Methods of `Range` report the errors of those that they call.
        "insertNode document",
        "insertNode doctype",
        "surroundContents document",
        "surroundContents fragment",
        "surroundContents elements",
        "surroundContents empty",
        "surroundContents shadow",
        "surroundContents text",
        "surroundContents comment",
        "surroundContents doctype",
    ];
    move_before on PAGE, different: [
        "focus lost by insertBefore",
    ];
    mutation_records on PAGE, different: [];
    /// The text that agents read, too.
    inner_text on PAGE, different: [
        "hidden option",        // is left out, as nobody can choose it
        "of an inline element", // the space before the text that follows it
        "inside",               // the same, before what is in a slot
    ];
    offset_parent on PAGE, different: [];
    custom_elements on PAGE, different: [
        // The content of a template has no document of its own.
        "innerHTML, detached node moved into a template",
    ];
    element_constructors on PAGE, different: [
        // Hear of it at once, and in Chrome as a microtask.
        "elements in a declared tree that is emptied",
    ];
    scripts_in_markup on include_str!("chrome/scripts_in_markup.html"), different: [
        "image by innerHTML", // `onload` and `onerror` in markup
    ];
    addresses on PAGE, different: [
        "link", // `click()` of a link by a script, and what follows
        "back again",
        "back over a hash",
        "forward",
        "go(-2)",
        "go(1000)",
    ];
    history on PAGE, different: [];
    base on PAGE, different: [
        "invalid", // counts as none
    ];
    base_in_frames on PAGE, different: [
        // Chrome remembers the base that the page had when it made the frame.
        "blank after the base is gone",
        "srcdoc after the base is gone",
    ];
    address_attributes on PAGE, different: [
        // Chrome writes them completed, `http://[/`.
        "form.action invalid",
        "input.formAction invalid",
        "button.formAction invalid",
    ];
    invalid_addresses on PAGE, different: [
        "serviceWorker",
        "caches", // no "Failed to execute …"
        "caches.add",
        "cookieStore",
        "navigation",
        "registerProtocolHandler",
    ];
    animation_frames on PAGE, different: [];
    timers on PAGE, different: [];
    frames_gone on PAGE, different: [
        // Listeners of the frame are still called if somebody fires the event.
        "event in it",
        "event in its document",
    ];
    modules on PAGE, different: [
        "syntax error", // followed by the place, " at data:…:1:1"
        "static import of a name that is missing",
        "static bare import", // like the one of `import()`, without an explanation
        "static import of nothing", // names the module that is missing
    ];
    tree_setters on PAGE, different: [];
    tree_order on PAGE, different: [
        "a callback that throws", // no `error` event at the window
        "script and frame",       // a frame has its window too early
    ];
    traversal on PAGE, different: [
        // Chrome loses the place of the iterator.
        "createNodeIterator: filter that asks again",
    ];
    other_documents on PAGE, different: [];
    tree_odds on PAGE, different: [
        "append(x, doctype)", // names the fragment in the message
    ];
}
