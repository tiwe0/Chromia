//! Offline integration & unit tests for Layer 1 (`chromia::cdp` + `TabHandle`
//! CDP integration): native V8 Runtime, Isolated Worlds, zero-footprint stealth,
//! re-entrant `awaitPromise` + `Runtime.addBinding`, Playwright `setContent`
//! console+document hooks, DOM/Geometry/AXTree, instant Input, and link-click
//! navigation.

use std::time::Duration;

use base64::Engine as _;
use chromia::Page;
use chromia::cdp::{
    CallArgument, CallFunctionOnParams, CdpEventOut, CdpTabCmd, CdpTabResponse, EvaluateParams,
    EvaluateResult, GetPropertiesParams, KeyEventParams, MouseEventParams, ViewportOverride,
};
use chromia::host::manager::{CreateInstanceRequest, InstanceManager, NavigateOptions, TabHandle};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const FIXTURE_HTML: &str = r#"<!doctype html>
<html>
<head>
  <title>CDP Fixture</title>
  <style>
    body { margin: 0; padding: 0; }
    #btn { position: absolute; left: 20px; top: 20px; width: 120px; height: 40px; padding: 4px; border: 2px solid black; }
    #inp { position: absolute; left: 20px; top: 80px; width: 200px; height: 30px; }
    #chk { position: absolute; left: 20px; top: 130px; width: 20px; height: 20px; }
    #lnk { position: absolute; left: 20px; top: 170px; width: 100px; height: 30px; display: block; }
    #hidden { display: none; }
    #tall { position: absolute; left: 0; top: 240px; width: 100px; height: 2000px; }
  </style>
</head>
<body>
  <h1 id="heading">Hello CDP</h1>
  <label for="inp">Username</label>
  <input id="inp" type="text" value="old" />
  <button id="btn" onclick="document.getElementById('out').textContent='clicked:' + document.getElementById('inp').value">Go</button>
  <input id="chk" type="checkbox" />
  <input id="fileup" type="file" />
  <div id="out">init</div>
  <div id="hidden">secret</div>
  <a id="lnk" href="/next">Next</a>
  <iframe id="sub" name="subframe" srcdoc="<p>inside</p>"></iframe>
  <div id="tall">spacer</div>
</body>
</html>"#;

macro_rules! expect_resp {
    ($expr:expr, $pat:pat => $out:expr) => {
        match $expr.await.unwrap() {
            $pat => $out,
            other => panic!("unexpected CDP response: {other:?}"),
        }
    };
}

async fn spawn_local_http_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = if path == "/next" {
                    "<!doctype html><html><head><title>Next Page</title></head><body><h1 id='h'>Arrived</h1></body></html>"
                } else {
                    FIXTURE_HTML
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (base_url, handle)
}

fn eval_params(expr: &str, ctx: Option<i64>, by_val: bool) -> EvaluateParams {
    EvaluateParams {
        expression: expr.into(),
        context_id: ctx,
        return_by_value: by_val,
        ..Default::default()
    }
}

fn key_cmd(event_type: &str, key: Option<&str>, text: Option<&str>) -> CdpTabCmd {
    CdpTabCmd::InputDispatchKeyEvent(KeyEventParams {
        event_type: event_type.into(),
        key: key.map(str::to_string),
        text: text.map(str::to_string),
        ..Default::default()
    })
}

async fn eval_page(page: &mut Page, params: EvaluateParams) -> EvaluateResult {
    expect_resp!(page.execute_cdp_cmd(CdpTabCmd::RuntimeEvaluate(params)), CdpTabResponse::Evaluate(ev) => ev)
}

async fn eval_tab(tab: &TabHandle, params: EvaluateParams) -> EvaluateResult {
    expect_resp!(tab.cdp_call(CdpTabCmd::RuntimeEvaluate(params)), CdpTabResponse::Evaluate(ev) => ev)
}

