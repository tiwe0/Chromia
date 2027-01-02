// The texts of `@supports` rules, and whether what is inside applies.
(() => {
  const preludes = [
    '(color:red)',
    "(content: 'a')",
    '(content: "a")',
    "(background: url('x.png'))",
    '(background: url( x.png ))',
    "selector([a='b'])",
    'selector(a>b)',
    ' (color:red)  and  (  color : blue )  ',
    '(color:red)\n\tor\n(nothing:at all)',
    '/* a */ (content:/* b */ "a")/* c */',
    'not (color:red)',
    'NOT (nothing:at all)',
    '((color:red))',
    '(--x: {a:b})',
    '(content: "\\41")',
    "(content: 'a  b\\\n c')",
    '(color:/**//**/red)',
    '(color:red',
  ];
  const p = document.body.appendChild(document.createElement('p'));
  const answers = {};
  for (const prelude of preludes) {
    const style = document.createElement('style');
    style.textContent = `@supports ${prelude} { p { width: 1px } }`;
    document.head.append(style);
    const rule = style.sheet.cssRules[0];
    const applies = getComputedStyle(p).width === '1px';
    answers[prelude] = rule ? [applies, rule.conditionText, rule.cssText] : null;
    style.remove();
  }
  return JSON.stringify(answers);
})()
