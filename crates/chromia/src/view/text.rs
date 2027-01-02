//! The text of a page or an element, as `innerText` defines it
//! (<https://html.spec.whatwg.org/#the-innertext-idl-attribute>).

use crate::css_cascade::ua::{is_svg, shows_children};
use crate::css_values::types::display::Display;
use crate::dom::node::ElementData;
use crate::view::lines::Lines;
use crate::view::walk::{Rendered, Step, is_html};

/// What an open element has shown so far.
#[derive(Default)]
struct Seen {
    cell: bool,
    row: bool,
    is_table: bool,
}

/// The text of everything that `steps` passes.
pub(crate) fn text_of(steps: &mut Rendered<'_>) -> String {
    let mut lines = Lines::default();
    let mut seen = vec![Seen::default()];
    for step in steps {
        match step {
            Step::Text(text, style) => {
                if style.visible {
                    lines.text(text, style.white_space, style.text_transform);
                } else if !text.trim_ascii().is_empty() {
                    // It leaves a gap in the line.
                    lines.pass_box();
                }
            }
            Step::Open(el, style) => {
                match style.display {
                    Display::TableCell => {
                        lines.end_line();
                        if let Some(row) = seen.last_mut()
                            && std::mem::replace(&mut row.cell, true)
                        {
                            lines.separate('\t');
                        }
                    }
                    Display::TableRow => {
                        lines.end_line();
                        let table = seen.iter().rposition(|s| s.is_table);
                        let table = table.unwrap_or(seen.len() - 1);
                        if std::mem::replace(&mut seen[table].row, true) {
                            lines.separate('\n');
                        }
                    }
                    display if display.is_atomic_inline() => {
                        lines.pass_box();
                        lines.end_line();
                    }
                    _ => {}
                }
                if style.visible {
                    if is_html(el, "br") {
                        lines.line_break();
                    } else if let Some(breaks) = breaks_around(el, style.display) {
                        lines.block_edge(breaks);
                    }
                }
                seen.push(Seen {
                    is_table: matches!(style.display, Display::Table | Display::InlineTable),
                    ..Seen::default()
                });
            }
            Step::Close(el, style) => {
                seen.pop();
                if style.visible
                    && let Some(breaks) = breaks_around(el, style.display)
                {
                    lines.block_edge(breaks);
                }
                match style.display {
                    Display::TableCell | Display::TableRow => lines.end_line(),
                    display if display.is_atomic_inline() => {
                        lines.end_line();
                        lines.pass_box();
                    }
                    Display::Inline if !shows_children(el) || is_drawing(el) => lines.pass_box(),
                    _ => {}
                }
            }
        }
    }
    lines.finish()
}

/// Whether `el` is a box with a drawing, `<svg>`.
fn is_drawing(el: &ElementData) -> bool {
    is_svg(&el.name) && el.name.local == "svg"
}

/// Line breaks before and after an element that has lines of its own.
fn breaks_around(el: &ElementData, display: Display) -> Option<usize> {
    if is_html(el, "p") && display != Display::Contents {
        Some(2)
    } else if display.is_block_level() || display == Display::TableCaption {
        Some(1)
    } else {
        None
    }
}

/// `text` for a reader who pays for every character: plain spaces, none at
/// the ends of lines, and never more than one blank line.
pub(crate) fn compact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        blank = 0;
        for (i, words) in line.split('\u{a0}').enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(words);
        }
    }
    out
}