fn bind_cmd(name: &str, ctx_id: Option<i64>, ctx_name: Option<&str>) -> CdpTabCmd {
    CdpTabCmd::RuntimeAddBinding {
        name: name.into(),
        execution_context_id: ctx_id,
        execution_context_name: ctx_name.map(str::to_string),
    }
}

fn world_cmd(name: &str) -> CdpTabCmd {
    CdpTabCmd::CreateIsolatedWorld {
        frame_id: Some("main".into()),
        world_name: Some(name.into()),
        grant_universal_access: true,
    }
}

fn desc_cmd(node_id: Option<i64>, object_id: Option<String>, depth: i64) -> CdpTabCmd {
    CdpTabCmd::DomDescribeNode {
        node_id,
        backend_node_id: None,
        object_id,
        depth: Some(depth),
        pierce: false,
    }
}

fn quads_cmd(node_id: i64) -> CdpTabCmd {
    CdpTabCmd::DomGetContentQuads {
        node_id: Some(node_id),
        backend_node_id: None,
        object_id: None,
    }
}

fn props_cmd(oid: String) -> CdpTabCmd {
    CdpTabCmd::RuntimeGetProperties(GetPropertiesParams {
        object_id: oid,
        own_properties: true,
        accessor_properties_only: false,
    })
}

fn ax_q_cmd(name: &str, role: &str) -> CdpTabCmd {
    CdpTabCmd::AxQueryTree {
        node_id: None,
        backend_node_id: None,
        object_id: None,
        accessible_name: Some(name.into()),
        role: Some(role.into()),
    }
}

async fn create_world(page: &mut Page, name: &str) -> (i64, bool) {
    expect_resp!(
        page.execute_cdp_cmd(world_cmd(name)),
        CdpTabResponse::IsolatedWorld { execution_context_id, created, .. } => (execution_context_id, created)
    )
}

async fn qs(page: &mut Page, root: i64, sel: &str) -> i64 {
    expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::DomQuerySelector { node_id: root, selector: sel.into() }),
        CdpTabResponse::NodeId { node_id } => node_id
    )
}

async fn quad_center(page: &mut Page, node_id: i64) -> (f64, f64) {
    let quads = expect_resp!(page.execute_cdp_cmd(quads_cmd(node_id)), CdpTabResponse::ContentQuads { quads } => quads);
    let q = quads[0];
    ((q[0] + q[2]) * 0.5, (q[1] + q[5]) * 0.5)
}

fn mouse_cmd(event_type: &str, x: f64, y: f64, button: Option<&str>) -> CdpTabCmd {
    CdpTabCmd::InputDispatchMouseEvent(MouseEventParams {
        event_type: event_type.into(),
        x,
        y,
        button: button.map(str::to_string),
        click_count: button.map(|_| 1),
        ..Default::default()
    })
}

async fn run_p(page: &mut Page, cmd: CdpTabCmd) {
    page.execute_cdp_cmd(cmd).await.unwrap();
}

async fn run_t(tab: &TabHandle, cmd: CdpTabCmd) {
    tab.cdp_call(cmd).await.unwrap();
}

async fn click_at(page: &mut Page, x: f64, y: f64) {
    for ev_type in ["mouseMoved", "mousePressed", "mouseReleased"] {
        run_p(page, mouse_cmd(ev_type, x, y, Some("left"))).await;
    }
}

