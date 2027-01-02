//! The JavaScript object of a node, with everything that scripts hang on it,
//! lives as long as the node can be reached.

use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;

fn runtime(body: &str) -> BrowserJsRuntime {
    let html = format!("<!doctype html><html><body>{body}</body></html>");
    BrowserJsRuntime::new(chromia::html_parser::parse_html(&html))
}

fn run(rt: &mut BrowserJsRuntime, script: &str) -> String {
    let script = format!("(() => {{ {script} }})()");
    rt.execute_script(&script, None)
        .unwrap_or_else(|error| panic!("{error}\n{script}"))
}

/// Live objects of the engine, after V8 threw away all it could.
fn live(rt: &mut BrowserJsRuntime) -> usize {
    // What a tree refers to goes in the collection after the one that finds
    // the tree.
    for _ in 0..4 {
        rt.collect_garbage();
    }
    let context = rt.inner().main_context();
    v8::scope_with_context!(scope, rt.inner().v8_isolate(), context);
    WebIdlStore::live_count(scope)
}

#[tokio::test]
async fn elements_of_the_page_keep_what_scripts_attach() {
    let mut rt =
        runtime("<div id=a><p>text</p></div><template><b></b></template><iframe></iframe>");
    run(
        &mut rt,
        r#"
        const a = document.getElementById('a');
        a.note = 'kept';
        a.firstChild.firstChild.note = 'on text';
        window.weak = new WeakMap([[a.firstChild, 'by weak map']]);
        a.attachShadow({ mode: 'open' }).innerHTML = '<i></i>';
        a.shadowRoot.firstChild.note = 'in shadow';
        document.querySelector('template').content.firstChild.note = 'in template';
        document.querySelector('iframe').contentDocument.body.note = 'in frame';
        customElements.define('x-counter', class extends HTMLElement {
            #count = 0;
            next() { return ++this.#count; }
        });
        document.body.append(document.createElement('x-counter'));
        document.querySelector('x-counter').next();
        "#,
    );
    for _ in 0..3 {
        live(&mut rt);
    }
    let seen = run(
        &mut rt,
        r#"
        const a = document.getElementById('a');
        const text = a.firstChild.firstChild;
        const counter = document.querySelector('x-counter');
        return [
            a.note, text.note, window.weak.get(a.firstChild), a.shadowRoot.firstChild.note,
            document.querySelector('template').content.firstChild.note,
            document.querySelector('iframe').contentDocument.body.note,
            counter.next(), counter instanceof customElements.get('x-counter'),
        ].join();
        "#,
    );
    assert_eq!(
        seen,
        "kept,on text,by weak map,in shadow,in template,in frame,2,true"
    );
}

#[tokio::test]
async fn any_node_of_a_tree_keeps_all_others() {
    let mut rt = runtime("<ul id=list><li>1</li><li>2</li></ul>");
    // From the top, from the bottom, and a whole document.
    run(
        &mut rt,
        r#"
        const card = document.createElement('div');
        card.innerHTML = '<p><b></b></p>';
        card.querySelector('b').note = 'below';
        window.card = card;

        const list = document.getElementById('list');
        list.note = 'above';
        list.remove();
        window.item = list.lastChild;

        window.other = new DOMParser().parseFromString('<p></p>', 'text/html');
        window.other.querySelector('p').note = 'elsewhere';
        "#,
    );
    live(&mut rt);
    let seen = "return [card.querySelector('b').note, item.parentNode.note, \
                other.querySelector('p').note].join()";
    assert_eq!(run(&mut rt, seen), "below,above,elsewhere");

    // Trees come apart and are put together.
    run(
        &mut rt,
        r#"
        const b = card.querySelector('b');
        document.body.append(b);
        card.append(item.parentNode);
        window.item = null;
        "#,
    );
    live(&mut rt);
    let seen = "return [document.querySelector('b').note, card.querySelector('ul').note].join()";
    assert_eq!(run(&mut rt, seen), "below,above");
}

#[tokio::test]
async fn lost_trees_are_collected() {
    let mut rt = runtime("<main></main>");
    let before = live(&mut rt);
    run(
        &mut rt,
        r#"
        const main = document.querySelector('main');
        for (let i = 0; i < 200; i++) {
            const row = document.createElement('div');
            row.innerHTML = '<p><b></b></p>';
            const b = row.querySelector('b');
            b.row = row;
            row.b = b;
            if (i % 2) main.append(row);
        }
        "#,
    );
    let during = live(&mut rt);
    assert!(during >= before + 200, "{before} before, {during} during");

    run(&mut rt, "document.querySelector('main').replaceChildren()");
    let after = live(&mut rt);
    assert!(after <= before + 5, "{before} before, {after} after");
}
