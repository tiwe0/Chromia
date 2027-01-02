use std::sync::Arc;

/// A comma-separated list of complex selectors.
pub type SelectorList = Vec<Selector>;

/// A complete selector (one entry in a comma-separated list).
/// Components are stored **right-to-left** for efficient matching. Clones share
/// them: every page has the selectors of its style sheets in several indexes.
#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    pub(crate) components: Arc<[Component]>,
    pub(crate) specificity: Specificity,
}

impl Selector {
    pub fn new(components: impl Into<Arc<[Component]>>, specificity: Specificity) -> Self {
        Self {
            components: components.into(),
            specificity,
        }
    }

    pub fn components(&self) -> &[Component] {
        &self.components
    }

    pub fn specificity(&self) -> Specificity {
        self.specificity
    }
}

/// A component of a selector: either a combinator or a simple selector.
#[derive(Debug, Clone, PartialEq)]
pub enum Component {
    Combinator(Combinator),
    Simple(SimpleSelector),
}

/// Relationship between compound selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    /// Whitespace: descendant
    Descendant,
    /// `>`: direct child
    Child,
    /// `+`: immediately following sibling
    NextSibling,
    /// `~`: subsequent sibling
    SubsequentSibling,
}

impl Combinator {
    /// Whether it leads from an element into it, and not to one behind it.
    pub(crate) fn goes_down(self) -> bool {
        matches!(self, Self::Descendant | Self::Child)
    }
}

/// A single simple selector (part of a compound selector).
#[derive(Debug, Clone, PartialEq)]
pub enum SimpleSelector {
    /// Type selector: `div`, `span`
    Type(String),
    /// Universal selector: `*`
    Universal,
    /// What `|` in `|p` asks for: an element without a namespace. The name is a
    /// selector of its own.
    NoNamespace,
    /// ID selector: `#foo`
    Id(String),
    /// Class selector: `.bar`
    Class(String),
    /// Attribute selector: `[href]`, `[type="text" i]`
    Attribute(Box<AttributeSelector>),
    /// Pseudo-class: `:hover`, `:nth-child(2n+1)`, `:is(.foo, .bar)`
    PseudoClass(PseudoClass),
    /// Pseudo-element: `::before`, `::after`
    PseudoElement(PseudoElement),
    /// `&` nesting selector
    Nesting,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeSelector {
    pub name: String,
    /// Whether attributes with a namespace count too, as in `[*|href]`.
    pub any_namespace: bool,
    /// What the value has to be like, if anything.
    pub value: Option<AttributeValue>,
}

/// The second part of an attribute selector, such as `="text" i`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeValue {
    pub operator: AttributeOperator,
    pub text: String,
    pub case_sensitivity: CaseSensitivity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeOperator {
    /// `=` exact match
    Exact,
    /// `~=` whitespace-separated word
    Includes,
    /// `|=` exact or prefix with `-`
    DashMatch,
    /// `^=` prefix
    Prefix,
    /// `$=` suffix
    Suffix,
    /// `*=` substring
    Substring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseSensitivity {
    CaseSensitive,
    /// Because of the `i` in `[name="value" i]`.
    CaseInsensitive,
    /// In HTML documents only, for attributes such as `type`.
    CaseInsensitiveInHtml,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PseudoClass {
    // Location
    AnyLink,
    Link,
    Visited,
    Target,

    // User action
    Hover,
    Active,
    Focus,
    FocusWithin,
    FocusVisible,

    // Input
    Enabled,
    Disabled,
    ReadWrite,
    ReadOnly,
    Checked,
    Default,
    Indeterminate,
    Required,
    Optional,
    Valid,
    Invalid,
    UserValid,
    UserInvalid,
    InRange,
    OutOfRange,
    PlaceholderShown,
    Autofill,

    // Display / top-layer / HTML element state (CSS Selectors Level 4)
    PopoverOpen,
    Modal,
    Fullscreen,
    Open,
    Defined,
    PictureInPicture,

    // Tree-structural
    Root,
    Scope,
    Empty,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    NthChild(NthExpr, Option<SelectorList>),
    NthLastChild(NthExpr, Option<SelectorList>),
    NthOfType(NthExpr),
    NthLastOfType(NthExpr),

    // Linguistic
    Lang(String),
    Dir(Direction),

    // Functional
    Is(SelectorList),
    Not(SelectorList),
    Where(SelectorList),
    Has(Vec<RelativeSelector>),

    /// One that Chrome knows but that no element here is ever in, such as
    /// `:playing`, or `:host` outside of a shadow tree.
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Ltr,
    Rtl,
}

/// An+B expression for `:nth-child`, `:nth-of-type`, etc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NthExpr {
    pub a: i32,
    pub b: i32,
}

impl NthExpr {
    /// Check if index (1-based) matches this An+B expression.
    pub fn matches(&self, index: i32) -> bool {
        // The numbers of a page may be as large as an `i32` can be.
        let (a, diff) = (i64::from(self.a), i64::from(index) - i64::from(self.b));
        match a {
            0 => diff == 0,
            _ => diff % a == 0 && diff / a >= 0,
        }
    }
}

/// A relative selector (used in `:has()`).
#[derive(Debug, Clone, PartialEq)]
pub struct RelativeSelector {
    pub combinator: Option<Combinator>,
    pub selector: Selector,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PseudoElement {
    Before,
    After,
    FirstLine,
    FirstLetter,
    Placeholder,
    Selection,
    Part(Vec<String>),
    Slotted(Box<Selector>),
    /// Another one without arguments, such as `::-webkit-scrollbar`.
    Custom(String),
    /// Another one with arguments, such as `::highlight(x)`.
    Function(String),
}

/// Specificity as (a, b, c) per Selectors §17.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Specificity {
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

impl Specificity {
    pub fn new(a: u32, b: u32, c: u32) -> Self {
        Self { a, b, c }
    }

    pub fn max(self, other: Self) -> Self {
        if self >= other { self } else { other }
    }
}

impl std::ops::Add for Specificity {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self {
            a: self.a + rhs.a,
            b: self.b + rhs.b,
            c: self.c + rhs.c,
        }
    }
}

impl std::ops::AddAssign for Specificity {
    fn add_assign(&mut self, rhs: Self) {
        self.a += rhs.a;
        self.b += rhs.b;
        self.c += rhs.c;
    }
}