#[tokio::test]
async fn cdp_runtime_serialization_call_function_properties_and_release() {
    let mut page = Page::from_html(FIXTURE_HTML, None).await.unwrap();
    page.init_cdp_default_context(1);

    for (expr, ty, unser) in [
        ("undefined", "undefined", None),
        ("NaN", "number", Some("NaN")),
        ("Infinity", "number", Some("Infinity")),
        ("-Infinity", "number", Some("-Infinity")),
        ("-0", "number", Some("-0")),
        ("42n", "bigint", Some("42n")),
    ] {
        let ev = eval_page(&mut page, eval_params(expr, None, true)).await;
        assert_eq!(ev.result.r#type, ty, "expr={expr}");
        assert_eq!(ev.result.unserializable_value.as_deref(), unser);
        assert!(ev.exception_details.is_none());
    }

    let arr_ev = eval_page(
        &mut page,
        EvaluateParams {
            expression: "[1, 2, 3]".into(),
            object_group: Some("grp1".into()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(arr_ev.result.subtype.as_deref(), Some("array"));
    let arr_oid = arr_ev.result.object_id.clone().expect("objectId");

    // Trailing `;` on functionDeclaration + >i64 BigInt literal unserializableValue.
    let call_ev = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::RuntimeCallFunctionOn(CallFunctionOnParams {
            function_declaration: "function(d, n, b) { return this.length + d + (Number.isNaN(n) ? 10 : 0) + (b === 90071992547409931234567890n ? 1 : 0); };".into(),
            object_id: Some(arr_oid.clone()),
            arguments: vec![
                CallArgument { value: Some(json!(5)), ..Default::default() },
                CallArgument { unserializable_value: Some("NaN".into()), ..Default::default() },
                CallArgument { unserializable_value: Some("90071992547409931234567890n".into()), ..Default::default() },
            ],
            return_by_value: true,
            ..Default::default()
        })),
        CdpTabResponse::Evaluate(ev) => ev
    );
    assert_eq!(call_ev.result.value, Some(json!(19)));

    // Reject script injection inside BigInt unserializableValue.
    let bad_arg = CallArgument {
        unserializable_value: Some("1\");window.__pwn=1;(\"n".into()),
        ..Default::default()
    };
    let bad_call = CdpTabCmd::RuntimeCallFunctionOn(CallFunctionOnParams {
        function_declaration: "function(x) { return x; }".into(),
        object_id: Some(arr_oid.clone()),
        arguments: vec![bad_arg],
        ..Default::default()
    });
    assert!(page.execute_cdp_cmd(bad_call).await.is_err());
    assert_eq!(page.evaluate("typeof window.__pwn").unwrap(), "undefined");

    let props = expect_resp!(page.execute_cdp_cmd(props_cmd(arr_oid.clone())), CdpTabResponse::Properties(p) => p);
    assert!(props.result.iter().any(|p| p.name == "0"));
    assert!(props.result.iter().any(|p| p.name == "length"));

    run_p(
        &mut page,
        CdpTabCmd::RuntimeReleaseObjectGroup {
            object_group: "grp1".into(),
        },
    )
    .await;
    assert!(page.execute_cdp_cmd(props_cmd(arr_oid)).await.is_err());

    let async_ev = eval_page(
        &mut page,
        EvaluateParams {
            expression: "new Promise(r => setTimeout(() => r({ ok: 99 }), 25))".into(),
            await_promise: true,
            return_by_value: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(async_ev.result.value, Some(json!({ "ok": 99 })));

    let err_ev = eval_page(
        &mut page,
        eval_params("throw new Error('cdp-boom')", None, false),
    )
    .await;
    let exc_desc = err_ev
        .exception_details
        .expect("exceptionDetails")
        .exception
        .and_then(|e| e.description)
        .unwrap_or_default();
    assert!(exc_desc.contains("cdp-boom"), "unexpected exc: {exc_desc}");
}

#[tokio::test]
async fn cdp_isolated_world_zero_footprint_and_bindings() {
    let mut page = Page::from_html(FIXTURE_HTML, None).await.unwrap();
    page.init_cdp_default_context(1);
    let (tx, mut rx) = mpsc::unbounded_channel();
    page.set_cdp_event_sink(Some(tx));

    let before_keys = page
        .evaluate("JSON.stringify(Object.getOwnPropertyNames(window).sort())")
        .unwrap();

    let (iso_id, created) = create_world(&mut page, "__playwright_utility_world__").await;
    assert!(created && iso_id > 1);
    let (iso_id_2, created_2) = create_world(&mut page, "__playwright_utility_world__").await;
    assert_eq!((iso_id, created_2), (iso_id_2, false));

    let iso_expr = r#"(() => {
        globalThis.__pwSecret = 12345;
        window.__pwOther = 'hidden';
        window.top.__pwTop = 'iso-only';
        const btn = document.querySelector('#btn');
        const mo = new MutationObserver(() => {});
        mo.disconnect();
        return {
            secret: globalThis.__pwSecret,
            selfSame: window === globalThis && self === globalThis && window === window.top && window === window.parent && window === window.frames,
            isEl: btn instanceof Element,
            cs: getComputedStyle(btn).position
        };
    })()"#;
    let ev = eval_page(&mut page, eval_params(iso_expr, Some(iso_id), true)).await;
    assert!(
        ev.exception_details.is_none(),
        "isolated eval threw: {ev:?}"
    );
    assert_eq!(
        ev.result.value,
        Some(json!({ "secret": 12345, "selfSame": true, "isEl": true, "cs": "absolute" }))
    );

    assert_eq!(
        page.evaluate("typeof window.__pwSecret").unwrap(),
        "undefined"
    );
    assert_eq!(page.evaluate("typeof window.__pwTop").unwrap(), "undefined");

    run_p(&mut page, bind_cmd("__pwBinding", Some(iso_id), None)).await;
    assert_eq!(
        page.evaluate("typeof window.__pwBinding").unwrap(),
        "undefined"
    );

    let _ = eval_page(
        &mut page,
        eval_params("__pwBinding('hello-from-world')", Some(iso_id), false),
    )
    .await;
    match rx.try_recv().expect("BindingCalled event") {
        CdpEventOut::BindingCalled {
            name,
            payload,
            execution_context_id,
        } => {
            assert_eq!(
                (name.as_str(), payload.as_str(), execution_context_id),
                ("__pwBinding", "hello-from-world", iso_id)
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let after_keys = page
        .evaluate("JSON.stringify(Object.getOwnPropertyNames(window).sort())")
        .unwrap();
    assert_eq!(before_keys, after_keys, "main window leaked properties");

    // Playwright `page.setContent`: document.open + console.debug + document.write + document.close.
    let set_content_expr = r#"(() => {
        document.open();
        console.debug('--playwright--set--content--test-guid--');
        document.write('<!doctype html><html><head><title>Inline Title</title></head><body><h1 id="inline">Inline</h1></body></html>');
        document.close();
    })()"#;
    let _ = eval_page(
        &mut page,
        eval_params(set_content_expr, Some(iso_id), false),
    )
    .await;

    let (mut saw_console, mut saw_doc_updated) = (false, false);
    while let Ok(evt) = rx.try_recv() {
        match evt {
            CdpEventOut::ConsoleApiCalled {
                kind,
                args,
                execution_context_id,
                timestamp,
            } if kind == "debug"
                && execution_context_id == iso_id
                && timestamp > 0.0
                && args
                    .first()
                    .and_then(|a| a.value.as_ref())
                    .and_then(|v| v.as_str())
                    == Some("--playwright--set--content--test-guid--") =>
            {
                saw_console = true;
            }
            CdpEventOut::DocumentContentUpdated { title, .. } => {
                assert_eq!(title, "Inline Title");
                saw_doc_updated = true;
            }
            _ => {}
        }
    }
    assert!(saw_console && saw_doc_updated);
    assert_eq!(page.text_of("#inline").as_deref(), Some("Inline"));
    assert!(page.text_of("#heading").is_none());
}

#[tokio::test]
async fn cdp_dom_geometry_axtree_input_and_files() {
    let mut page = Page::from_html(FIXTURE_HTML, None).await.unwrap();
    page.init_cdp_default_context(1);

    let doc = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::DomGetDocument { depth: Some(2), pierce: false }),
        CdpTabResponse::Node(n) => n
    );
    assert_eq!((doc.node_id, doc.node_type), (1, 9));

    // P0 regression: `documentElement` (`<html>`) carries `frameId == "main"`.
    let html_id = qs(&mut page, doc.node_id, "html").await;
    let html_desc = expect_resp!(page.execute_cdp_cmd(desc_cmd(Some(html_id), None, 0)), CdpTabResponse::Node(n) => n);
    assert_eq!(html_desc.frame_id.as_deref(), Some("main"));

    let btn_id = qs(&mut page, doc.node_id, "#btn").await;
    let btn_ro = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::DomResolveNode {
            node_id: Some(btn_id),
            backend_node_id: None,
            object_group: None,
            execution_context_id: None,
        }),
        CdpTabResponse::RemoteObject(r) => r
    );
    let btn_oid = btn_ro.object_id.expect("btn objectId");
    let req_id = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::DomRequestNode { object_id: btn_oid.clone() }),
        CdpTabResponse::NodeId { node_id } => node_id
    );
    assert_eq!(req_id, btn_id);
    let btn_desc = expect_resp!(page.execute_cdp_cmd(desc_cmd(None, Some(btn_oid), 1)), CdpTabResponse::Node(n) => n);
    assert_eq!(btn_desc.local_name, "button");
    let outer_html = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::DomGetOuterHtml {
            node_id: Some(btn_id),
            backend_node_id: None,
            object_id: None,
        }),
        CdpTabResponse::OuterHtml { outer_html } => outer_html
    );
    assert!(outer_html.contains("id=\"btn\""));
    let attributes = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::DomGetAttributes { node_id: btn_id }),
        CdpTabResponse::Attributes { attributes } => attributes
    );
    assert!(attributes.windows(2).any(|w| w == ["id", "btn"]));

    let ft = expect_resp!(page.execute_cdp_cmd(CdpTabCmd::GetFrameTree), CdpTabResponse::FrameTree(f) => f);
    assert_eq!((ft.frame.id.as_str(), ft.child_frames.len()), ("main", 1));
    let owner_bid = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::DomGetFrameOwner { frame_id: ft.child_frames[0].frame.id.clone() }),
        CdpTabResponse::FrameOwner { backend_node_id, .. } => backend_node_id
    );
    assert!(owner_bid > 1);

    let (btn_cx, btn_cy) = quad_center(&mut page, btn_id).await;
    assert!((btn_cx - 86.0).abs() < 2.0 && (btn_cy - 46.0).abs() < 2.0);
    // P0 regression: `document.elementFromPoint` & `elementsFromPoint` use real
    // Taffy layout + CSS 2.1 stacking contexts (honoring pointer-events & visibility).
    let hit_js = format!(
        "(()=>{{const e1=document.elementFromPoint({btn_cx},{btn_cy})?.id;const l=document.elementsFromPoint({btn_cx},{btn_cy}).map(n=>n.id||n.tagName);const ov=document.createElement('div');ov.id='ov';ov.style.cssText='position:fixed;left:0;top:0;width:300px;height:200px;z-index:50;pointer-events:none';document.body.appendChild(ov);const pe=document.elementFromPoint({btn_cx},{btn_cy})?.id;ov.style.pointerEvents='auto';ov.style.visibility='hidden';const vis=document.elementFromPoint({btn_cx},{btn_cy})?.id;ov.style.visibility='visible';const hit=document.elementFromPoint({btn_cx},{btn_cy})?.id;const b=document.createElement('button');b.id='modal-btn';b.style.cssText='width:150px;height:100px';ov.appendChild(b);const mb=document.elementFromPoint({btn_cx},{btn_cy})?.id;ov.remove();return JSON.stringify({{e1,first:l[0],last:l[l.length-1],pe,vis,hit,mb,oob:document.elementFromPoint(-1,-1)===null,oobLen:document.elementsFromPoint(99999,99999).length}});}})()"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&page.evaluate(&hit_js).unwrap()).unwrap(),
        json!({"e1":"btn","first":"btn","last":"HTML","pe":"btn","vis":"btn","hit":"ov","mb":"modal-btn","oob":true,"oobLen":0})
    );
    let bm = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::DomGetBoxModel { node_id: Some(btn_id), backend_node_id: None, object_id: None }),
        CdpTabResponse::BoxModel(b) => b
    );
    assert_eq!((bm.width, bm.height), (132, 52));

    let hidden_id = qs(&mut page, doc.node_id, "#hidden").await;
    assert!(page.execute_cdp_cmd(quads_cmd(hidden_id)).await.is_err());

    // P2 regression: stray `mouseReleased` without prior press fires NO phantom click.
    run_p(
        &mut page,
        mouse_cmd("mouseReleased", btn_cx, btn_cy, Some("left")),
    )
    .await;
    assert_eq!(page.text_of("#out").as_deref(), Some("init"));

    let inp_id = qs(&mut page, doc.node_id, "#inp").await;
    let (inp_cx, inp_cy) = quad_center(&mut page, inp_id).await;
    click_at(&mut page, inp_cx, inp_cy).await;

    for cmd in [
        CdpTabCmd::InputDispatchKeyEvent(KeyEventParams {
            event_type: "rawKeyDown".into(),
            key: Some("a".into()),
            commands: vec!["selectAll".into()],
            ..Default::default()
        }),
        CdpTabCmd::InputInsertText {
            text: "Chromix".into(),
        },
        key_cmd("rawKeyDown", Some("Backspace"), None),
        key_cmd("keyDown", Some("a"), Some("a")),
    ] {
        run_p(&mut page, cmd).await;
    }

    // P1 regression: Enter `rawKeyDown` + `char("\r")` dispatches `keypress` once,
    // and `keypress` `preventDefault()` blocks text insertion.
    page.evaluate("window.__kp=0; document.getElementById('inp').addEventListener('keypress', e => { window.__kp++; if (e.key==='z') e.preventDefault(); });").unwrap();
    for cmd in [
        key_cmd("rawKeyDown", Some("Enter"), None),
        key_cmd("char", None, Some("\r")),
        key_cmd("char", Some("z"), Some("z")),
    ] {
        run_p(&mut page, cmd).await;
    }
    assert_eq!(page.evaluate("String(window.__kp)").unwrap(), "2");

    click_at(&mut page, btn_cx, btn_cy).await;
    assert_eq!(page.text_of("#out").as_deref(), Some("clicked:Chromia"));

    // P2 regression: AXTree reflects live `.value` ("Chromia"), not stale HTML attr ("old").
    let inputs = expect_resp!(page.execute_cdp_cmd(ax_q_cmd("Username", "textbox")), CdpTabResponse::AxNodes { nodes } => nodes);
    assert_eq!(
        inputs[0]
            .value
            .as_ref()
            .and_then(|v| v.value.as_ref())
            .and_then(|v| v.as_str()),
        Some("Chromia")
    );

    let chk_id = qs(&mut page, doc.node_id, "#chk").await;
    let (chk_cx, chk_cy) = quad_center(&mut page, chk_id).await;
    click_at(&mut page, chk_cx, chk_cy).await;
    assert_eq!(
        page.evaluate("String(document.getElementById('chk').checked)")
            .unwrap(),
        "true"
    );

    run_p(
        &mut page,
        CdpTabCmd::InputDispatchMouseEvent(MouseEventParams {
            event_type: "mouseWheel".into(),
            x: 50.0,
            y: 50.0,
            delta_y: 120.0,
            ..Default::default()
        }),
    )
    .await;
    let lm = expect_resp!(page.execute_cdp_cmd(CdpTabCmd::GetLayoutMetrics), CdpTabResponse::LayoutMetrics(m) => m);
    assert!(lm.css_layout_viewport.page_y >= 119.0);

    let btns = expect_resp!(page.execute_cdp_cmd(ax_q_cmd("Go", "button")), CdpTabResponse::AxNodes { nodes } => nodes);
    assert_eq!(btns.len(), 1);

    let data_base64 = expect_resp!(
        page.execute_cdp_cmd(CdpTabCmd::CaptureScreenshot { format: Some("png".into()), quality: None }),
        CdpTabResponse::Screenshot { data_base64 } => data_base64
    );
    let png = base64::engine::general_purpose::STANDARD
        .decode(data_base64.as_bytes())
        .unwrap();
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

    let tmp_path = std::env::temp_dir().join("chromia_cdp_upload_test.txt");
    std::fs::write(&tmp_path, b"hello-upload").unwrap();
    let file_id = qs(&mut page, doc.node_id, "#fileup").await;
    run_p(
        &mut page,
        CdpTabCmd::DomSetFileInputFiles {
            files: vec![tmp_path.to_string_lossy().into_owned()],
            node_id: Some(file_id),
            backend_node_id: None,
            object_id: None,
        },
    )
    .await;
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(
        page.evaluate("document.getElementById('fileup').files[0].name")
            .unwrap(),
        "chromia_cdp_upload_test.txt"
    );
}

