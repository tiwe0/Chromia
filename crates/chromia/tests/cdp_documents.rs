//! Documents that a client of the debugging protocol writes, describes and
//! leaves. `page.setContent()` of Playwright is `document.open()`, `write()` and
//! `close()`.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chromia::cdp::{
    CallFunctionOnParams, CdpEventOut, CdpTabCmd, CdpTabResponse, EvaluateParams, EvaluateResult,
    NodeDesc,
};
use chromia::host::HostError;
use chromia::host::manager::{CreateInstanceRequest, CreateTabRequest, InstanceManager};
use chromia::stealth::presets::chrome_160_macos;
use chromia::{Page, WaitForOptions};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// The page at `address`, and what a client of it hears.
async fn open(address: &str) -> (Page, UnboundedReceiver<CdpEventOut>) {
    let page = Page::navigate(address, chrome_160_macos(), 1).await;
    let mut page = page.unwrap();
    page.init_cdp_default_context(1);
    let (sender, events) = unbounded_channel();
    page.set_cdp_event_sink(Some(sender));
    (page, events)
}

async fn evaluate(page: &mut Page, params: EvaluateParams) -> Result<EvaluateResult, HostError> {
    let answer = page.execute_cdp_cmd(CdpTabCmd::RuntimeEvaluate(params));
    match answer.await? {
        CdpTabResponse::Evaluate(answer) => Ok(answer),
        other => panic!("{other:?}"),
    }
}

/// What the promise `expression` gives.
async fn ask(page: &mut Page, expression: &str) -> Value {
    let params = EvaluateParams {
        expression: expression.into(),
        await_promise: true,
        return_by_value: true,
        ..Default::default()
    };
    let answer = evaluate(page, params).await.unwrap();
    assert!(answer.exception_details.is_none(), "{answer:?}");
    answer.result.value.unwrap_or_default()
}

/// Each `write()` shows more of the document, but elements, scripts and style
/// sheets start only once, and in their order.
#[tokio::test]
async fn a_document_written_in_pieces_starts_once() {
    const FIRST: &str = "<script>
        window.calls = [];
        customElements.define('x-c', class extends HTMLElement {
            constructor() { super(); calls.push('made'); }
            connectedCallback() { calls.push('in'); }
            disconnectedCallback() { calls.push('out'); }
        });
    </script>";
    const WRITE: &str = "(async () => {
        const end = '</scr' + 'ipt>';
        document.open();
        document.write('<!doctype html><link rel=stylesheet href=/s.css><x-c></x-c>');
        document.write('<script src=/late.js defer>' + end + '<script src=/a.js>' + end);
        const seen = [];
        for (let i = 0; i < 10; i++) {
            document.write(`<p>${i}</p>`);
            seen.push(document.querySelectorAll('p').length);
        }
        document.write('<script>calls.push(`inline`)' + end);
        window.onload = () => calls.push('load');
        document.close();
        await new Promise((done) => setTimeout(done, 300));
        return [seen.at(-1), calls.join(' ')];
    })()";
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let server = common::serve(move |path| {
        log.lock().unwrap().push(path.to_owned());
        match path {
            "/a.js" => "calls.push('a')".into(),
            "/late.js" => "calls.push('late')".into(),
            "/s.css" => "p { color: red }".into(),
            _ => FIRST.into(),
        }
    });
    let (mut page, mut events) = open(&server).await;
    asked.lock().unwrap().clear();

    let answer = ask(&mut page, WRITE).await;
    assert_eq!(answer, json!([10, "made in a inline late load"]));
    let mut asked = std::mem::take(&mut *asked.lock().unwrap());
    asked.sort();
    assert_eq!(asked, ["/a.js", "/late.js", "/s.css"]);
    assert_eq!(progress(&mut events), ["opened", "parsed", "loaded"]);
}

/// What the client has heard of a document since it asked the last time.
fn progress(events: &mut UnboundedReceiver<CdpEventOut>) -> Vec<&'static str> {
    let events = std::iter::from_fn(|| events.try_recv().ok());
    let steps = events.filter_map(|event| match event {
        CdpEventOut::DocumentOpened { .. } => Some("opened"),
        CdpEventOut::DocumentParsed => Some("parsed"),
        CdpEventOut::DocumentContentUpdated { .. } => Some("loaded"),
        _ => None,
    });
    steps.collect()
}

