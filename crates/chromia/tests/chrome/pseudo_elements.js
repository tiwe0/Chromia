// Which pseudo-elements are valid, and what may stand behind each of them.
(() => {
  const isValid = selector => {
    try {
      document.querySelector(selector);
      return true;
    } catch {
      return false;
    }
  };
  const elements = [
    'after', 'backdrop', 'before', 'checkmark', 'column', 'cue', 'details-content',
    'file-selector-button', 'first-letter', 'first-line', 'grammar-error', 'interest-button', 'marker',
    'permission-icon', 'picker-icon', 'placeholder', 'scroll-marker', 'scroll-marker-group',
    'search-text', 'select-listbox', 'selection', 'spelling-error', 'target-text', 'view-transition',
    '-webkit-scrollbar', '-webkit-scrollbar-thumb', '-webkit-scrollbar-track',
    '-webkit-scrollbar-track-piece', '-webkit-scrollbar-button', '-webkit-scrollbar-corner',
    '-webkit-scrollbar-x', '-webkit-resizer', '-webkit-input-placeholder', '-webkit-x', 'part(x)',
    'slotted(p)', 'highlight(x)', 'cue(p)', 'picker(select)', 'scroll-button(*)',
    'view-transition-group(x)', 'view-transition-group-children(x)', 'view-transition-image-pair(x)',
    'view-transition-new(x)', 'view-transition-old(x)',
  ];
  const classes = [
    '-webkit-any-link', '-webkit-autofill', '-webkit-drag', '-webkit-full-page-media',
    '-webkit-full-screen', '-webkit-full-screen-ancestor', 'active', 'active-view-transition', 'after',
    'any-link', 'autofill', 'before', 'buffering', 'checked', 'corner-present', 'current', 'decrement',
    'default', 'defined', 'disabled', 'double-button', 'empty', 'enabled', 'end', 'first-child',
    'first-letter', 'first-line', 'first-of-type', 'focus', 'focus-visible', 'focus-within',
    'fullscreen', 'future', 'granted', 'horizontal', 'host', 'hover', 'in-range', 'increment',
    'indeterminate', 'interest-source', 'interest-target', 'invalid', 'last-child', 'last-of-type',
    'link', 'modal', 'muted', 'navigation-source', 'no-button', 'only-child', 'only-of-type', 'open',
    'optional', 'out-of-range', 'past', 'paused', 'picture-in-picture', 'placeholder-shown', 'playing',
    'popover-open', 'read-only', 'read-write', 'required', 'root', 'scope', 'seeking', 'single-button',
    'stalled', 'start', 'target', 'target-after', 'target-before', 'target-current', 'unbounded',
    'user-invalid', 'user-valid', 'valid', 'vertical', 'visited', 'volume-locked', 'window-inactive',
    'xr-overlay', 'dir(ltr)', 'lang(x)', 'is(p)', 'is()', 'is(:hover)', 'where(p)', 'not(p)',
    'not(:hover)', 'not(:is(p))', 'has(p)', 'has(:hover)', 'nth-child(1)', 'nth-of-type(1)', 'state(x)',
    'host(p)', 'host-context(p)', '-webkit-any(p)', '-webkit-any(:hover)',
    'active-view-transition-type(x)', 'x',
  ];
  const others = [' p', ' ', '>p', ' ::before', '.a', '#a', '[a]', '*', '&', '|p', ',p'];
  const inFunctions = ['is', 'where', 'not', 'has', 'host', 'slotted', 'nth-child', '-webkit-any'];

  const answers = {};
  const list = (all, selector) => all.filter(item => isValid(selector(item))).join(' ');
  for (const element of elements) {
    answers[`::${element}`] = [
      isValid(`::${element}`), isValid(`:${element}`), isValid(`p::${element.toUpperCase()}`),
      isValid(`::${element}()`),
      list(classes, next => `::${element}:${next}`),
      list(elements, next => `::${element}::${next}`),
      others.filter(next => isValid(`::${element}${next}`)),
    ];
  }
  answers['in functions'] = inFunctions.map(name => {
    const argument = name === 'nth-child' ? '1 of ::before' : '::before';
    return [name, isValid(`:${name}(${argument})`), isValid(`::${name}(${argument})`)];
  });
  for (const argument of ['', ' ', '*', 'x', ' x ', 'x y', 'x,y', '.x', '*.x', 'x.y.z', 'x .y', '"x"', '1',
    'select', 'SELECT', 'up', 'down', 'left', 'right', 'block-start', 'inline-end', 'next', 'prev', 'auto',
    'p b', 'p > b', 'p,b', ':hover', ':is(p b)', 'p.a:not(b)']) {
    const functions = [...new Set(elements.filter(name => name.includes('(')))];
    answers[`(${argument})`] = functions.map(name => name.split('(')[0])
      .filter(name => isValid(`::${name}(${argument})`)).join(' ');
  }
  answers.classes = list(classes, name => `:${name}`);
  answers['classes in CSS.supports'] = list(classes, name => '').length + classes
    .filter(name => isValid(`:${name}`) !== CSS.supports(`selector(:${name})`)).join(' ');
  for (const selector of ['p', 'p, b', '', ' p ', ':is(p)', ':is()', ':is(:x)', ':is(p, :x)', ':where(::before)',
    ':not(:is(:x))', ':nth-child(1 of :is(:x))', '::before', ':before', '::x', '> p', '&', 'p >', '[a', ':is(p']) {
    answers[`CSS.supports selector(${selector})`] = CSS.supports(`selector(${selector})`);
  }
  return JSON.stringify(answers);
})()
