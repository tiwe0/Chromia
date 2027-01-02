//! Layout after changes of a page, which mostly reuses boxes of the last layout.

use chromia::Page;

const PAGE: &str = r#"<!doctype html><style>
    body, p { margin: 0 } p { height: 10px } .wide { padding: 3px 0 }
    b { display: none } b.shown { display: block; height: 5px }
    </style><section><div id=box><p>1</p><b></b></div><p id=end>2</p></section>"#;

/// Takes the box out, changes it, and puts it back at its place.
const STEPS: &str = r#"(() => {
    const box = document.getElementById('box');
    const { parentNode: parent, nextSibling: next } = box;
    const sizes = [];
    const look = () => sizes.push(`${box.offsetHeight}:${document.getElementById('end').offsetTop}`);
    look();
    for (const change of [
        () => box.append(document.createElement('p')),
        () => { box.firstElementChild.style.height = '70px'; },
        () => { box.className = 'wide'; },
        () => { box.querySelector('b').className = 'shown'; },
        () => { document.createDocumentFragment().append(box); box.lastElementChild.remove(); },
    ]) {
        box.remove();
        change();
        parent.insertBefore(box, next);
        look();
    }
    return sizes.join(' ');
})()"#;

#[tokio::test]
async fn elements_may_change_while_they_are_out_of_the_document() {
    let mut page = Page::from_html(PAGE, None).await.unwrap();
    let sizes = page.evaluate(STEPS).unwrap();
    assert_eq!(sizes, "10:10 20:20 80:80 86:86 91:91 81:81");
}

const STYLES: &str = "
    body { margin: 0 } div, p { padding: 1px } p { height: 10px }
    .a { height: 20px } .b { display: none } .c { display: flex } .d { padding: 3px }
    .e { position: absolute; top: 5px } .f { position: relative; margin: 2px }
    .a + .d { height: 33px } .d ~ p { height: 14px } .f > .a { padding: 4px }
    .c > :first-child { width: 50px } div > p:last-child { height: 17px }
    .d:empty { height: 9px } p:nth-child(2n) { margin-top: 1px } [data-x] { padding-top: 6px }";

/// Random changes of elements in and out of the document. Every few steps all boxes
/// must be where they are when the whole page is laid out again.
const RANDOM: &str = r#"((seed) => {
    const random = (n) => {
        seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff;
        return (seed >> 8) % n;
    };
    const root = document.querySelector('main');
    const all = [root];
    for (let i = 0; i < 24; i++) {
        const el = document.createElement(i % 3 ? 'p' : 'div');
        if (random(3)) el.append(`text ${i}`);
        all[random(all.length)].append(el);
        all.push(el);
    }
    const any = () => all[1 + random(all.length - 1)];
    const classes = ['', 'a', 'b', 'c', 'd', 'e', 'f', 'a d', 'c f'];
    const steps = {
        append(el) { const to = all[random(all.length)]; if (!el.contains(to)) to.append(el); },
        before(el) { const to = any(); if (!el.contains(to) && to.parentNode) to.before(el); },
        again(el) {
            const { parentNode: parent, nextSibling: next } = el;
            if (!parent) return;
            el.remove();
            change(any());
            if (!el.contains(parent)) parent.insertBefore(el, next?.parentNode === parent ? next : null);
        },
        remove(el) { el.remove(); },
        name(el) { el.className = classes[random(classes.length)]; },
        height(el) { el.style.height = random(3) ? `${5 + random(40)}px` : ''; },
        display(el) { el.style.display = ['', 'none', 'block'][random(3)]; },
        text(el) { if (el.firstChild?.nodeType === 3) el.firstChild.data = 'x'.repeat(random(90)); else el.prepend('new'); },
        clear(el) { if (el.firstChild) el.firstChild.remove(); },
        mark(el) { el.toggleAttribute('data-x'); },
    };
    const names = Object.keys(steps);
    const change = (el) => {
        const name = names[random(names.length)];
        log.push(`${name} ${all.indexOf(el)}`);
        steps[name](el);
    };
    let log = [];
    const boxes = () => all.map((el, i) => {
        const { x, y, width, height } = el.getBoundingClientRect();
        return `${i}:${[x, y, width, height].map((v) => Math.round(v * 100) / 100)}`;
    });
    for (let round = 0; round < 60; round++) {
        log = [];
        for (let i = 0; i < 6; i++) {
            change(any());
            if (random(2)) root.offsetHeight;
        }
        const now = boxes();
        const html = document.documentElement;
        html.remove();
        document.append(html);
        const full = boxes();
        const wrong = now.flatMap((box, i) => (box === full[i] ? [] : [`${box} instead of ${full[i]}`]));
        if (wrong.length) return `round ${round}: ${log.join(', ')}: ${wrong.slice(0, 4).join('; ')}\n${root.outerHTML}`;
    }
    return 'same';
})"#;

#[tokio::test]
async fn reused_boxes_are_where_a_new_layout_puts_them() {
    let html = format!("<!doctype html><style>{STYLES}</style><main></main>");
    for seed in 1..=40 {
        let mut page = Page::from_html(&html, None).await.unwrap();
        let answer = page.evaluate(&format!("{RANDOM}({seed})")).unwrap();
        assert_eq!(answer, "same", "seed {seed}");
    }
}
