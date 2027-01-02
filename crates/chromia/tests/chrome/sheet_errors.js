// What an error in a style sheet costs: only what it stands in, and never the
// rules that come after it.
(() => {
  const names = {red: '255,0,0', blue: '0,0,255', lime: '0,255,0', navy: '0,0,128', black: '0,0,0'};
  const color = element => {
    const value = getComputedStyle(element).color;
    const numbers = names[value] ?? value.replace(/[^\d,]/g, '');
    return Object.keys(names).find(name => names[name] === numbers) ?? value;
  };
  const page = document.createElement('div');
  page.innerHTML = '<p class="a">1</p><p class="b">2</p><p class="c">3</p>';
  document.body.append(page);
  const [a, b, c] = page.children;
  const answers = {};

  const after = '.b{color:red}.c{color:lime}';
  for (const start of [
    // Declarations
    '.a{*zoom:1}', '.a{color:blue;*zoom:1}', '.a{*zoom:1;color:blue}', '.a{*display:inline;*zoom:1;}',
    '.a{_height:1px;color:blue}', '.a{#color:red;color:blue}', '.a{color:blue;.zoom:1}', '.a{color:blue;;}',
    '.a{;color:blue}', '.a{color:blue;foo}', '.a{foo;color:blue}', '.a{color blue}', '.a{color=blue;}',
    '.a{&}', '.a{>}', '.a{[x]}', '.a{"x";color:blue}', '.a{+color:blue}', '.a{~color:blue;}', '.a{:hover}',
    '.a{!color:blue;color:navy}', '.a{-:1;color:blue}', '.a{1:1;color:blue}', '.a{a:b:c;color:blue}',
    '.a{a:hover;color:blue}', '.a{color:blue;/* no end */*zoom:1}', '.a{color:blue\\9;}',
    '.a{behavior:url(#default#VML);color:blue}',
    '.a{filter:progid:DXImageTransform.Microsoft.gradient(startColorstr="#1",endColorstr="#2",GradientType=0);color:blue}',
    '.a{width:expression(document.body.clientWidth > 800 ? "800px" : "auto");color:blue}',
    '.a{color:blue;@foo}', '.a{color:blue;@foo bar;}', '.a{@foo;color:blue}', '.a{@foo{x:y}color:blue}',
    // Brackets
    '.a{top:(;color:blue)}', '.a{top:(};color:blue)}', '.a{top:(];color:navy);color:blue}',
    '.a{top:[);color:navy];color:blue}', '.a{top:f(}{)};color:navy);color:blue}', '.a{top:);color:blue}',
    '.a{top:];color:blue}', '.a{top:(});color:blue}', '.a{top:url(x y);color:blue}',
    '.a{content:"x\n;color:navy}', '.a{content:"}";color:blue}', '.a[x="}"]{color:navy}',
    // Ends of lines
    '.\\61\n{color:blue}', '.\\61\r{color:blue}', '.\\61\r\n{color:blue}', '.\\61\f{color:blue}',
    '.\\61\r\n\r\n{color:blue}', '.\\61\r\n.x{color:navy}', '[class="\\\r\na"]{color:blue}',
    '[class="\\61\r\n"]{color:blue}', '[class="\\\fa"]{color:blue}', '[class="\r\na"]{color:navy}',
    // Blocks as values
    '.a{--x:{color:navy};color:blue}', '.a{--x:y{color:navy}z;color:blue}', '.a{--x:};color:blue}',
    '.a{color:{blue};color:navy}', '.a{x:{};color:blue}', '.a{x:y{};color:blue}', '.a{x:{} y;color:blue}',
    '.a{x:{}{};color:blue}', '.a{{color:navy};color:blue}', '.a{}{color:navy}',
    // Rules
    '.a{color:blue};', '.a{color:blue}}', '.a{color:blue}]', '.a{color:blue})', ';.a{color:blue}',
    '}.a{color:blue}', '.a,{color:navy}', '.a>{color:navy}', '.a;.b{color:navy}', '.a;{color:navy}',
    '{color:navy}', '{}', '<!-- .a{color:blue} -->', '<!--.a{color:blue}-->', '.a<!--{color:navy}',
    '--x:y{color:navy}', '--x:{color:navy}', 'x:y{color:navy}', '.a /* x */ {color:blue}', '.a/**/{color:blue}',
    // At-rules
    '@media screen{.a{color:blue};}', '@media screen{.a{color:blue}foo}', '@media screen{.a{color:blue}}}',
    '@media screen{;.a{color:blue}}', '@media screen{color:navy}', '@media screen{color:navy;.a{color:blue}}',
    '@media screen{--x:y{color:navy}}', '@media screen{@foo}', '@media screen{@foo;.a{color:blue}}',
    '@media screen;', '@media screen', '@media{.a{color:blue}}', '@media (x{.a{color:navy}}){.a{color:blue}}',
    '@supports (color:red){.a{color:blue};}', '@supports (color:red){foo}',
    '@supports selector(a:nth-child(2n+1)){.a{color:blue}}', '@supports selector(a:nth-child(2n1)){.a{color:navy}}',
    '@supports not selector(:x){.a{color:blue}}', '@supports (color:red)and (color:red){.a{color:blue}}',
    '@font-face{font-family:x;*src:url(x)}', '@font-face{font-family:x;src:url(x)}', '@font-face;',
    '@keyframes k{from{*zoom:1}to{color:red}}', '@keyframes k{from{color:red};to{color:red};}',
    '@keyframes k{x}', '@page{*margin:0}', '@page{@top-left{content:"x"}}', '@foo', '@foo;', '@foo{}',
    '@foo bar{.a{color:navy}}', '@foo (;){}', '@foo };', '@layer x;', '@layer x,y;', '@layer x{.a{color:blue};}',
    '@import "data:text/css,";', '@charset "utf-8";', '@namespace "x";', '@;', '@ foo;', '@1{}',
  ]) {
    const style = document.createElement('style');
    style.textContent = `${start}${after}`;
    document.head.append(style);
    answers[start] = [a, b, c].map(color).join(' ');
    style.remove();
  }
  for (const text of [
    '*zoom:1;color:blue', 'foo;color:blue', 'color:blue;*zoom:1', '}color:navy', 'color:blue}', ';color:blue',
    '#x;color:blue', 'color:blue;}color:navy', '{color:navy}color:blue', 'x{color:navy}color:blue', 'color:{blue}',
    '@foo;color:blue', '@foo{x:y}color:blue', 'color:blue;/*', 'color:blue;--x:{', 'top:(;color:navy',
  ]) {
    page.insertAdjacentHTML('beforeend', `<p style="${text}">4</p>`);
    answers[`style="${text}"`] = color(page.lastChild);
    page.lastChild.remove();
  }
  page.remove();
  return JSON.stringify(answers);
})()
