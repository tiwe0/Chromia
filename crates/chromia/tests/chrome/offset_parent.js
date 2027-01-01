// The `offsetParent` of elements.
(() => {
  const out = {};
  const host = document.body.appendChild(document.createElement('div'));
  const of = (title, markup, tree) => {
    host.innerHTML = markup;
    if (tree !== undefined) host.querySelector('#host').attachShadow({ mode: 'open' }).innerHTML = tree;
    const parent = (document.getElementById('x') ?? host.querySelector('#host').shadowRoot.getElementById('x')).offsetParent;
    out[title] = parent && (parent.id || parent.localName);
  };
  of('plain', '<div><p id=x></p></div>');
  for (const position of ['static', 'relative', 'absolute', 'fixed', 'sticky']) {
    of(`${position} around`, `<div id=p style="position:${position}"><p><b id=x></b></p></div>`);
    of(`${position}`, `<div id=p style="position:relative"><b id=x style="position:${position}"></b></div>`);
  }
  of('position in a rule', '<style>#p{position:relative}</style><div id=p><p><b id=x></b></p></div>');
  of('fixed in a rule', '<style>.f{position:fixed}</style><b id=x class=f></b>');
  for (const tag of ['td', 'th']) of(`in ${tag}`, `<table><tr><${tag} id=p><b id=x></b></${tag}></tr></table>`);
  of('in a table, outside of a cell', '<table id=p><caption id=x></caption></table>');
  of('a cell', '<table id=p><tr><td id=x></td></tr></table>');
  of('absolute in a cell', '<table><tr><td id=p><b id=x style="position:absolute"></b></td></tr></table>');
  of('relative in a cell', '<table><tr><td id=p><b id=x style="position:relative"></b></td></tr></table>');
  of('hidden', '<div><p id=x hidden></p></div>');
  of('in a hidden element', '<div hidden><p id=x></p></div>');
  of('display none', '<div style="display:none"><p id=x></p></div>');
  of('display none in a rule', '<style>.n{display:none}</style><div class=n><p id=x></p></div>');
  of('display contents', '<div style="position:relative" id=p><b id=x style="display:contents"></b></div>');
  of('in display contents', '<div style="display:contents;position:relative" id=p><b id=x></b></div>');
  of('invisible', '<div style="visibility:hidden"><b id=x></b></div>');
  of('in a closed details element', '<details><summary>s</summary><b id=x></b></details>');
  of('in the summary', '<details id=p style="position:relative"><summary><b id=x></b></summary></details>');
  of('an option', '<select style="position:relative" id=p><option id=x></option></select>');
  of('in a shadow tree', '<div id=host></div>', '<b id=x></b>');
  of('in a shadow tree with a position', '<div id=host></div>', '<div id=p style="position:relative"><b id=x></b></div>');
  of('in a shadow tree of a host with a position', '<div id=host style="position:relative"></div>', '<b id=x></b>');
  of('in a slot', '<div id=host><b id=x></b></div>', '<div style="position:relative"><slot></slot></div>');
  of('without a slot', '<div id=host><b id=x></b></div>', 'a');
  const at = (title, element) => { out[title] = element.offsetParent && element.offsetParent.localName; };
  at('the root', document.documentElement);
  at('the body', document.body);
  at('the head', document.head);
  at('a child of the body', host);
  at('outside of the page', document.createElement('div'));
  return JSON.stringify(out);
})()
