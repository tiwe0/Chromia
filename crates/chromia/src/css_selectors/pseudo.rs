//! The pseudo-classes and pseudo-elements that Chrome knows, and which of them
//! may stand behind each other. `tests/chrome/pseudo_elements.js` asks Chrome.
//!
//! All names here have small letters. Those of pseudo-elements that take
//! arguments end with `()`.

use super::ast::{PseudoClass, PseudoElement, RelativeSelector, Selector};

impl PseudoClass {
    /// The names of the attributes that decide whether an element has it.
    pub(crate) fn attributes(&self) -> &'static [&'static str] {
        match self {
            Self::Link | Self::AnyLink => &["href"],
            Self::PopoverOpen => &["popover"],
            Self::Open => &["open", "popover"],
            Self::Disabled | Self::Enabled => &["disabled"],
            Self::Checked => &["checked"],
            Self::Required | Self::Optional => &["required"],
            Self::ReadOnly | Self::ReadWrite => &["readonly"],
            Self::Lang(_) => &["lang"],
            Self::Dir(_) => &["dir", "type", "value"],
            _ => &[],
        }
    }

    /// The selectors that it has in its brackets.
    pub(crate) fn selectors(&self) -> impl Iterator<Item = &Selector> {
        let (list, relative): (&[Selector], &[RelativeSelector]) = match self {
            Self::Is(list)
            | Self::Where(list)
            | Self::Not(list)
            | Self::NthChild(_, Some(list))
            | Self::NthLastChild(_, Some(list)) => (list, &[]),
            Self::Has(relative) => (&[], relative),
            _ => (&[], &[]),
        };
        let relative = relative.iter().map(|relative| &relative.selector);
        list.iter().chain(relative)
    }
}

/// The pseudo-class `name` if it takes no arguments.
pub(super) fn class(name: &str) -> Option<PseudoClass> {
    Some(match name {
        "hover" => PseudoClass::Hover,
        "active" => PseudoClass::Active,
        "focus" => PseudoClass::Focus,
        "focus-within" => PseudoClass::FocusWithin,
        "focus-visible" => PseudoClass::FocusVisible,
        "link" => PseudoClass::Link,
        "visited" => PseudoClass::Visited,
        "any-link" | "-webkit-any-link" => PseudoClass::AnyLink,
        "target" => PseudoClass::Target,
        "enabled" => PseudoClass::Enabled,
        "disabled" => PseudoClass::Disabled,
        "checked" => PseudoClass::Checked,
        "default" => PseudoClass::Default,
        "indeterminate" => PseudoClass::Indeterminate,
        "required" => PseudoClass::Required,
        "optional" => PseudoClass::Optional,
        "valid" => PseudoClass::Valid,
        "invalid" => PseudoClass::Invalid,
        "user-valid" => PseudoClass::UserValid,
        "user-invalid" => PseudoClass::UserInvalid,
        "in-range" => PseudoClass::InRange,
        "out-of-range" => PseudoClass::OutOfRange,
        "read-write" => PseudoClass::ReadWrite,
        "read-only" => PseudoClass::ReadOnly,
        "placeholder-shown" => PseudoClass::PlaceholderShown,
        "autofill" | "-webkit-autofill" => PseudoClass::Autofill,
        "popover-open" => PseudoClass::PopoverOpen,
        "modal" => PseudoClass::Modal,
        "fullscreen" | "-webkit-full-screen" => PseudoClass::Fullscreen,
        "open" => PseudoClass::Open,
        "defined" => PseudoClass::Defined,
        "picture-in-picture" => PseudoClass::PictureInPicture,
        "root" => PseudoClass::Root,
        "scope" => PseudoClass::Scope,
        "empty" => PseudoClass::Empty,
        "first-child" => PseudoClass::FirstChild,
        "last-child" => PseudoClass::LastChild,
        "only-child" => PseudoClass::OnlyChild,
        "first-of-type" => PseudoClass::FirstOfType,
        "last-of-type" => PseudoClass::LastOfType,
        "only-of-type" => PseudoClass::OnlyOfType,
        "-webkit-drag"
        | "-webkit-full-page-media"
        | "-webkit-full-screen-ancestor"
        | "active-view-transition"
        | "buffering"
        | "corner-present"
        | "current"
        | "decrement"
        | "double-button"
        | "end"
        | "future"
        | "granted"
        | "horizontal"
        | "host"
        | "increment"
        | "interest-source"
        | "interest-target"
        | "muted"
        | "navigation-source"
        | "no-button"
        | "past"
        | "paused"
        | "playing"
        | "seeking"
        | "single-button"
        | "stalled"
        | "start"
        | "target-after"
        | "target-before"
        | "target-current"
        | "unbounded"
        | "vertical"
        | "volume-locked"
        | "window-inactive"
        | "xr-overlay" => PseudoClass::Never,
        _ => return None,
    })
}

/// Whether `name` is a pseudo-element for which one colon is enough, as in the
/// very common `*:before`.
pub(super) fn needs_one_colon(name: &str) -> bool {
    matches!(name, "before" | "after" | "first-line" | "first-letter")
}

/// Those that take no arguments.
const ELEMENTS: [&str; 24] = [
    "after",
    "backdrop",
    "before",
    "checkmark",
    "column",
    "cue",
    "details-content",
    "file-selector-button",
    "first-letter",
    "first-line",
    "grammar-error",
    "interest-button",
    "marker",
    "permission-icon",
    "picker-icon",
    "placeholder",
    "scroll-marker",
    "scroll-marker-group",
    "search-text",
    "select-listbox",
    "selection",
    "spelling-error",
    "target-text",
    "view-transition",
];