/// The call that writes the document does not wait for its scripts, and the
/// client hears when those that count have run.
#[tokio::test]
async fn a_script_that_never_comes_holds_up_only_its_document() {
    const WRITE: &str = "document.open();
        document.write('<title>new</title><script src=/never.js></scr' + 'ipt><p>text</p>');
        document.close();
        [document.title, document.readyState]";
    const WRITE_ASYNC: &str = "document.open();
        document.write('<script async src=/never.js></scr' + 'ipt><p>text</p>');
        document.close();
        document.readyState";
    let server = common::serve(|path| {
        if path == "/never.js" {
            std::thread::sleep(Duration::from_secs(20));
        }
        String::new()
    });
    let (mut page, mut events) = open(&server).await;
    let started = Instant::now();
    let answer = ask(&mut page, WRITE).await;
    assert_eq!(answer, json!(["new", "loading"]));
    assert_eq!(progress(&mut events), ["opened"]);
    let answer = ask(&mut page, WRITE_ASYNC).await;
    assert_eq!(answer, json!("interactive"));
    assert_eq!(progress(&mut events), ["opened", "parsed"]);
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// A script of a document that arrives late leads to another page, and the tab
/// goes there without a word of the client.
#[tokio::test]
async fn a_late_script_leads_to_another_page() {
    const WRITE: &str = "document.open();
        document.write('<p>x</p><script src=/go.js></scr' + 'ipt>');
        document.close();";
    let server = common::serve(|path| match path {
        "/go.js" => {
            std::thread::sleep(Duration::from_millis(200));
            "location.href = '/next'".into()
        }
        _ => "<p>page</p>".into(),
    });
    let hosts = InstanceManager::new(1);
    let host = hosts.create_instance(CreateInstanceRequest::default());
    let host = host.await.unwrap().instance_id;
    let host = hosts.get_instance(&host).await.unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    let tab = host.get_tab(&tab.tab_id).unwrap();
    let limit = Some(Duration::from_secs(10));
    let page = tab.navigate_with_options(&server, 1, limit, None);
    page.await.unwrap();
    let (client, mut events) = unbounded_channel();
    tab.set_cdp_event_sink(Some(client)).unwrap();
    let write = CdpTabCmd::RuntimeEvaluate(EvaluateParams {
        expression: WRITE.into(),
        ..Default::default()
    });
    tab.cdp_call(write).await.unwrap();

    let next = format!("{server}/next");
    let arrives = async {
        while let Some(event) = events.recv().await {
            if matches!(&event, CdpEventOut::FrameNavigated { url, .. } if *url == next) {
                return true;
            }
        }
        false
    };
    let arrives = tokio::time::timeout(Duration::from_secs(5), arrives);
    assert_eq!(arrives.await, Ok(true));
}

/// The first element that does not belong there closes the head, also if a script
/// writes it.
#[tokio::test]
async fn what_a_script_in_the_head_writes_is_shown_in_the_body() {
    const DOCUMENT: &str = "<!doctype html><script>
        document.write('<meta name=a>');
        document.write('<h1>Written</h1>');
        document.write('<i>too</i>');
    </script><p>after</p>";
    const LOOK: &str = "JSON.stringify([document.head, document.body]
        .map((part) => [...part.children].map((e) => e.localName).join(' ')))";
    let server = common::serve(|_| DOCUMENT.into());
    let (mut page, _events) = open(&server).await;
    let as_in_chrome = r#"["script meta","h1 i p"]"#;
    assert_eq!(page.evaluate(LOOK).unwrap(), as_in_chrome);

    let write = format!(
        "document.open(); document.write({}); document.close();",
        json!(DOCUMENT)
    );
    ask(&mut page, &write).await;
    let wait = WaitForOptions {
        function: Some("document.readyState === 'complete'".into()),
        timeout_ms: Some(5_000),
        ..Default::default()
    };
    assert!(page.wait_for(&wait).await.unwrap().matched);
    assert_eq!(page.evaluate(LOOK).unwrap(), as_in_chrome);
}

