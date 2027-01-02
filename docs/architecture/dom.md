# DOM — Mutable Arena DOM Tree, Shadow DOM, and Text Extraction

> **Language**: English | [简体中文](../zh-CN/architecture/dom.md)

Chromia's DOM lives inside the single `chromia` engine crate (`crates/chromia/src/dom/` and `crates/chromia/src/dom_text.rs`), dual-licensed under **AGPL-3.0-or-later** / Commercial OEM (see root [`LICENSE`](../../LICENSE) and [`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md); upstream `browser_oxide` MIT/Apache-2.0 notices are preserved in [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md)). HTML parsing uses permissive MIT/Apache-2.0 `html5ever 0.39` and `markup5ever 0.39`.

Every subsystem — HTML parser, CSS selector matcher, layout engine, V8 native WebIDL bindings, Σ-Λ humanize actions, and visible text extraction — operates directly on this arena.

## Module Layout

```text
crates/chromia/src/
├── dom/
│   ├── node.rs, name.rs    # NodeId, Node, NodeData, ElementData, QualName, interned names
│   ├── arena.rs            # The arena: creating, inserting, detaching nodes
│   ├── walk.rs             # Walks through a tree, with or without shadow trees
│   ├── hosts.rs            # Shadow roots and the content of <template>
│   ├── copy.rs, script.rs  # cloneNode(); what a <script> holds and whether it has run
│   ├── base.rs             # <base href>, absolute addresses
│   ├── parse_xml.rs, namespaces.rs
│   ├── serialize.rs, serialize_xml.rs
│   └── element.rs          # DomElement for css_selectors, :hover and popover state
├── view/                   # What a reader of the page sees: innerText, page text, offsetParent
├── dom_text.rs             # Rough text without styles, to tell what kind of page a server sent
└── html_parser/            # html5ever TreeSink that builds a Dom
```

What a script does to the tree goes through `js_runtime/webidl/dom/node_mutations.rs` (`insert`, `remove`, `replace`, `replace_all`, `set_text`). Only there do custom elements, mutation observers, frames, scripts and the layout hear of a change, so a new DOM method must not call the functions of `Dom` itself.

## Arena Representation (`dom/node.rs` & `dom/arena.rs`)

All nodes live in a flat `Vec<Option<Node>>` whose free places are used again. A `NodeId` is a `Copy` handle of four bytes, and so is an `Option<NodeId>`:

```rust
pub struct NodeId(NonZeroU32); // from_raw / to_raw for u32; NodeId::DOCUMENT is 0

pub enum NodeData {
    Document,
    DocumentType { name: Box<str>, public_id: Box<str>, system_id: Box<str> },
    Element(ElementData),
    Text(String),
    Comment(String),
    ProcessingInstruction { target: String, data: String },
    DocumentFragment,
    ShadowRoot { mode: ShadowRootMode, host: NodeId, options: ShadowOptions },
}

pub struct ElementData {
    pub name: QualName, // ns is None for HTML; names are interned
    pub attrs: Vec<Attribute>,
    pub shadow_root: Option<NodeId>,
    pub popover_open: bool,
    pub hovered: bool,
    pub(crate) script_started: bool,
}

pub struct Node {
    pub id: NodeId,
    pub data: NodeData,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
}
```

### Mutation & Traversal Safety Guarantees

- **O(1) tree mutations**: `append_child`, `insert_before` and `detach` update sibling and parent links without `Rc<RefCell<...>>`.
- **No cycles**: every insertion checks whether the new child encloses its parent, across shadow trees and templates. A script gets a `HierarchyRequestError`; the arena itself logs and skips such an insertion.
- **No recursion**: walks, copies, parsing and serialization keep their own stack, so the depth of a page never decides about a stack overflow. Walks end after `WALK_LIMIT = 2_000_000` nodes.

## Transient State Cleanup (`ElementData.hovered` & `popover_open`)

When `Dom::detach(id)` removes a node from its parent, it immediately invokes `dom::element::clear_subtree_transient_state(self, id, old_parent)`:

