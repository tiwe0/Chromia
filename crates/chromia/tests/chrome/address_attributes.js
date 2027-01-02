// What scripts read from attributes that hold an address, for some values.
(() => {
  const out = {};
  const here = location.origin;
  const short = (u) => typeof u === 'string' ? u.replaceAll(here, '') : typeof u;
  const cases = [['a', 'href'], ['area', 'href'], ['link', 'href'], ['base', 'href'], ['img', 'src'], ['img', 'longDesc'], ['img', 'lowsrc'], ['script', 'src'], ['iframe', 'src'], ['iframe', 'longDesc'],
    ['frame', 'src'], ['source', 'src'], ['video', 'src'], ['video', 'poster'], ['audio', 'src'], ['embed', 'src'], ['object', 'data'], ['object', 'codeBase'], ['input', 'src'], ['input', 'formAction'],
    ['button', 'formAction'], ['form', 'action'], ['track', 'src'], ['q', 'cite'], ['blockquote', 'cite'], ['ins', 'cite'], ['del', 'cite'], ['portal', 'src'], ['body', 'background']];
  const read = (tag, name, value) => {
    const e = document.createElement(tag);
    if (value !== undefined) e.setAttribute(name, value);
    return short(e[name]);
  };
  history.replaceState(null, '', '/a/b?q#f');
  const values = [undefined, '', '  ', 'x', ' y ', '#z', 'HTTP://Ex.ample', 'mailto:a@b', 'javascript:1 2'];
  for (const [tag, name] of cases) {
    out[`${tag}.${name}`] = values.map((value) => read(tag, name, value));
    out[`${tag}.${name} invalid`] = read(tag, name, 'http://[');
  }
  return JSON.stringify(out, null, 1);
})()
