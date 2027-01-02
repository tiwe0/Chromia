use super::*;

#[test]
fn nesting_without_end_takes_no_stack() {
    let levels = [
        "(",
        "[",
        "{",
        "f(",
        "a{",
        "a{b:(",
        "a{b:{",
        "@media x{",
        "@media x{a{",
        "@x (",
        // Brackets that nothing closes, as the wrong ones come.
        "(}",
        "(]",
        "[)",
        "[}",
        "{)",
        "{]",
        "f(]",
        "f(}",
        "a{b:(}",
        "a{b:f(]",
        "@x (}",
    ];
    for level in levels {
        let css = format!("a{{b:c}}{}", level.repeat(100_000));
        let (stylesheet, _) = Parser::parse_stylesheet(&css);
        assert!(!stylesheet.rules.is_empty(), "{level}");
        let css = format!("a:b;{}", level.repeat(100_000));
        let (declarations, _) = Parser::parse_declaration_list(&css);
        assert!(!declarations.is_empty(), "{level}");
    }
}

#[test]
fn css_goes_on_behind_what_is_nested_too_deep() {
    for (opening, closing) in [("(f([", "]))"), ("(}f(])[)", "]))")] {
        let deep = format!("{}1{}", opening.repeat(1000), closing.repeat(1000));
        let css = format!("a{{b:{deep};c:d}}e{{f:g}}");
        let (stylesheet, _) = Parser::parse_stylesheet(&css);
        let [Rule::Qualified(first), Rule::Qualified(_)] = &stylesheet.rules[..] else {
            panic!("two rules: {:?}", stylesheet.rules.len());
        };
        assert_eq!(first.declarations.len(), 2, "{opening}");
    }
}

#[test]
fn rules_within_rules_take_linear_time() {
    let start = std::time::Instant::now();
    let rules = |level: &str| format!("a{{{}", level.repeat(3_000));
    for css in [
        rules("a:b{"),
        rules("a:b{c:d;"),
        rules("a:{b:"),
        rules("a:{} b{"),
        rules("a:{b:{} c"),
        // Only what stands behind the block tells that it is no value.
        format!("a{{b:{{@media c{{{}}}}} d}}", "e{f:g}".repeat(50_000)),
    ] {
        let (stylesheet, _) = Parser::parse_stylesheet(&css);
        assert_eq!(stylesheet.rules.len(), 1, "{css:.20}");
    }
    assert!(start.elapsed().as_secs() < 20);
}

/// Not even its tokens, of which each takes more than the text.
#[test]
fn nothing_is_kept_of_a_long_sheet() {
    let css = "a{b:c}@media d{e{f:g}}".repeat(1_000);
    let mut parser = Parser::new(&css);
    let mut count = 0;
    while parser.next_rule(true).is_some() {
        count += 1;
        assert!(parser.tokens.len() < 50, "{}", parser.tokens.len());
    }
    assert_eq!(count, 2_000);
}

#[test]
fn a_rule_within_a_rule_is_no_declaration() {
    let css = "a{b:hover{c:d} e:f;--x:y{z} w;g:{h} i;j:{k}}l{m:n}";
    let (stylesheet, _) = Parser::parse_stylesheet(css);
    let [Rule::Qualified(first), Rule::Qualified(_)] = &stylesheet.rules[..] else {
        panic!("two rules: {:?}", stylesheet.rules.len());
    };
    let names: Vec<&str> = first.declarations.iter().map(|d| d.name).collect();
    assert_eq!(names, ["e", "--x", "j"]);
    let Rule::Qualified(nested) = &first.rules[0] else {
        panic!("a rule");
    };
    assert_eq!(nested.text, "b:hover");
}

#[test]
fn rules_know_what_is_written() {
    let css = " li:nth-child( 2n+1 ), [a='\"x\"'] /* y */{b:c}@supports selector(a:nth-child(n+3)) {d{e:f}}";
    let (stylesheet, _) = Parser::parse_stylesheet(css);
    let [Rule::Qualified(first), Rule::At(second)] = &stylesheet.rules[..] else {
        panic!("two rules: {:?}", stylesheet.rules.len());
    };
    assert_eq!(first.text, "li:nth-child( 2n+1 ), [a='\"x\"'] /* y */");
    assert_eq!(second.text, " selector(a:nth-child(n+3)) ");
}

#[test]
fn declarations_know_what_is_written() {
    let css = "a : b(c) /* ; */;d:e!important;f:{g;h}; i:";
    let (declarations, _) = Parser::parse_declaration_list(css);
    let texts: Vec<&str> = declarations.iter().map(|d| d.text).collect();
    assert_eq!(
        texts,
        ["a : b(c) /* ; */", "d:e!important", "f:{g;h}", "i:"]
    );
}

#[test]
fn parse_simple_rule() {
    let (stylesheet, errors) = Parser::parse_stylesheet("h1 { color: red; }");
    assert!(errors.is_empty());
    assert_eq!(stylesheet.rules.len(), 1);
    match &stylesheet.rules[0] {
        Rule::Qualified(qr) => {
            assert_eq!(qr.declarations.len(), 1);
            assert_eq!(qr.declarations[0].name, "color");
            assert!(!qr.declarations[0].important);
        }
        _ => panic!("Expected qualified rule"),
    }
}

#[test]
fn parse_important() {
    let (stylesheet, _) = Parser::parse_stylesheet("h1 { color: red !important; }");
    match &stylesheet.rules[0] {
        Rule::Qualified(qr) => {
            assert!(qr.declarations[0].important);
        }
        _ => panic!(),
    }
}

