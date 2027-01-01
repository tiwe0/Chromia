// What `innerText` gives for pieces of markup.
(() => {
  const cases = {
    "plain": "Hello <b>big</b>  world",
    "blocks": "<div>a</div><div>b</div>",
    "nested blocks": "<div><div>a</div></div><div><div>b</div>c</div>",
    "paragraphs": "<p>a</p><p>b</p>c",
    "p div": "<p>a</p><div>b</div><p>c</p>",
    "br": "a<br>b<br><br>c",
    "br spaces": "a <br> b",
    "br end": "<div>a<br></div><div>b</div>",
    "spaces between inline": "<b>a </b> <i> b</i>",
    "space at block edges": "<div> a </div> <div> b </div>",
    "inline block": "a <span style='display:inline-block'> b </span> c",
    "inline block glued": "a<span style='display:inline-block'> b </span>c",
    "inline block with block": "a<span style='display:inline-block'><div>b</div><div>c</div></span>d",
    "buttons": "<button>One</button><button>Two</button>",
    "buttons spaced": "<button> One </button> <button> Two </button>",
    "img": "a <img> b",
    "img glued": "a<img alt=x>b",
    "input": "a <input value=v> b",
    "flex row": "<div style='display:flex'><span>a</span><span>b</span></div>c",
    "flex nested": "<div style='display:flex'><span>$1</span><button>Add</button></div>",
    "flex text": "<div style='display:flex'>x<span>a</span>y</div>",
    "inline flex": "a<span style='display:inline-flex'><b>b</b><i>c</i></span>d",
    "grid": "<div style='display:grid'><a>a</a> <a>b</a></div>",
    "float": "<span style='float:left'>a</span>b",
    "absolute": "a<span style='position:absolute'>b</span>c",
    "fixed": "a<span style='position:fixed'>b</span>c",
    "relative": "a<span style='position:relative'>b</span>c",
    "contents": "<div style='display:contents'>a</div><div style='display:contents'>b</div>",
    "hidden": "a<span hidden>b</span>c",
    "display none": "a<span style='display:none'>b</span>c",
    "display none in a rule": "<style>.n{display:none}</style>a<span class=n>b</span>c",
    "visibility hidden": "a<span style='visibility:hidden'>b</span>c",
    "visibility hidden block": "a<div style='visibility:hidden'>b</div>c",
    "visibility hidden child": "<div style='visibility:hidden'>a<span style='visibility:visible'>b</span></div>",
    "visibility collapse": "a<span style='visibility:collapse'>b</span>c",
    "opacity": "a<span style='opacity:0'>b</span>c",
    "zero size": "a<div style='width:0;height:0;overflow:hidden'>b</div>c",
    "pre": "<pre>  a\n   b\n</pre>c",
    "pre lead": "<pre>\n\na\n</pre>c",
    "pre wrap": "<div style='white-space:pre-wrap'> a  b\n c </div>d",
    "pre line": "<div style='white-space:pre-line'> a  b\n  c </div>d",
    "nowrap": "<div style='white-space:nowrap'> a  b\n c </div>d",
    "code inline pre": "a <code style='white-space:pre'> b  c </code> d",
    "nbsp": "a&nbsp;&nbsp;b &nbsp; c",
    "upper": "<span style='text-transform:uppercase'>abc ß</span>",
    "capitalize": "<span style='text-transform:capitalize'>hello wORLD foo-bar</span>",
    "lower inherit": "<div style='text-transform:lowercase'>ABC <b>DEF</b></div>",
    "table": "<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>",
    "table sections": "<table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr><tr><td>3</td><td>4</td></tr></tbody></table>z",
    "table caption": "<table><caption>Cap</caption><tr><td>1</td><td>2</td></tr></table>",
    "table space": "<table> <tr> <td> 1 </td> <td> 2 </td> </tr> </table>",
    "table empty cell": "<table><tr><td></td><td>2</td><td></td></tr><tr><td>x</td></tr></table>",
    "table block in cell": "<table><tr><td><div>1</div><div>2</div></td><td>3</td></tr></table>",
    "table p in cell": "<table><tr><td><p>1</p></td><td>3</td></tr></table>",
    "css table": "<div style='display:table'><div style='display:table-row'><div style='display:table-cell'>a</div><div style='display:table-cell'>b</div></div></div>",
    "list": "<ul><li>a</li><li>b</li></ul>c",
    "list nested": "<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>",
    "dl": "<dl><dt>t</dt><dd>d</dd></dl>",
    "headings": "<h1>T</h1><p>x</p><h2>U</h2>y",
    "hr": "a<hr>b",
    "select": "a<select><option>x</option><option selected>y</option></select>b",
    "select group": "<select><optgroup label=G><option>x</option><option>y</option></optgroup></select>",
    "textarea": "a<textarea>t</textarea>b",
    "svg text": "a<svg><title>T</title><text>s</text></svg>b",
    "noscript": "a<noscript>n</noscript>b",
    "script": "a<script type=x>n</script>b",
    "style": "a<style>n{}</style>b",
    "template": "a<template>n</template>b",
    "details closed": "<details><summary>s</summary>body</details>z",
    "details open": "<details open><summary>s</summary>body</details>z",
    "dialog closed": "a<dialog>d</dialog>b",
    "dialog open": "a<dialog open>d</dialog>b",
    "iframe": "a<iframe>f</iframe>b",
    "video": "a<video>f</video>b",
    "canvas": "a<canvas>f</canvas>b",
    "object": "a<object>f</object>b",
    "wbr": "a<wbr>b",
    "empty blocks": "a<div></div><div> </div>b",
    "empty p": "a<p></p>b",
    "comment": "a<!-- x --> b",
    "whitespace only": "  \n ",
    "leading block": "\n <div>\n  a\n </div>\n",
    "ruby": "<ruby>漢<rp>(</rp><rt>kan</rt><rp>)</rp></ruby>",
    "legend": "<fieldset><legend>L</legend>x</fieldset>",
    "label input": "<label>Name <input></label><label>Age <input></label>",
    "link list": "<nav><a>Home</a><a>About</a></nav>",
    "li inline": "<ul><li style='display:inline'>a</li><li style='display:inline'>b</li></ul>",
    "span block": "<span style='display:block'>a</span><span style='display:block'>b</span>",
    "div inline": "<div style='display:inline'>a</div><div style='display:inline'>b</div>",
    "important": "<style>.i{display:none!important}</style>a<span class=i style='display:inline'>b</span>c",
    "q": "<q>a</q>",
    "zero width space": "a\u200bb",
    "line break in pre": "<pre>a\r\nb</pre>",
    "tab": "a\t\tb",
    "form feed": "a\fb",
    "chinese with a line break": "<div>中文\n字</div>",
    "chinese with a space": "<div>中 文</div>",
    "fullwidth": "a\u3000 b",
    "pre br": "<pre>a<br>b\n</pre>c",
    "pre trailing blank": "<pre>a\n\n</pre>c",
    "pre only newlines": "x<pre>\n\n</pre>y",
    "br only block": "a<div><br></div>b",
    "p br": "<p>a<br></p><p>b</p>",
    "inline with block": "<span>a<div>b</div>c</span>d",
    "float block": "<div style='float:left'>a</div><div>b</div>",
    "absolute in a flex box": "<div style='display:flex'><b>a</b><b style='position:absolute'>b</b></div>",
    "trailing space inline": "<div>a <b></b></div>b",
    "space across": "<div><span>a </span><span> </span><span> b</span></div>",
    "nbsp edges": "<div>&nbsp;a&nbsp;</div>b",
    "td only": "<table><tr><td>a</td></tr></table><table><tr><td>b</td></tr></table>",
    "row with text around": "x<table><tr><td>a</td></tr></table>y",
    "meter": "a<meter>m</meter>b<progress>p</progress>c",
    "marquee center": "<center>a</center>b",
    "row after block cell": "<table><tr><td><div>1</div></td></tr><tr><td>2</td></tr></table>",
    "hidden gap": "a <span style='visibility:hidden'>b</span> c",
    "img after block": "<div>a</div><img> b",
    "img block": "a<img style='display:block'>b",
    "img between blocks": "<div>a</div><img><div>b</div>",
    "flex space": "<div style='display:flex'> <span>a</span> <span>b</span> </div>",
    "flex contents": "<div style='display:flex'><div style='display:contents'><span>a</span><span>b</span></div></div>",
    "p contents": "<p style='display:contents'>a</p>b",
    "p inline": "<p style='display:inline'>a</p>b",
    "p inline block": "x <p style='display:inline-block'>a</p> b",
    "sticky": "a<b style='position:sticky'>b</b>c",
    "media off": "<style>@media (max-width:100px){.m{display:none}}</style><span class=m>a</span>b",
    "media on": "<style>@media (min-width:100px){.m{display:none}}</style><span class=m>a</span>b",
    "specificity": "<style>#i{display:none}.s{display:inline}</style><span id=i class=s>a</span>b",
    "child combinator": "<style>.p>.c{display:none}</style><div class=p><span class=c>a</span><b><span class=c>b</span></b></div>",
    "descendant": "<style>.p .c{display:none}</style><div class=p><span class=c>a</span><b><span class=c>b</span></b></div>c",
    "sibling": "<style>.p + .c{display:none}</style><i class=p>a</i><i class=c>b</i><i class=c>c</i>",
    "nth": "<style>i:nth-child(even){display:none}</style><i>a</i><i>b</i><i>c</i>",
    "not": "<style>i:not(.k){display:none}</style><i>a</i><i class=k>b</i>",
    "attr": "<style>[data-off=yes]{display:none}</style><i data-off=yes>a</i><i data-off=no>b</i>",
    "visibility inherit": "<style>.v{visibility:hidden}.w{visibility:inherit}</style><div class=v><span class=w>a</span></div>b",
    "visibility class": "<style>.v{visibility:hidden}.w{visibility:visible}</style><div class=v>x<span class=w>a</span></div>b",
    "display revert": "<div style='display:revert'>a</div>b",
    "display initial": "<div style='display:initial'>a</div>b",
    "display inherit": "<div style='display:block'><i style='display:inherit'>a</i>b</div>",
    "white space in a rule": "<style>.k{white-space:pre}</style><div class=k>a  b</div>",
    "text transform in a rule": "<style>.u{text-transform:uppercase}</style><b class=u>a<i style='text-transform:none'>b</i></b>",
    "float in a rule": "<style>.f{float:right}</style><b class=f>a</b>b",
    "nested table": "<table><tr><td><table><tr><td>1</td><td>2</td></tr></table></td><td>3</td></tr></table>",
    "colgroup": "<table><colgroup><col></colgroup><tr><td>1</td><td>2</td></tr></table>",
    "button blocks": "<button><div>a</div><div>b</div></button>",
    "link block": "<a style='display:block'>a</a><a style='display:block'>b</a>",
    "capitalize more": "<span style='text-transform:capitalize'>f<b>oo</b> (bar) it's</span><span style='text-transform:capitalize'> x</span>",
    "capitalize blocks": "<div style='text-transform:capitalize'><div>aa</div><div>bb</div></div>",
    "paragraphs in a list": "<ul><li><p>a</p></li><li><p>b</p></li></ul>",
    "hidden flex": "<style>.f{display:flex}</style><div class=f hidden>a</div>b",
    "hidden until found": "a<div hidden=until-found>x</div>b",
    "checkbox": "<label><input type=checkbox> Yes</label>",
    "svg gap": "a <svg></svg> b",
    "textarea gap": "a <textarea>x</textarea> b",
    "select gap": "a <select></select> b",
    "webkit box": "<div style='display:-webkit-box'>a <b>b</b></div>c",
    "inline block empty": "a <span style='display:inline-block'></span> b",
    "inline block only space": "a<span style='display:inline-block'> </span>b",
    "nested inline block": "<span style='display:inline-block'>a <span style='display:inline-block'>b </span></span> c",
    "pre in inline": "x <span style='white-space:pre'>\n</span> y",
    "pre wrap edges": "<div style='white-space:pre-wrap'>\n  a\n</div>",
    "br only": "<br>",
    "br first": "<br>a",
    "br between blocks": "<div>a</div><br><div>b</div>",
    "two br end": "<div>a<br><br></div><div>b</div>",
    "rows without table": "<div style='display:table-row'><b style='display:table-cell'>a</b><b style='display:table-cell'>b</b></div><div style='display:table-row'><b style='display:table-cell'>c</b></div>",
    "cells only": "<b style='display:table-cell'>a</b><b style='display:table-cell'>b</b>",
    "row group space": "<table><tbody> <tr><td>a</td></tr> </tbody> <tbody> <tr><td>b</td></tr></tbody></table>",
    "flex cell": "<table><tr><td style='display:flex'>a</td><td>b</td></tr></table>",
    "hidden row": "<table><tr><td>a</td></tr><tr style='display:none'><td>b</td></tr><tr><td>c</td></tr></table>",
    "hidden last row": "<table><tr><td>a</td></tr><tr style='display:none'><td>b</td></tr></table>z",
    "hidden last cell": "<table><tr><td>a</td><td style='display:none'>b</td></tr></table>",
    "visibility hidden p": "a<p style='visibility:hidden'>b</p>c",
    "hidden option": "<select><option hidden>x</option><option>y</option></select>",
    "em space": "a\u2003 \u2003b",
    "entity mix": "&lt;a&gt; &amp; &quot;b&quot;",
  };
  const out = {};
  const host = document.body.appendChild(document.createElement('div'));
  for (const [title, markup] of Object.entries(cases)) {
    host.innerHTML = markup;
    out[title] = host.innerText;
  }

  // The element itself, and where it is.
  const of = (title, markup, pick = (root) => root.firstElementChild) => {
    host.innerHTML = markup;
    out[title] = pick(host).innerText;
  };
  const byId = (id) => () => document.getElementById(id);
  of('of a hidden element', '<div hidden> a <b hidden>b</b>\n c</div>');
  of('in a hidden element', '<div hidden><p id=x> a <i>b</i></p></div>', byId('x'));
  of('of an invisible element', '<div style="visibility:hidden">a<b style="visibility:visible">b</b></div>');
  of('of a paragraph', '<p>a</p>b');
  of('of a cell', '<table><tr><td>a</td><td id=x> b </td></tr></table>', byId('x'));
  of('of a row', '<table><tr id=x><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>', byId('x'));
  of('of a table', '<table><caption>c</caption><tr><td>a</td></tr></table>');
  of('of an element in an inherited style', '<pre>a <b id=x>  b  </b></pre>', byId('x'));
  of('of an inline element', '<div> a <b id=x> b </b> c </div>', byId('x'));
  of('of a script', '<script type=x> a </script>');
  of('of a style sheet', '<style> a {} </style>');
  of('of a template', '<template>a</template>');
  of('of a text field', '<textarea> a </textarea>');
  of('of an option', '<select><option id=x> a  b </option></select>', byId('x'));
  of('of an option in a list', '<select size=3><option id=x> a  b </option></select>', byId('x'));
  of('of a selection', '<select><option> a  b </option><option>c</option></select>');
  of('of a closed details element', '<details><summary>s</summary>a</details>');
  of('in a closed details element', '<details><summary>s</summary><p id=x> a <b hidden>b</b></p></details>', byId('x'));
  of('of an element that waits for a search', '<div hidden=until-found>a</div>');
  of('in an element that waits for a search', '<div hidden=until-found><p id=x>a</p></div>', byId('x'));
  of('of a fallback', '<canvas> a <b id=x> b  c </b></canvas>', byId('x'));
  out['outside of the page'] = Object.assign(document.createElement('div'), { innerHTML: ' a <p>b</p><b hidden>c</b>' }).innerText;
  const other = document.implementation.createHTMLDocument('');
  other.body.innerHTML = ' a <p>b</p><b hidden>c</b>';
  out['in another document'] = other.body.innerText;
  out['of the document'] = (host.innerHTML = '<p>a</p>', document.documentElement.innerText);
  out['outerText'] = (host.innerHTML = '<div>a<br>b</div>', host.firstChild.outerText);

  // Shadow trees.
  const shadow = (title, light, tree, pick = (root) => root.firstElementChild) => {
    host.innerHTML = light;
    host.firstElementChild.attachShadow({ mode: 'open' }).innerHTML = tree;
    out[title] = pick(host).innerText;
  };
  shadow('host without a slot', '<div>a<b>b</b></div>', 'c');
  shadow('host with a slot', '<div>a<b>b</b></div>', '<p>c</p><slot></slot>');
  shadow('host with a named slot', '<div>a<b slot=x>b</b><i slot=y>c</i></div>', '<slot name=x></slot>');
  shadow('around a host', '<div>a</div>b', 'c', (root) => root);
  shadow('around a host with a slot', '<div>a</div>b', 'c<slot></slot>', (root) => root);
  shadow('child of a host without a slot', '<div><p id=x> a <i hidden>b</i></p></div>', 'c', byId('x'));
  shadow('child of a host in a slot', '<div><p id=x> a <i hidden>b</i></p></div>', '<slot></slot>', byId('x'));
  shadow('child of a host in a hidden slot', '<div><p id=x> a <i hidden>b</i></p></div>', '<div hidden><slot></slot></div>', byId('x'));
  shadow('child of a host in an invisible slot', '<div><p id=x> a </p></div>', '<div style="visibility:hidden"><slot></slot></div>', byId('x'));
  shadow('inside', '<div>a</div>', '<style>b{display:none}</style><p> c <b>d</b><slot></slot></p>', (root) => root.firstElementChild.shadowRoot.querySelector('p'));
  shadow('styles of the slot', '<div>a<b>b</b></div>', '<p style="text-transform:uppercase"><slot></slot></p>');
  shadow('styles of a flex box around the slot', '<div><i>a</i><b>b</b></div>', '<p style="display:flex"><slot></slot></p>');
  shadow('two slots of one name', '<div>a</div>', '<p hidden><slot></slot></p><p><slot></slot></p>');
  shadow('nested', '<div>a</div>', '<section id=n><i>c<slot></slot></i></section>', (root) => {
    const host = root.firstElementChild;
    host.shadowRoot.getElementById('n').attachShadow({ mode: 'open' }).innerHTML = '<p style="text-transform:uppercase"><slot></slot></p>';
    return host;
  });
  shadow('nested, without a slot', '<div>a</div>', '<section id=n><i>c<slot></slot></i></section>', (root) => {
    const host = root.firstElementChild;
    host.shadowRoot.getElementById('n').attachShadow({ mode: 'open' }).innerHTML = 'd';
    return host;
  });
  shadow('fallback that shows', '<div><b slot=x>a</b></div>', '<p> c <slot>d</slot></p>', (root) => root.firstElementChild.shadowRoot.querySelector('p'));
  shadow('inside a hidden host', '<div hidden>a</div>', '<p> c <b hidden>d</b></p>', (root) => root.firstElementChild.shadowRoot.querySelector('p'));
  shadow('rules of the page inside', '<div></div><style>p{display:none}</style>', '<p> c <b hidden>d</b></p>', (root) => root.firstElementChild.shadowRoot.querySelector('p'));

  return JSON.stringify(out);
})()
