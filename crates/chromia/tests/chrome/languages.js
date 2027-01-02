// The language and the direction of elements, as `:lang()` and `:dir()` see them.
(() => {
  const page = document.createElement('div');
  page.innerHTML = `
    <p id="plain">a</p>
    <p id="rtl" dir="rtl"><b id="in-rtl">a</b><i id="ltr-in-rtl" dir="LTR"><u id="deep">a</u></i></p>
    <p id="invalid" dir="x">a</p>
    <p id="empty" dir="">a</p>
    <div dir="RtL" id="capitals"><p id="invalid-in-rtl" dir="x"></p><p id="auto-empty-in-rtl" dir="auto"></p></div>
    <p id="auto-hebrew" dir="auto">1 + 1, \u05d0 a</p>
    <p id="auto-arabic" dir="auto">\u0628<b id="in-auto">a</b></p>
    <p id="auto-latin" dir="auto">1 a \u05d0</p>
    <p id="auto-numbers" dir="auto">1 2 3</p>
    <p id="auto-nested" dir="auto"><b><i>\u05d0</i></b></p>
    <p id="auto-skips" dir="auto"><bdi>\u05d0</bdi><script type="x">\u05d0</script><style>/*\u05d0*/</style><b dir="ltr">\u05d0</b><textarea>\u05d0</textarea>a</p>
    <p id="auto-skips-to-rtl" dir="auto"><bdi>a</bdi><b dir="ltr">a</b>\u05d0</p>
    <p id="auto-comment" dir="auto"><!-- \u05d0 -->a</p>
    <p><bdi id="bdi">\u05d0</bdi><bdi id="bdi-latin">a</bdi></p>
    <p dir="rtl"><bdi id="bdi-in-rtl">a</bdi><bdi id="bdi-empty-in-rtl"></bdi></p>
    <div dir="rtl">
      <input id="input"><input id="tel" type="tel"><input id="tel-rtl" type="tel" dir="rtl">
      <input id="input-auto" dir="auto" value="a"><input id="input-auto-rtl" dir="auto" value="\u05d0">
      <input id="input-auto-empty" dir="auto"><textarea id="area" dir="auto">\u05d0</textarea>
      <input id="tel-auto" type="tel" dir="auto" value="\u05d0"><input id="check-auto" type="checkbox" dir="auto" value="\u05d0">
      <svg id="svg"><text id="svg-text" dir="ltr">a</text></svg>
    </div>
    <svg id="svg-dir" dir="rtl"><g id="in-svg"></g></svg>
    <div id="host" dir="rtl" lang="he"></div>

    <p id="lang" lang="en-US"><b id="in-lang">a</b><i id="no-lang" lang="">a</i></p>
    <p id="lang-capitals" lang="EN">a</p>
    <p id="lang-long" lang="en-Latn-US">a</p>
    <p id="lang-other" lang="eng">a</p>
    <p id="lang-space" lang=" en">a</p>
    <p id="lang-underscore" lang="en_US">a</p>
    <p id="xml-lang" xml:lang="en">a</p>
    <svg lang="en"><g id="svg-lang"></g><g id="svg-xml-lang" xml:lang="fr" lang="en"></g></svg>`;
  const host = page.querySelector('#host');
  host.attachShadow({mode: 'open'}).innerHTML = '<p id="in-shadow">a</p><slot></slot>';
  const script = document.createElementNS('http://www.w3.org/2000/svg', 'g');
  script.id = 'set-by-script';
  script.setAttributeNS('http://www.w3.org/XML/1998/namespace', 'xml:lang', 'en');
  page.append(script);
  document.body.append(page);

  const selectors = [
    ':dir(rtl)', ':dir(ltr)', ':DIR(RTL)', ':lang(en)', ':lang(EN)', ':lang(en-US)', ':lang(en-us)',
    ':lang(en-)', ':lang(he)', ':lang(fr)', ':not(:lang(en))',
    '[dir=rtl] :dir(ltr)',
  ];
  const answers = {};
  const describe = elements => elements.map(element => element.id).filter(Boolean).join(' ');
  for (const selector of selectors) {
    answers[selector] = describe([...page.querySelectorAll(selector)]);
    answers[`${selector} in a shadow tree`] = describe([...host.shadowRoot.querySelectorAll(selector)]);
  }
  document.documentElement.dir = 'rtl';
  answers['a page from right to left'] = [
    document.documentElement.matches(':dir(rtl)'), page.querySelector('#plain').matches(':dir(rtl)'),
    document.createElement('p').matches(':dir(rtl)'), document.createElement('p').matches(':dir(ltr)'),
  ];
  document.documentElement.removeAttribute('dir');
  page.remove();
  answers['a tree outside of the page'] = [
    page.querySelector('#in-rtl').matches(':dir(rtl)'), page.querySelector('#plain').matches(':dir(ltr)'),
    page.querySelector('#in-lang').matches(':lang(en)'),
  ];
  return JSON.stringify(answers);
})()