#[tokio::test]
async fn cdp_tab_handle_reentrant_binding_init_scripts_viewport_and_link_nav() {
    let (base_url, srv) = spawn_local_http_server().await;
    let mgr = InstanceManager::new(2);
    let info = mgr
        .create_instance(CreateInstanceRequest::default())
        .await
        .unwrap();
    let inst = mgr.get_instance(&info.instance_id).await.unwrap();
    let tab = inst.get_tab(&info.active_tab_id.unwrap()).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    tab.set_cdp_event_sink(Some(ev_tx)).unwrap();

    for cmd in [
        CdpTabCmd::SetDeviceMetricsOverride(ViewportOverride {
            width: 1024,
            height: 600,
            device_scale_factor: 2.0,
            mobile: false,
        }),
        CdpTabCmd::AddScriptToEvaluateOnNewDocument {
            source: "window.__initRan = 'yes';".into(),
            world_name: None,
        },
        CdpTabCmd::AddScriptToEvaluateOnNewDocument {
            source: "globalThis.__isoInit = 77;".into(),
            world_name: Some("pw_util".into()),
        },
        bind_cmd("__hostCompute", None, None),
    ] {
        run_t(&tab, cmd).await;
    }

    tab.navigate_with_options(&base_url, NavigateOptions::default())
        .await
        .unwrap();
    assert_eq!(tab.evaluate("window.__initRan").await.unwrap(), "yes");
    let vp_expr = "`${window.innerWidth}x${window.innerHeight}`";
    assert_eq!(tab.evaluate(vp_expr).await.unwrap(), "1024x600");

    // P2 regression: ClearDeviceMetricsOverride restores live viewport on Page.
    run_t(&tab, CdpTabCmd::ClearDeviceMetricsOverride).await;
    assert_ne!(tab.evaluate(vp_expr).await.unwrap(), "1024x600");

    // P1 regression: empty binding rejected; binding targeting an uncreated world
    // does NOT create a phantom world and attaches when CreateIsolatedWorld runs.
    assert!(tab.cdp_call(bind_cmd("  ", None, None)).await.is_err());
    run_t(&tab, bind_cmd("__lateBind", None, Some("late_world"))).await;
    let ctxs = expect_resp!(tab.cdp_call(CdpTabCmd::GetExecutionContexts), CdpTabResponse::ExecutionContexts(c) => c);
    assert!(!ctxs.iter().any(|c| c.name == "late_world"));
    let (late_id, late_created) = expect_resp!(
        tab.cdp_call(world_cmd("late_world")),
        CdpTabResponse::IsolatedWorld { execution_context_id, created, .. } => (execution_context_id, created)
    );
    assert!(late_created);
    assert_eq!(
        eval_tab(&tab, eval_params("typeof __lateBind", Some(late_id), true))
            .await
            .result
            .value,
        Some(json!("function"))
    );

    let util_ctx = ctxs
        .iter()
        .find(|c| c.name == "pw_util")
        .expect("pw_util world auto-created");
    let iso_val = eval_tab(
        &tab,
        eval_params("globalThis.__isoInit", Some(util_ctx.id), true),
    )
    .await;
    assert!(iso_val.exception_details.is_none());
    assert_eq!(iso_val.result.value, Some(json!(77)));

    // Re-entrant `awaitPromise: true` + `Runtime.addBinding` (Playwright `exposeFunction`).
    let tab_for_req1 = tab.clone();
    let req1 = tokio::spawn(async move {
        tab_for_req1
            .cdp_call(CdpTabCmd::RuntimeEvaluate(EvaluateParams {
                expression: "new Promise(r => { window.__resolveFromHost = r; window.__hostCompute('19,23'); })".into(),
                await_promise: true,
                return_by_value: true,
                timeout_ms: Some(5_000),
                ..Default::default()
            }))
            .await
    });

    let binding_payload = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(CdpEventOut::BindingCalled { name, payload, .. }) = ev_rx.recv().await
                && name == "__hostCompute"
            {
                return payload;
            }
        }
    })
    .await
    .expect("timed out waiting for BindingCalled");
    assert_eq!(binding_payload, "19,23");

    let _ = eval_tab(
        &tab,
        eval_params("window.__resolveFromHost(42)", None, false),
    )
    .await;
    let CdpTabResponse::Evaluate(req1_res) = req1.await.unwrap().unwrap() else {
        panic!("expected Evaluate");
    };
    assert_eq!(req1_res.result.value, Some(json!(42)));

    // Click `<a id="lnk" href="/next">` -> FrameStartedLoading + FrameNavigated + init scripts!
    let doc = expect_resp!(
        tab.cdp_call(CdpTabCmd::DomGetDocument { depth: Some(1), pierce: false }),
        CdpTabResponse::Node(n) => n
    );
    let lnk_id = expect_resp!(
        tab.cdp_call(CdpTabCmd::DomQuerySelector { node_id: doc.node_id, selector: "#lnk".into() }),
        CdpTabResponse::NodeId { node_id } => node_id
    );
    let lnk_q = expect_resp!(tab.cdp_call(quads_cmd(lnk_id)), CdpTabResponse::ContentQuads { quads } => quads);
    let (lx, ly) = (
        (lnk_q[0][0] + lnk_q[0][2]) * 0.5,
        (lnk_q[0][1] + lnk_q[0][5]) * 0.5,
    );
    for ev_type in ["mousePressed", "mouseReleased"] {
        run_t(&tab, mouse_cmd(ev_type, lx, ly, Some("left"))).await;
    }

    let (mut saw_started, mut saw_navigated) = (false, false);
    while let Ok(evt) = ev_rx.try_recv() {
        match evt {
            CdpEventOut::FrameStartedLoading { url } if url.ends_with("/next") => {
                saw_started = true
            }
            CdpEventOut::FrameNavigated {
                url,
                title,
                contexts,
            } if url.ends_with("/next") && title == "Next Page" => {
                assert!(contexts.iter().any(|c| c.is_default));
                assert!(contexts.iter().any(|c| c.name == "pw_util"));
                saw_navigated = true;
            }
            _ => {}
        }
    }
    assert!(saw_started && saw_navigated);
    assert_eq!(
        tab.evaluate("document.getElementById('h').textContent")
            .await
            .unwrap(),
        "Arrived"
    );
    assert_eq!(tab.evaluate("window.__initRan").await.unwrap(), "yes");

    // Page.setDocumentContent replaces document and preserves init scripts.
    let (title, contexts) = expect_resp!(
        tab.cdp_call(CdpTabCmd::SetDocumentContent {
            html: "<!doctype html><html><head><title>SetDoc</title></head><body><p id='p'>Replaced</p></body></html>".into(),
        }),
        CdpTabResponse::PageLoaded { title, contexts, .. } => (title, contexts)
    );
    assert_eq!(title, "SetDoc");
    assert!(contexts.iter().any(|c| c.is_default));
    assert_eq!(
        tab.evaluate("document.getElementById('p').textContent")
            .await
            .unwrap(),
        "Replaced"
    );
    assert_eq!(tab.evaluate("window.__initRan").await.unwrap(), "yes");

    mgr.destroy_all(false).await;
    srv.abort();
}
