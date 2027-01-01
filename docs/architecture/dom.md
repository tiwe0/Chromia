# DOM — Mutable Arena DOM Tree, Shadow DOM, and Text Extraction

> **Language**: English | [简体中文](../zh-CN/architecture/dom.md)

Chromia's DOM lives inside the single `chromia` engine crate (`crates/chromia/src/dom/` and `crates/chromia/src/dom_text.rs`), dual-licensed under **AGPL-3.0-or-later** / Commercial OEM (see root [`LICENSE`](../../LICENSE) and [`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md); upstream `browser_oxide` MIT/Apache-2.0 notices are preserved in [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md)). HTML parsing uses permissive MIT/Apache-2.0 `html5ever 0.39` and `markup5ever 0.39`.

Every subsystem — HTML parser, CSS selector matcher, layout engine, V8 native WebIDL bindings, Σ-Λ humanize actions, and visible text extraction — operates directly on this arena.

## Module Layout (`0.2.1`)

```text
crates/chromia/src/
├── dom/
│   ├── mod.rs         # Public re-exports (Dom, Node, NodeData, NodeId, ElementData, DomElement, ScopeMode)
│   ├── node.rs        # NodeId, QualName, Attribute, NodeData, ElementData, ShadowRootMode, Node
│   ├── arena.rs       # Flat Vec<Option<Node>> arena, O(1) tree mutations, cycle guards, traversal
│   └── element.rs     # DomElement implementing css_selectors::Element, hover & transient state cleanup
├── dom_text.rs        # Native Rust visible text extractor (skips script/style/hidden/display:none)
├── html_parser/       # html5ever TreeSink integration feeding Dom
├── page_files.rs      # Native WebIDL File / FileList injection for <input type="file">
└── page_frames*.rs    # Unified same-origin (v8::Context) & cross-origin (ChildIframe) iframe DOMs
```

## Arena Representation (`dom/node.rs` & `dom/arena.rs`)

All nodes live in a flat `Vec<Option<Node>>` with slot recycling via `free_list: Vec<usize>`, indexed by lightweight `Copy` handles (`NodeId(usize)`):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(pub(crate) usize); // NodeId::DOCUMENT == NodeId(0); from_raw / to_raw for u32 FFI

pub enum NodeData {
    Document,
    DocumentType { name: String, public_id: String, system_id: String },
    Element(ElementData),
    Text(String),
    Comment(String),
    ProcessingInstruction { target: String, data: String },
    DocumentFragment,
    ShadowRoot { mode: ShadowRootMode, host: NodeId },
}

pub struct ElementData {
    pub name: QualName,
    pub attrs: Vec<Attribute>,
    pub shadow_root: Option<NodeId>,
    pub popover_open: bool,
    pub hovered: bool,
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

- **O(1) tree mutations**: `append_child`, `insert_before`, `detach`, and `remove` update doubly-linked sibling/parent pointers without `Rc<RefCell<...>>` overhead.
- **Cycle prevention**: Every insertion checks `is_ancestor_or_self` (bounded by `ANCESTOR_LIMIT = 10_000`) and logs/skips invalid self-ancestor insertions rather than panicking across the V8 FFI boundary.
- **Bounded walks**: Tree-walking helpers enforce `WALK_LIMIT = 2_000_000` with `visited` sets, gracefully returning partial results on pathological trees instead of aborting the process.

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

## Native Visible Text Extraction (`dom_text.rs`)

`Page::text_content()` extracts clean visible text directly from the Rust arena without running JavaScript in V8:

- Locates `<body>` (falling back to `NodeId::DOCUMENT`) with a hard `MAX_DOM_WALK_STEPS = 500_000` guard.
- Skips non-visible subtrees: `<script>`, `<style>`, `<noscript>`, `<template>`, `<head>`, elements with the `hidden` attribute, and elements whose inline `style` attribute sets `display: none` (with or without `!important`).
- Inserts clean line breaks around block-level tags (`p`, `div`, `h1`–`h6`, `li`, `tr`, `section`, `article`, `table`, `form`, etc.), separates table cells (`td`/`th`), and preserves `<pre>` whitespace verbatim.

## Zero-JS Native WebIDL Surface, Forms & `FileList`, and `iframe`s

Chromia exposes all DOM, HTML, Shadow DOM, `MutationObserver`, `ResizeObserver`, `IntersectionObserver`, `DOMParser`, `XMLSerializer`, `Range`, `TreeWalker`, `FormData`, and `CustomElementRegistry` interfaces through **100% native Rust V8 WebIDL bindings** (`0` `.js` files under `crates/chromia/src/` — see [`architecture/js-runtime.md`](js-runtime.md)).

- **Forms & Native `FileList` (`page_files.rs`)**: `Page::set_input_files` constructs genuine native WebIDL `File` and `FileList` instances on `<input type="file">`, updates `input.value` to `C:\fakepath\<basename>`, and dispatches trusted `input` and `change` events (enforcing 16 files / 16 MiB per file / 32 MiB total limits).
- **Unified `iframe` DOMs (`page_frames.rs`, `iframe.rs`)**: Same-origin / `srcdoc` / `about:blank` iframes host child `v8::Context` realms over their own document trees inside the parent isolate, while cross-origin iframes run isolated `ChildIframe` instances with separate arenas and `postMessage()` isolation.

## Related Documentation

- [`architecture/css/selectors.md`](css/selectors.md) — Selectors Level 4 matching (`:hover`, `:scope`, `:popover-open`, `:has()`)
- [`architecture/layout.md`](layout.md) — Box layout and `getBoundingClientRect()` computation over `Dom`
- [`architecture/js-runtime.md`](js-runtime.md) — Native V8 158 WebIDL bindings and weak-slot lifecycle
