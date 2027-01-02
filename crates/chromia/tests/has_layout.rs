//! Pages whose style depends on `:has()` are laid out in parts like others, and
//! their boxes are those of a page that is laid out anew.

use chromia::html_parser::parse_html;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::state::DomState;

fn page(html: &str, sheet: &str) -> BrowserJsRuntime {
    let mut runtime = BrowserJsRuntime::new(parse_html("<!doctype html><body></body>"));
    let html = format!("<!doctype html><html><head></head><body>{html}</body></html>");
    runtime.replace_dom(parse_html(&html), vec![sheet.to_string()]);
    runtime
}

fn run(runtime: &mut BrowserJsRuntime, script: &str) -> String {
    let result = runtime.execute_script(script, None);
    result.unwrap_or_else(|error| panic!("{error}\n{script}"))
}

/// How many layouts there were: in parts, and anew.
fn layouts(runtime: &mut BrowserJsRuntime) -> (u64, u64) {
    let state = runtime.op_state();
    let state = state.borrow();
    let engine = &state.borrow::<DomState>().layout_engine;
    (engine.incremental_pass_count(), engine.full_rebuild_count())
}

/// Let the next layout begin anew.
fn forget_boxes(runtime: &mut BrowserJsRuntime) {
    let state = runtime.op_state();
    let mut state = state.borrow_mut();
    state.borrow_mut::<DomState>().layout_engine.mark_dirty();
}

/// The heights of the elements with an `id`.
const HEIGHTS: &str =
    "[...document.querySelectorAll('[id]')].map(element => element.offsetHeight).join(' ')";

/// A page of 3,000 elements with rules that look at what is behind an element or
/// in it. The last one is as Tailwind writes it.
#[test]
fn changes_that_do_not_concern_a_rule_are_cheap() {
    let rows = "<section><p class=c></p><p class=d></p></section>".repeat(1000);
    let sheet = "p { height: 1px } .a:has(+ .b) { height: 9px } .a:has(~ .x .y) p { height: 8px }
                 .a:has(:is(.column > :not(:empty))) { height: 7px }";
    let mut page = page(&format!("{rows}<p class=a id=a></p>"), sheet);
    assert_eq!(run(&mut page, HEIGHTS), "1");
    for (change, height) in [
        ("document.body.append(document.createElement('div'))", "1"),
        ("document.querySelector('.c').classList.toggle('e')", "1"),
        ("document.querySelector('.d').remove()", "1"),
        ("document.querySelector('div').className = 'b'", "9"),
        ("document.querySelector('.b').remove()", "1"),
    ] {
        run(&mut page, change);
        assert_eq!(run(&mut page, HEIGHTS), height, "{change}");
    }
    assert_eq!(layouts(&mut page), (5, 1));
}

/// Rows that move from one list to another one, which may have come before it or after
/// it.
#[test]
fn trees_that_move_are_laid_out_in_parts() {
    let rows = "<li><p></p></li>".repeat(300);
    let html = format!("<ul id=a>{rows}</ul><ul id=b>{rows}</ul>");
    let mut page = page(&html, "p { height: 1px } p:empty { width: 5px }");
    run(&mut page, "var [a, b] = document.querySelectorAll('ul')");
    assert_eq!(run(&mut page, HEIGHTS), "300 300");
    for (change, heights) in [
        ("a.append(b.lastChild)", "301 299"),
        ("b.prepend(a.firstChild)", "300 300"),
        ("a.append(b.firstChild); b.append(a.firstChild)", "300 300"),
        (
            "b.lastChild.append(document.createElement('p')); a.append(b.lastChild)",
            "302 299",
        ),
        ("a.firstChild.append(b)", "601 299"),
    ] {
        run(&mut page, change);
        assert_eq!(run(&mut page, HEIGHTS), heights, "{change}");
    }
    assert_eq!(layouts(&mut page), (5, 1));
}

