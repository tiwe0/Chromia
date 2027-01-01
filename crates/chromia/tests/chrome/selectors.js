// Which selectors are valid, and what they match.
(() => {
  const page = document.createElement('div');
  page.id = 'page';
  page.innerHTML = `
    <section id="s1" class="box first" data-x="one two" lang="en-GB" title="Héllo">
      <h2 id="h1">Title</h2>
      <p id="p1" class="a">one <b id="b1">bold</b> <i id="i1" class="a b">italic</i></p>
      <p id="p2" class="b" data-x="one-two" hidden>two</p>
      <p id="p3" class="a b c" data-x=""></p>
      <ul id="u1"><li id="l1"></li><li id="l2" class="a"></li><li id="l3"><a id="a1" href="#p1"></a></li><li id="l4" class="a"></li><li id="l5" class="b a"></li></ul>
    </section>
    <section id="s2" class="box" lang="fr" dir="rtl">
      <a id="a2" href="/x"><img id="m1" alt=""></a>
      <a id="a3">no address</a>
      <div id="d1"><div id="d2"><span id="n1" class="1a -x --y _z a:b"></span></div><!-- c --></div>
      <div id="d3"> </div>
      <div id="d4">text</div>
      <x-thing id="x1"></x-thing>
      <svg id="g1" viewBox="0 0 1 1"><a id="g2" href="#"></a><linearGradient id="g3"></linearGradient></svg>
      <button id="日本" class="日本" type="button"></button>
    </section>`;
  document.body.append(page);

  const simple = [
    '*', 'p', 'P', '#p1', '#P1', '.a', '.A', '.a.b', '.b.a', 'p.a', 'p#p1.a', '#p1#p1', '#p1#p2',
    '.a, .b', '.a,.b', ' .a ', '.a , .b', 'p,p', '#日本', '.日本', '.-x', '.--y', '._z', '.a\\:b',
    '.\\31 a', '#\\70 1', '\\70', 'linearGradient', 'lineargradient', 'LINEARGRADIENT', 'x-thing',
    'svg a', 'nothing', '#page', 'html', 'body', 'head *',
  ];
  const attributes = [
    '[hidden]', '[data-x]', '[DATA-X]', '[data-x=""]', '[data-x="one two"]', "[data-x='one two']",
    '[data-x=one]', '[data-x=ONE]', '[data-x~=one]', '[data-x~="one two"]', '[data-x~=""]',
    '[data-x|=one]', '[data-x|="one"]', '[data-x^=one]', '[data-x^=""]', '[data-x$=two]',
    '[data-x$=""]', '[data-x*="e t"]', '[data-x*=""]', '[data-x="ONE TWO" i]', '[data-x="ONE TWO"i]',
    '[data-x="ONE TWO" I]', '[data-x="ONE TWO" s]', '[data-x="one two" s]', '[data-x="one two" x]',
    '[ data-x ]', '[ data-x = "one two" ]', '[data-x = one-two]', '[data-x~ =one]', '[data-x=1]',
    '[data-x="1"]', '[data-x!=one]', '[data-x=]', '[=one]', '[]', '[data-x', '[data-x="one two"',
    '[data-x="one two', '[data-x=one-two i', '[data-x][hidden]', '[data-x],[hidden]', 'p[class]',
    '[class] [class]', '[*|data-x]', '[|data-x]', '[x|data-x]', '[title="H\\e9llo"]', '[title=Héllo]',
    '[dir=RTL]', '[lang=EN-gb]', '[type=BUTTON]', '[class=A]', '[viewBox]', '[viewbox]', '[data-x "one"]',
  ];
  const combinators = [
    'section p', 'section > p', 'section>p', 'section  >  p', 'p > b', 'section > b', 'h2 + p',
    'h2+p', 'p + p', 'p ~ p', 'p~p', 'h2 ~ p', 'p + ul', 'b ~ i', 'b + i', 'section section',
    'section + section', 'section ~ section > a', 'div div span', 'div > div > span', 'div + div',
    'div + div + div', 'body > div section > ul > li > a', '> p', 'p >', '+ p', '~ p', 'p > > b',
    'p + > b', 'p > + b', 'p >> b', 'p >>> b', 'p /deep/ b', 'p || b', 'p | b', 'p, > b',
    'section\tp', 'section\np', 'section\fp', 'section\u00a0p', 'section /**/ p', 'section/**/p',
    'section/* > */>/**/p', '/* x */ p', 'p/* x',
  ];
  const broken = [
    '', ' ', ',', 'p,', ',p', 'p,,b', 'p, ,b', 'p]', 'p)', 'p}', '(p)', '[p', 'p{}', '{p}', 'p;',
    'p!', 'p@b', '@p', 'p%', '%', 'p "b"', '"p"', '1', 'p 1', '1p', '.1a', '#1a', '#', '.', '..a',
    '. a', '# p1', 'p*', '*p', '**', 'pp', '#p1p', '.a p', '.ap', '[hidden]p', ':empty p', ':emptyp',
    'p\\', 'p.', 'p#', 'p:', 'p::', '$p', 'p$', 'p=b', '<p>', 'p/b', 'p\\0', '-', '--', '-p', '--p',
    'url(p)', 'f(p)', '&', '& p', 'p &', '&p', 'p&', '.a&', '&.a', '& > &', '!p', 'p !important',
    '<!-- p', 'p -->', 'U+26', 'p\u0000', '~', '*|*', '*|p', '|p', '|*', 'x|p', '*|', '|',
  ];
  const nth = [
    '(1)', '(2)', '(0)', '(-1)', '(+2)', '(odd)', '(even)', '(ODD)', '(n)', '(N)', '(-n)', '(+n)', '(2n)',
    '(2n+1)', '(2n + 1)', '( 2n + 1 )', '(2n+ 1)', '(2n +1)', '(2n-1)', '(2n - 1)', '(2n- 1)',
    '(2n -1)', '(n+2)', '(-n+2)', '(-n + 2)', '(-2n+5)', '(+2n+1)', '(0n+2)', '(3n)', '(n-1)',
    '(-n-1)', '(2N+1)', '(2n+0)', '(+ 2n)', '(- n)', '(2 n)', '(2n + -1)', '(2n + +1)', '(2n 1)',
    '(1.5)', '(1n+1.5)', '()', '( )', '(a)', '(2n+)', '(2n of)', '(of .a)', '(odd of .a)', '(1 of .a)',
    '(2n+1 of .a, .b)', '(even of li.a)', '(1 of :not(.a))', '(1 of :is(.b, :not(.a)))', '(1 of > a)',
    '(1 of :x)', '(1 of ::before)', '(1 of .a', '(1', '(n+1of .a)', '(1 OF .a)', '(1 of.a)', '("1")',
  ];
  const classes = [
    ':first-child', ':FIRST-child', ':last-child', ':only-child', ':first-of-type', ':last-of-type',
    ':only-of-type', ':empty', ':root', ':scope', ':link', ':any-link', ':visited', ':target', ':hover',
    ':active', ':focus', ':focus-within', ':focus-visible', ':defined', ':not(:defined)', ':x', ':-x',
    ':--x', ':first-child()', ':empty(p)', ': empty', 'p :empty', 'p: empty', ':open', ':closed',
    ':modal', ':fullscreen', ':-webkit-full-screen', ':popover-open', ':picture-in-picture',
    ':playing', ':paused', ':muted', ':seeking', ':buffering', ':stalled', ':volume-locked',
    ':dir(ltr)', ':dir(rtl)', ':dir(x)', ':dir()', ':dir("ltr")', 'section:lang(en)', ':lang(en)', ':lang(EN)',
    'section:lang("en")', 'section:lang(en, fr)', 'section:lang(en-GB)', 'section:lang("*-GB")',
    'section:lang(e)', ':lang()', ':lang(1)', ':host', ':host(p)', ':host-context(p)', ':state(x)',
    ':state()', ':future', ':past', ':current', ':local-link', ':target-within', ':target-current',
    ':blank', ':window-inactive', ':horizontal', ':corner-present', ':-webkit-any(p, b)',
    ':-webkit-any-link', ':-webkit-autofill', ':autofill', ':-webkit-drag', ':-moz-any(p)', ':matches(p)',
    ':contains(one)', ':has-slotted', ':heading', ':heading(2)', ':active-view-transition',
    ':user-valid', ':user-invalid', ':xr-overlay', ':first', ':left', ':selected', ':visible', ':eq(1)',
  ];
  const functions = [
    ':not(p)', 'li:not(.a)', 'li:not(.a, .b)', 'li:not(.a):not(.b)', 'section > :not(p)', 'p:not(section p)',
    'p:not(section > p)', 'p:not(h2 + p)', 'li:not(:not(.a))', 'li:not(:first-child, :last-child)',
    ':not()', ':not( )', ':not(:x)', ':not(::before)', ':not(> p)', ':not(p', ':not(p,)', ':not(,p)',
    ':not("p")', ':not(*)', ':not(p):not(:not(.a))', ':NOT(p)',
    ':is(p)', ':is(p, b)', ':is(section, div) > p', ':is(section > p, b)', ':is(h2 + p)', ':is()',
    ':is( )', ':is(:x)', ':is(:x, p)', ':is(p, :x)', ':is(p,,b)', ':is(p,)', ':is(,p)', ':is(1, p)',
    ':is(> p)', ':is(> p, b)', ':is(::before, b)', ':is(p', ':is(p b', ':is(:not(.a), .b)',
    'li:is(:not(.a), .b)', 'li:is(.b, :not(.a))', ':is(:is(:is(b)))', ':is(p):is(.a)', 'p:is(.a', ':is(p)b',
    ':where(p, b)', ':where()', ':where(:x, b)', ':where(section) :where(p)',
    ':has(b)', ':has(> b)', ':has(>b)', 'p:has(b)', 'section:has(> ul > li > a)', 'section:has(ul a)',
    'h2:has(+ p)', 'p:has(+ p)', 'p:has(~ ul)', 'h2:has(~ ul a)', 'h2:has(+ p > b)', 'p:has(+ p + p)',
    'section:has(b, img)', 'section:has(> b, > ul)', 'li:has(a)', 'li:not(:has(a))', 'li:is(:has(a), .b)',
    'section:has(b):has(ul)', 'section:has(:not(p))', ':has()', ':has( )', ':has(>)', ':has(> )',
    ':has(:x)', ':has(b, :x)', ':has(b,)', ':has(:has(b))', ':has(:is(:has(b)))', ':has(:not(:has(b)))',
    ':has(::before)', ':has(> > b)', ':has(b >)', ':has(b', 'section:has(:scope)', 'section:has(:scope > p)',
    'section:has(section > p)', 'section:has(body p)', 'li:has(+ li.a)', 'li:has(+ li + li.a)',
    'ul:has(li:first-child)', 'ul:has(> li:nth-child(5))', ':is(p:has(b), i)', ':HAS(b)',
  ];
  const elements = [
    '::before', 'p::before', 'p:before', ':after', ':first-line', ':first-letter', '::first-line',
    '::first-letter', ':selection', '::selection', '::placeholder', '::marker', '::backdrop',
    '::file-selector-button', '::part(x)', '::part()', '::slotted(p)', '::slotted(p b)', '::slotted()',
    '::cue', '::cue(b)', '::x', '::-webkit-x', '::-webkit-scrollbar', '::-moz-x', '::-internal-x',
    '::before::after', '::before::marker', '::before:hover', '::before.a', '::before p', '::before > p',
    'p::before, b', '::highlight(x)', '::highlight()', '::view-transition', '::view-transition-group(*)',
    '::details-content', '::checkmark', '::picker(select)', '::picker-icon', '::scroll-marker',
    '::scroll-button(*)', '::column', '::target-text', '::search-text', '::spelling-error',
    '::grammar-error', '::BEFORE', ':: before', '::before()', '*::before', 'p::before b',
  ];
  const all = [
    ...simple, ...attributes, ...combinators, ...broken, ...classes, ...functions, ...elements,
    ...nth.map(argument => `li:nth-child${argument}`),
    ...['(1)', '(2n+1)', '(odd of .a)', '(1 of .a)'].flatMap(argument => [
      `li:nth-last-child${argument}`, `section > :nth-of-type${argument}`,
      `section > :nth-last-of-type${argument}`,
    ]),
  ];

  const answers = {};
  for (const selector of all) {
    let answer;
    try {
      const found = [...document.querySelectorAll(selector)];
      answer = found.length > 15
        ? `${found.length} elements`
        : found.map(element => element.id || element.localName).join(' ');
    } catch (error) {
      answer = `${error.name}: ${error.message}`;
    }
    answers[JSON.stringify(selector)] = answer;
  }

  // The selectors that mean other elements in a style sheet than in a query.
  const styled = [document.documentElement, document.body, page, ...page.querySelectorAll('*')];
  answers['others in a style sheet'] = all.filter(selector => {
    const style = document.createElement('style');
    style.textContent = `${selector}{order:7}`;
    document.head.append(style);
    let found = [];
    try {
      found = [...document.querySelectorAll(selector)];
    } catch {
      // Then there is no such rule.
    }
    const is_other = styled.some(element =>
      (getComputedStyle(element).order === '7') !== found.includes(element));
    style.remove();
    return is_other;
  });

  // The start of a query is `:scope`, and ancestors outside of it count.
  const start = document.getElementById('s1');
  for (const selector of [':scope', ':scope > p', ':scope p b', 'section p', 'body p', ':scope + section', '& > p']) {
    answers[`from a section: ${selector}`] =
      [...start.querySelectorAll(selector)].map(element => element.id).join(' ');
  }
  for (const selector of [':scope', '.a', 'section > p', ':scope > b', ':scope:has(b)', 'li']) {
    const p1 = document.getElementById('p1');
    answers[`a paragraph matches ${selector}`] = p1.matches(selector);
    answers[`closest ${selector}`] = p1.closest(selector)?.id ?? null;
  }
  for (const [what, ask] of Object.entries({
    'matches': () => page.matches('p['),
    'closest': () => page.closest(':x'),
    'querySelector': () => page.querySelector('p >'),
    'fragment': () => document.createDocumentFragment().querySelector(''),
    'nothing': () => document.querySelector(),
    'null': () => document.querySelector(null),
  })) {
    try {
      answers[`error of ${what}`] = String(ask());
    } catch (error) {
      answers[`error of ${what}`] = `${error.name}: ${error.message}`;
    }
  }
  page.remove();
  return JSON.stringify(answers);
})()