/// Those that need arguments.
const ELEMENT_FUNCTIONS: [&str; 11] = [
    "cue()",
    "highlight()",
    "part()",
    "picker()",
    "scroll-button()",
    "slotted()",
    "view-transition-group()",
    "view-transition-group-children()",
    "view-transition-image-pair()",
    "view-transition-new()",
    "view-transition-old()",
];

/// What the functions below call the pseudo-element `name`, if Chrome knows it.
/// It takes every name that begins with `-webkit-`.
pub(super) fn element_name(name: &str, has_arguments: bool) -> Option<&'static str> {
    if has_arguments {
        let is_it = |known: &&str| known.strip_suffix("()") == Some(name);
        return ELEMENT_FUNCTIONS.into_iter().find(is_it);
    }
    match name {
        "-webkit-resizer"
        | "-webkit-scrollbar"
        | "-webkit-scrollbar-button"
        | "-webkit-scrollbar-corner"
        | "-webkit-scrollbar-thumb"
        | "-webkit-scrollbar-track"
        | "-webkit-scrollbar-track-piece" => Some("-webkit-scrollbar"),
        _ if name.starts_with("-webkit-") => Some("-webkit-"),
        _ => ELEMENTS.into_iter().find(|known| *known == name),
    }
}

/// The pseudo-element `name`, which takes no arguments.
pub(super) fn element(name: String) -> PseudoElement {
    match &name[..] {
        "before" => PseudoElement::Before,
        "after" => PseudoElement::After,
        "first-line" => PseudoElement::FirstLine,
        "first-letter" => PseudoElement::FirstLetter,
        "placeholder" => PseudoElement::Placeholder,
        "selection" => PseudoElement::Selection,
        _ => PseudoElement::Custom(name),
    }
}

/// Whether the pseudo-element `element` may have `argument`, which is `None`
/// for `*`.
pub(super) fn takes_argument(element: &str, argument: Option<&str>) -> bool {
    const PLACES: [&str; 8] = [
        "block-end",
        "block-start",
        "down",
        "inline-end",
        "inline-start",
        "left",
        "right",
        "up",
    ];
    let is_in = |known: &[&str]| {
        argument.is_some_and(|argument| known.iter().any(|k| k.eq_ignore_ascii_case(argument)))
    };
    match element {
        "picker()" => is_in(&["select"]),
        "scroll-button()" => argument.is_none() || is_in(&PLACES),
        _ => true,
    }
}

/// Whether the pseudo-class `class` may stand behind the pseudo-element
/// `element`, as in `::selection:window-inactive`.
pub(super) fn class_may_follow(element: &str, class: &str) -> bool {
    let is_of_user = matches!(
        class,
        "active" | "focus" | "focus-visible" | "focus-within" | "hover"
    );
    match element {
        "column" => false,
        // These hold other selectors, which must be able to follow themselves.
        _ if matches!(class, "is" | "not" | "where") => true,
        "part()" | "picker()" | "details-content" | "permission-icon" | "select-listbox" => {
            !is_of_tree(class) && !is_of_scrollbar(class)
        }
        "-webkit-" | "cue" | "file-selector-button" => is_of_user,
        "scroll-button()" => is_of_user || matches!(class, "disabled" | "enabled"),
        "scroll-marker" => is_of_user || class.starts_with("target-"),
        "scroll-marker-group" => matches!(class, "focus-within" | "hover"),
        "search-text" => class == "current",
        "selection" => class == "window-inactive",
        "-webkit-scrollbar" => is_of_bar(class),
        _ if element.starts_with("view-transition-") => class == "only-child",
        _ => false,
    }
}

/// Whether `class` asks where an element stands in the tree.
fn is_of_tree(class: &str) -> bool {
    matches!(
        class,
        "-webkit-any" | "current" | "empty" | "has" | "host" | "host-context" | "root" | "scope"
    ) || class.ends_with("-child")
        || class.ends_with("-of-type")
}

/// Whether only parts of scrollbars know `class`.
fn is_of_scrollbar(class: &str) -> bool {
    matches!(
        class,
        "corner-present"
            | "decrement"
            | "double-button"
            | "end"
            | "horizontal"
            | "increment"
            | "no-button"
            | "single-button"
            | "start"
            | "vertical"
    )
}

/// Whether parts of scrollbars know `class`.
fn is_of_bar(class: &str) -> bool {
    is_of_scrollbar(class)
        || matches!(
            class,
            "active" | "disabled" | "enabled" | "hover" | "window-inactive"
        )
}

/// Whether the pseudo-element `next` may stand behind `element`, as in
/// `::before::marker`.
pub(super) fn element_may_follow(element: &str, next: &str) -> bool {
    match element {
        "before" | "after" => next == "marker",
        "column" => next == "scroll-marker",
        "slotted()" => {
            !matches!(
                next,
                "column"
                    | "cue"
                    | "cue()"
                    | "first-letter"
                    | "first-line"
                    | "grammar-error"
                    | "highlight()"
                    | "part()"
                    | "search-text"
                    | "selection"
                    | "slotted()"
                    | "spelling-error"
                    | "target-text"
            ) && !next.starts_with("-webkit-")
        }
        "part()" | "picker()" | "details-content" | "permission-icon" | "select-listbox" => {
            !matches!(next, "cue()" | "part()" | "slotted()")
        }
        _ => false,
    }
}