/// Changes that come one after the other before anybody asks for the boxes.
#[test]
fn nothing_is_missed_between_two_layouts() {
    for (rule, html, change, heights) in [
        // An element that is no card while the badge comes.
        (
            ".card:has(.badge) b",
            "<div class=card><b id=b></b><i></i></div>",
            "const card = document.querySelector('.card');
             card.className = ''; card.lastChild.className = 'badge'; card.className = 'card'",
            ["1", "9"],
        ),
        // One that is not in the page meanwhile.
        (
            ".card:has(.badge) b",
            "<div class=card><div><b id=b></b></div></div>",
            "const card = document.querySelector('.card'), inner = card.firstChild;
             inner.remove(); card.innerHTML = '<i class=badge></i>'; card.prepend(inner)",
            ["1", "9"],
        ),
        // Elements that change places with others.
        (
            ".first:has(+ .second)",
            "<div><p class=first id=a></p><p class=second></p><p></p></div>",
            "const first = document.querySelector('.first'); first.parentNode.append(first)",
            ["9", "1"],
        ),
        (
            ".first:has(+ .second)",
            "<div><p></p><p class=second></p><p class=first id=a></p></div>",
            "const first = document.querySelector('.first'); first.parentNode.prepend(first);
             document.querySelector('p:not([class])').remove()",
            ["1", "9"],
        ),
        // One that comes between two others, or leaves that place.
        (
            ".list:has(.first + .second)",
            "<div class=list id=a><p class=first></p><p class=second></p></div>",
            "document.querySelector('.second').before(document.createElement('p'))",
            ["9", "1"],
        ),
        (
            ".list:has(.x:is(.first + .second))",
            "<div class=list id=a><p class=first></p><p></p><p class='second x'></p></div>",
            "document.querySelector('p:not([class])').remove()",
            ["1", "9"],
        ),
        // One that is the last now, and no longer the second.
        (
            ".list:has(> .x:nth-last-child(2))",
            "<div class=list id=a><p class=x></p><p></p></div>",
            "document.querySelector('.list').append(document.createElement('p'))",
            ["9", "1"],
        ),
        (
            ".first:has(+ .second:last-child)",
            "<div><p class=first id=a></p><p class=second></p><p></p></div>",
            "document.querySelector('p:not([class])').remove()",
            ["1", "9"],
        ),
        (
            ".first:has(+ .x:nth-child(3))",
            "<div><p class=first id=a></p><p class=x></p></div>",
            "document.querySelector('div').prepend(document.createElement('p'))",
            ["1", "9"],
        ),
        (
            ".list:has(> :empty)",
            "<p class=list id=a><i>text</i></p>",
            "document.querySelector('i').firstChild.data = ''",
            ["1", "9"],
        ),
        (
            ".list:has(:not(.x))",
            "<p class=list id=a><i class=x></i></p>",
            "document.querySelector('i').className = ''",
            ["1", "9"],
        ),
        (
            ".list:has(:not(.x .y))",
            "<section><p class=list id=a><i class=y></i></p></section>",
            "document.querySelector('section').className = 'x'",
            ["9", "1"],
        ),
        // What counts is in the changed element, or beside it.
        (
            ".list:has(:is(.x > i))",
            "<p class=list id=a><b><i></i></b></p>",
            "document.querySelector('b').className = 'x'",
            ["1", "9"],
        ),
        (
            ".list:has(:is(.x i))",
            "<section><p class=list id=a><i></i></p></section>",
            "document.querySelector('section').className = 'x'",
            ["1", "9"],
        ),
        (
            ".list:has(:is(.x + p i))",
            "<b></b><p><b class=list id=a><i></i></b></p>",
            "document.querySelector('b').className = 'x'",
            ["1", "9"],
        ),
        (
            ".list:has(:is(.x + p i))",
            "<b class=x></b><p><b class=list id=a><i></i></b></p>",
            "document.querySelector('b').after(document.createElement('u'))",
            ["9", "1"],
        ),
        (
            ".list:has(:is(p:nth-child(2) i))",
            "<p><b class=list id=a><i></i></b></p>",
            "document.querySelector('p').before(document.createElement('u'))",
            ["1", "9"],
        ),
        (
            ".list:has(:is(p:nth-child(2 of .x) i))",
            "<b></b><p class=x><b class=list id=a><i></i></b></p>",
            "document.querySelector('b').className = 'x'",
            ["1", "9"],
        ),
        (
            ".list:has(:is(p:empty + p i))",
            "<p>text</p><p><b class=list id=a><i></i></b></p>",
            "document.querySelector('p').textContent = ''",
            ["1", "9"],
        ),
        (
            ".list:not(:has(:is(.column > :not(:empty))))",
            "<div class=list id=a><div class=column><p></p></div></div>",
            "document.querySelector('p').append('text')",
            ["9", "1"],
        ),
        (
            ".list:has(:is(.x i))",
            "<section><p class=list id=a><i></i></p></section>",
            "const section = document.querySelector('section'), list = section.firstChild;
             list.remove(); section.className = 'x'; section.append(list)",
            ["1", "9"],
        ),
        (
            ":nth-child(2 of .x:has(i))",
            "<p class=x><b></b></p><p class=x id=a><i></i></p>",
            "document.querySelector('b').append(document.createElement('i'))",
            ["1", "9"],
        ),
        (
            ".x:has(i) + p b",
            "<p class=x></p><p><b id=a></b></p>",
            "document.querySelector('p').append(document.createElement('i'))",
            ["1", "9"],
        ),
        // One change that counts for two rules.
        (
            "p:has(i) { width: 9px } p:empty + b",
            "<p></p><b id=a></b>",
            "document.querySelector('p').append(document.createElement('i'))",
            ["9", "1"],
        ),
        (
            "p:has(i) { width: 9px } p:empty + b",
            "<p><i></i></p><b id=a></b>",
            "document.querySelector('i').remove()",
            ["1", "9"],
        ),
        (
            "p:has(~ .x) { width: 9px } p:empty ~ b",
            "<p>text</p><b id=a></b><u></u>",
            "document.querySelector('p').firstChild.data = '';
             document.querySelector('u').className = 'x'",
            ["1", "9"],
        ),
        // Texts that say in which direction they run.
        (
            "div:has(p:dir(rtl))",
            "<section dir=auto><div id=a><p>text</p></div></section>",
            "document.querySelector('p').firstChild.data = 'א'",
            ["1", "9"],
        ),
        (
            "p:dir(rtl) > b",
            "<section dir=auto><i></i><p><b id=a></b></p></section>",
            "document.querySelector('i').append('א')",
            ["1", "9"],
        ),
        // Without `:has()`.
        (
            "section:not(.closed) > b",
            "<section class=closed><b id=a></b></section>",
            "document.querySelector('section').classList.remove('closed')",
            ["1", "9"],
        ),
        (
            "[class*='wide'] > b",
            "<div class=is-wide><b id=a></b></div>",
            "document.querySelector('div').className = 'is-narrow'",
            ["9", "1"],
        ),
        (
            ":lang(de) b",
            "<div lang=en><p><b id=a></b></p></div>",
            "document.querySelector('div').lang = 'de-AT'",
            ["1", "9"],
        ),
        (
            "details:open > div > b",
            "<details><summary></summary><div><b id=a></b></div></details>",
            "document.querySelector('details').open = true",
            ["1", "9"],
        ),
        (
            "a:any-link + p b",
            "<a></a><p><b id=a></b></p>",
            "document.querySelector('a').href = '/'",
            ["1", "9"],
        ),
        (
            "a:any-link b",
            "<a><p><b id=a></b></p></a>",
            "document.querySelector('a').href = '/'",
            ["1", "9"],
        ),
        (
            "x-a:not(:defined) b",
            "<x-a><p><b id=a></b></p></x-a>",
            "customElements.define('x-a', class extends HTMLElement {})",
            ["9", "1"],
        ),
        (
            "x-a:defined + p",
            "<x-a></x-a><p id=a></p>",
            "customElements.define('x-a', class extends HTMLElement {})",
            ["1", "9"],
        ),
        (
            "div:has(x-a:defined)",
            "<div id=a><x-a></x-a></div>",
            "customElements.define('x-a', class extends HTMLElement {})",
            ["1", "9"],
        ),
    ] {
        let sheet = format!("div, p, b {{ display: block; height: 1px }} {rule} {{ height: 9px }}");
        let mut page = page(html, &sheet);
        let before = run(&mut page, HEIGHTS);
        run(&mut page, &format!("{{ {change} }}"));
        let after = run(&mut page, HEIGHTS);
        assert_eq!([&*before, &*after], heights, "{rule}: {change}");
    }
}