fn find<'a>(node: &'a NodeDesc, name: &str) -> Option<&'a NodeDesc> {
    if node.local_name == name {
        return Some(node);
    }
    let children = node.children.iter().flatten();
    children.into_iter().find_map(|child| find(child, name))
}

/// Neither shadow trees nor the contents of templates are among the children. As
/// in Chrome a client hears of them at every depth.
#[tokio::test]
async fn shadow_roots_and_templates_are_described() {
    let server = common::serve(|_| {
        "<section><template shadowrootmode=open><b>shadow</b></template></section>
        <template><u>template</u></template>"
            .into()
    });
    let (mut page, _events) = open(&server).await;
    for pierce in [true, false] {
        let depth = Some(-1);
        let command = CdpTabCmd::DomGetDocument { depth, pierce };
        let document = match page.execute_cdp_cmd(command).await {
            Ok(CdpTabResponse::Node(document)) => document,
            other => panic!("{other:?}"),
        };
        let host = find(&document, "section").unwrap();
        let root = &host.shadow_roots.as_ref().unwrap()[0];
        assert_eq!(root.shadow_root_type.as_deref(), Some("open"));
        assert_eq!(root.child_node_count, Some(1));
        assert_eq!(find(root, "b").is_some(), pierce);

        let template = find(&document, "template").unwrap();
        assert_eq!(template.child_node_count, Some(0));
        let content = template.template_content.as_deref().unwrap();
        assert_eq!(content.node_name, "#document-fragment");
        assert_eq!(content.child_node_count, Some(1));
        assert!(find(content, "u").is_none() && find(&document, "u").is_none());
    }

    let body = EvaluateParams {
        expression: "document.body".into(),
        ..Default::default()
    };
    let body = evaluate(&mut page, body).await.unwrap();
    let command = CdpTabCmd::DomDescribeNode {
        node_id: None,
        backend_node_id: None,
        object_id: body.result.object_id,
        depth: Some(1),
        pierce: false,
    };
    let body = match page.execute_cdp_cmd(command).await {
        Ok(CdpTabResponse::Node(body)) => body,
        other => panic!("{other:?}"),
    };
    let host = find(&body, "section").unwrap();
    assert!(host.children.is_none() && host.shadow_roots.is_some());
    let template = find(&body, "template").unwrap();
    assert!(template.template_content.is_some());
}

/// A page that is used again has other elements under the same numbers.
#[tokio::test]
async fn handles_and_worlds_end_with_their_document() {
    let server = common::serve(|path| match path {
        "/next" => "<p>next</p>".into(),
        _ => "<div>first</div>".into(),
    });
    let (mut page, _events) = open(&server).await;
    let element = EvaluateParams {
        expression: "document.body.firstChild".into(),
        ..Default::default()
    };
    let element = evaluate(&mut page, element).await.unwrap();
    let text = CallFunctionOnParams {
        function_declaration: "function() { return this.textContent; }".into(),
        object_id: element.result.object_id,
        return_by_value: true,
        ..Default::default()
    };
    let text = CdpTabCmd::RuntimeCallFunctionOn(text);
    let answer = page.execute_cdp_cmd(text.clone()).await;
    assert!(
        matches!(&answer, Ok(CdpTabResponse::Evaluate(a)) if a.result.value == Some(json!("first"))),
        "{answer:?}"
    );
    let world = CdpTabCmd::CreateIsolatedWorld {
        frame_id: None,
        world_name: Some("world".into()),
        grant_universal_access: false,
    };
    let world = match page.execute_cdp_cmd(world).await {
        Ok(CdpTabResponse::IsolatedWorld {
            execution_context_id,
            ..
        }) => execution_context_id,
        other => panic!("{other:?}"),
    };
    let in_world = EvaluateParams {
        expression: "1".into(),
        context_id: Some(world),
        ..Default::default()
    };
    evaluate(&mut page, in_world.clone()).await.unwrap();

    page.navigate_warm(&format!("{server}/next")).await.unwrap();
    assert!(page.execute_cdp_cmd(text).await.is_err());
    assert!(evaluate(&mut page, in_world).await.is_err());
    let now = ask(&mut page, "document.body.textContent").await;
    assert_eq!(now, json!("next"));
}