1. Recursively walks `id`, all light-DOM descendants, and any attached `ShadowRoot` subtrees.
2. Resets `popover_open = false` and `hovered = false` on every detached element.
3. If any detached node was hovered, walks up `old_parent`'s flat-tree ancestor chain (crossing `ShadowRoot` → `host` boundaries) and clears `hovered = false`, ensuring removed elements never leave ancestors stuck in `:hover`.

Live hover transitions go through `set_hovered_element(dom, prev_chain, prev, next)`, applying CSS Selectors Level 4 §8.2 ancestor hover propagation across both light DOM and shadow hosts.

## Shadow DOM & Flat-Tree Integration

- `Element.attachShadow({ mode: "open" | "closed" })` allocates a `NodeData::ShadowRoot { mode, host }` and stores its `NodeId` on `ElementData.shadow_root`.
- `DomElement` (`dom/element.rs`) bridges `Dom` to [`css_selectors::Element`](css/selectors.md), supporting both document-root matching (`ScopeMode::DocumentRoot`) and element-scoped DOM queries (`ScopeMode::Element(NodeId)` for `Element.querySelector*`, `Element.matches`, and `Element.closest`).
- Event dispatch implements capture, target, and bubble phases with `composed` boundary crossing and shadow-host retargeting.

## Text of a page (`view/`)

Every text that leaves the engine is written in one place: `innerText`, `Page::text_content()`, `text` fields of `Page::extract()` and the text of located elements. It is read in one walk over the tree, without JavaScript and without a layout:

- `view/walk.rs` visits the nodes that show up on the page. It resolves the few properties that decide how text reads (`display`, `visibility`, `position`, `float`, `white-space`, `text-transform`) from an index that holds only the rules with one of them, built when somebody first asks for text (`DocumentRules::readers`).
- `view/lines.rs` puts the text on lines as a browser does: white space collapses, blocks start on lines of their own, table cells are separated by tabs.
- `innerText` follows the tree that scripts see. The text for agents follows the page: shadow roots stand in for the children of their hosts, and there are no spaces at the ends of lines and no more than one blank line in a row.

Chrome's answers for 218 pieces of markup are in `tests/chrome/inner_text.json`, those for `offsetParent` in `tests/chrome/offset_parent.json`. `tests/like_chrome.rs` lists the known differences.

## Zero-JS Native WebIDL Surface, Forms & `FileList`, and `iframe`s

Chromia exposes all DOM, HTML, Shadow DOM, `MutationObserver`, `ResizeObserver`, `IntersectionObserver`, `DOMParser`, `XMLSerializer`, `Range`, `TreeWalker`, `FormData`, and `CustomElementRegistry` interfaces through **100% native Rust V8 WebIDL bindings** (`0` `.js` files under `crates/chromia/src/` — see [`architecture/js-runtime.md`](js-runtime.md)).

- **Forms & Native `FileList` (`page_files.rs`)**: `Page::set_input_files` constructs genuine native WebIDL `File` and `FileList` instances on `<input type="file">`, updates `input.value` to `C:\fakepath\<basename>`, and dispatches trusted `input` and `change` events (enforcing 16 files / 16 MiB per file / 32 MiB total limits).
- **Unified `iframe` DOMs (`page_frames.rs`, `iframe.rs`)**: Same-origin / `srcdoc` / `about:blank` iframes host child `v8::Context` realms over their own document trees inside the parent isolate, while cross-origin iframes run isolated `ChildIframe` instances with separate arenas and `postMessage()` isolation.

## Related Documentation

- [`architecture/css/selectors.md`](css/selectors.md) — Selectors Level 4 matching (`:hover`, `:scope`, `:popover-open`, `:has()`)
- [`architecture/layout.md`](layout.md) — Box layout and `getBoundingClientRect()` computation over `Dom`
- [`architecture/js-runtime.md`](js-runtime.md) — Native V8 158 WebIDL bindings and weak-slot lifecycle