/// Numbers that only look random, so that a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }

    fn one_of<'a>(&mut self, options: &[&'a str]) -> &'a str {
        options[self.roll(options.len())]
    }

    fn compound(&mut self) -> String {
        let plain = [
            ".a", ".a", ".b", ".b", ".c", ".d", "p", "section", "[x]", "[x='1']", "#i", "*",
        ];
        let states = [
            ":first-child",
            ":last-child",
            ":empty",
            ":nth-child(2n)",
            ":not(.a)",
            ":not(.b .c)",
            ":is(.a, .d)",
            ":is(.a + .b, .c)",
            ":is(.a > p)",
            ":nth-child(2 of .b)",
            ":nth-last-child(1 of .c, .d)",
            ":only-of-type",
            ":where([x] ~ .a)",
        ];
        match self.roll(8) {
            0 => format!("{}{}", self.one_of(&plain), self.one_of(&states)),
            1 => self.one_of(&states).to_string(),
            _ => self.one_of(&plain).to_string(),
        }
    }

    fn combinator(&mut self) -> &'static str {
        self.one_of(&[" ", " ", " > ", " + ", " ~ "])
    }

    /// Some elements and how they stand to each other.
    fn complex(&mut self, most: usize) -> String {
        let mut selector = self.compound();
        for _ in 0..self.roll(most) {
            selector += self.combinator();
            selector += &self.compound();
        }
        selector
    }

    fn has(&mut self) -> String {
        let arguments: Vec<_> = (0..1 + self.roll(5) / 4)
            .map(|_| {
                let (combinator, selector) = (self.combinator().trim(), self.complex(3));
                match self.roll(4) {
                    0 => format!("{combinator}:is({selector})"),
                    _ => format!("{combinator}{selector}"),
                }
            })
            .collect();
        format!("{}:has({})", self.compound(), arguments.join(", "))
    }

    fn selector(&mut self) -> String {
        let has = self.has();
        let has = match self.roll(10) {
            0 => format!(":is({has})"),
            1 => format!("p:not({has})"),
            2 => format!(":is({has} > .b, .d)"),
            3 => format!(":nth-child(2n of {has})"),
            4 => format!(":is({has}{}{})", self.combinator(), self.compound()),
            _ => has,
        };
        match self.roll(6) {
            0 | 1 => has,
            2 => format!("{}{}{has}", self.compound(), self.combinator()),
            _ => format!("{has}{}{}", self.combinator(), self.complex(2)),
        }
    }

    /// Rules that each give other boxes.
    fn sheet(&mut self, rules: usize) -> String {
        let mut sheet = String::from("p, section { display: block; width: 300px; height: 9px }\n");
        for number in 0..rules {
            let size = 10 + number;
            let declaration = match self.roll(5) {
                0 => "display: none".to_string(),
                1 => format!("width: {size}px"),
                2 => format!("margin-top: {size}px"),
                _ => format!("height: {size}px"),
            };
            let selector = match self.roll(4) {
                0 => self.complex(4),
                _ => self.selector(),
            };
            sheet += &format!("{selector} {{ {declaration} }}\n");
        }
        sheet
    }
}