#[test]
fn parse_at_rule_media() {
    let (stylesheet, errors) = Parser::parse_stylesheet("@media screen { h1 { color: red; } }");
    assert!(errors.is_empty());
    assert_eq!(stylesheet.rules.len(), 1);
    match &stylesheet.rules[0] {
        Rule::At(at) => {
            assert_eq!(at.name, "media");
            assert!(at.block.is_some());
            match at.block.as_ref().unwrap() {
                Block::RuleList(rules) => {
                    assert_eq!(rules.len(), 1);
                }
                _ => panic!("Expected rule list"),
            }
        }
        _ => panic!("Expected at-rule"),
    }
}

#[test]
fn parse_at_rule_import() {
    let (stylesheet, _) = Parser::parse_stylesheet("@import url(\"style.css\");");
    match &stylesheet.rules[0] {
        Rule::At(at) => {
            assert_eq!(at.name, "import");
            assert!(at.block.is_none()); // statement at-rule
        }
        _ => panic!(),
    }
}

#[test]
fn parse_nested_rule() {
    let (stylesheet, errors) =
        Parser::parse_stylesheet(".card { color: black; &:hover { color: blue; } }");
    assert!(errors.is_empty(), "errors: {:?}", errors);
    match &stylesheet.rules[0] {
        Rule::Qualified(qr) => {
            assert_eq!(qr.declarations.len(), 1);
            assert_eq!(qr.declarations[0].name, "color");
            assert_eq!(qr.rules.len(), 1);
            match &qr.rules[0] {
                Rule::Qualified(nested) => {
                    assert_eq!(nested.declarations.len(), 1);
                    assert_eq!(nested.declarations[0].name, "color");
                }
                _ => panic!("Expected nested qualified rule"),
            }
        }
        _ => panic!(),
    }
}

#[test]
fn parse_nested_media() {
    let (stylesheet, _) = Parser::parse_stylesheet(
        ".card { color: black; @media (width > 768px) { padding: 2rem; } }",
    );
    match &stylesheet.rules[0] {
        Rule::Qualified(qr) => {
            assert_eq!(qr.declarations.len(), 1);
            assert_eq!(qr.rules.len(), 1);
            match &qr.rules[0] {
                Rule::At(at) => {
                    assert_eq!(at.name, "media");
                }
                _ => panic!(),
            }
        }
        _ => panic!(),
    }
}

#[test]
fn parse_multiple_declarations() {
    let (stylesheet, _) = Parser::parse_stylesheet("h1 { color: red; font-size: 2em; margin: 0; }");
    match &stylesheet.rules[0] {
        Rule::Qualified(qr) => {
            assert_eq!(qr.declarations.len(), 3);
            assert_eq!(qr.declarations[0].name, "color");
            assert_eq!(qr.declarations[1].name, "font-size");
            assert_eq!(qr.declarations[2].name, "margin");
        }
        _ => panic!(),
    }
}

#[test]
fn parse_declaration_list_inline() {
    let (decls, _) = Parser::parse_declaration_list("color: red; font-size: 16px");
    assert_eq!(decls.len(), 2);
    assert_eq!(decls[0].name, "color");
    assert_eq!(decls[1].name, "font-size");
}

#[test]
fn parse_at_layer() {
    let (stylesheet, _) = Parser::parse_stylesheet("@layer base, components, utilities;");
    match &stylesheet.rules[0] {
        Rule::At(at) => {
            assert_eq!(at.name, "layer");
            assert!(at.block.is_none()); // statement form
        }
        _ => panic!(),
    }
}

#[test]
fn parse_empty_stylesheet() {
    let (stylesheet, errors) = Parser::parse_stylesheet("");
    assert!(errors.is_empty());
    assert!(stylesheet.rules.is_empty());
}

#[test]
fn parse_empty_rule() {
    let (stylesheet, _) = Parser::parse_stylesheet("h1 {}");
    match &stylesheet.rules[0] {
        Rule::Qualified(qr) => {
            assert!(qr.declarations.is_empty());
            assert!(qr.rules.is_empty());
        }
        _ => panic!(),
    }
}

#[test]
fn error_recovery_unclosed_rule() {
    let (stylesheet, _) = Parser::parse_stylesheet("h1 { color: red; h2 { font-size: 1em; }");
    // Should still parse something without panicking
    assert!(!stylesheet.rules.is_empty());
}

#[test]
fn parse_custom_property() {
    let (stylesheet, _) = Parser::parse_stylesheet(":root { --color: red; }");
    match &stylesheet.rules[0] {
        Rule::Qualified(qr) => {
            assert_eq!(qr.declarations.len(), 1);
            assert_eq!(qr.declarations[0].name, "--color");
        }
        _ => panic!(),
    }
}

#[test]
fn parse_function_in_value() {
    let (stylesheet, _) = Parser::parse_stylesheet("h1 { color: rgb(255, 0, 0); }");
    match &stylesheet.rules[0] {
        Rule::Qualified(qr) => {
            assert_eq!(qr.declarations.len(), 1);
            // The value should contain a function
            let has_fn = qr.declarations[0]
                .value
                .iter()
                .any(|v| matches!(v, ComponentValue::Function(f) if f.name == "rgb"));
            assert!(has_fn, "Expected rgb function in value");
        }
        _ => panic!(),
    }
}