/// Changes a page at random. Some trees are taken out of it and come back later.
const CHANGES: &str = r#"
var seed;
function roll(sides) {
    seed = (seed + 0x6D2B79F5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) % sides;
}
var oneOf = list => list[roll(list.length)];
var all = () => [...document.body.querySelectorAll('*')];
var any = () => oneOf([document.body, ...all()]);
var classes = ['a', 'b', 'c', 'd'];
var away = [];

function grow(depth) {
    const element = document.createElement(oneOf(['p', 'section']));
    if (roll(3)) element.className = oneOf([...classes, 'a b', 'c d']);
    if (!roll(5)) element.setAttribute('x', roll(2));
    if (!roll(9)) element.id = 'i';
    for (let n = roll(4); depth && n; n--) element.append(grow(depth - 1));
    return element;
}

// A place among the children of `parent`.
function put(node, parent) {
    parent.insertBefore(node, oneOf([null, ...parent.childNodes]));
}

var changes = [
    () => put(grow(roll(3)), any()),
    () => put(oneOf(['', 'text']), any()),
    () => all().length && oneOf(all()).remove(),
    () => {
        const node = any(), parent = any();
        if (node !== document.body && !node.contains(parent)) put(node, parent);
    },
    () => {
        const node = any();
        if (node !== document.body) put(node, node.parentNode);
    },
    () => {
        const node = any(), parent = node.parentNode;
        if (node !== document.body) { node.remove(); away.push([node, parent]); }
    },
    () => {
        const [node, parent] = away.pop() ?? [];
        if (node) put(node, parent);
    },
    () => {
        const [node] = oneOf([...away, [any()]]);
        oneOf([node, ...node.querySelectorAll('*')]).classList.toggle(oneOf(classes));
    },
    () => any().classList.toggle(oneOf(classes)),
    () => any().toggleAttribute('x'),
    () => any().setAttribute('x', roll(3)),
    () => { const element = any(); element.id = element.id ? '' : 'i'; },
    () => any().className = oneOf(['', ...classes, 'b c']),
    () => {
        const element = any(), name = oneOf(classes);
        element.classList.toggle(name);
        oneOf(changes)();
        element.classList.toggle(name);
    },
    () => {
        const element = oneOf([...all(), document.body]);
        if (element.querySelectorAll('*').length < 9) element.innerHTML = oneOf(['', 'x', '<p class=b><p x=1>']);
    },
    () => {
        const text = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT).nextNode();
        if (text) text.data = oneOf(['', 'other']);
    },
];
var unwrapped = put;
put = (node, parent) => unwrapped(typeof node === 'string' ? document.createTextNode(node) : node, parent);

function change() {
    for (let n = 1 + roll(5); n; n--) oneOf(changes)();
    if (all().length > 30) oneOf([...document.body.children]).remove();
}

function boxes() {
    return all().map(element => {
        const box = element.getBoundingClientRect();
        const name = [element.localName, element.id && '#i', element.className, element.getAttribute('x')];
        return `${name.join('.')} ${box.x} ${box.y} ${box.width} ${box.height}`;
    }).join('\n');
}
"#;

/// Change pages with random rules, and compare the boxes after each change with
/// those of a layout that begins anew. Returns how many of `steps` needed none.
fn play(seed: u64, steps: usize) -> u64 {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let rules = 1 + dice.roll(4);
    let sheet = dice.sheet(rules);
    let mut runtime = page("", &sheet);
    run(&mut runtime, CHANGES);
    run(
        &mut runtime,
        &format!("seed = {seed}; for (let n = 3; n; n--) document.body.append(grow(2)); boxes()"),
    );
    let mut in_parts = 0;
    for step in 0..steps {
        let before = layouts(&mut runtime);
        let boxes = run(&mut runtime, "change(); boxes()");
        in_parts += layouts(&mut runtime).0 - before.0;
        forget_boxes(&mut runtime);
        let wanted = run(&mut runtime, "boxes()");
        let lines = boxes.lines().zip(wanted.lines());
        let other: Vec<_> = lines.filter(|(here, there)| here != there).collect();
        assert!(
            other.is_empty(),
            "seed {seed}, step {step}: {other:#?}\n{sheet}"
        );
    }
    in_parts
}

#[test]
fn random_changes_give_the_boxes_of_a_new_layout() {
    let (seeds, steps) = match std::env::var("CHROMIA_TEST_SEEDS") {
        Ok(seeds) => (seeds.parse().expect("a number"), 60),
        Err(_) => (150, 20),
    };
    let in_parts: u64 = (1..=seeds).map(|seed| play(seed, steps)).sum();
    let all = seeds * steps as u64;
    assert!(in_parts * 3 > all, "only {in_parts} of {all} in parts");
}
