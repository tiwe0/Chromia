// What `getComputedStyle()` gives for a zero, for transparent colors and for
// margins that depend on what is around the element.
(() => {
  const answers = {};
  const style = document.createElement('style');
  document.head.append(style);
  const around = document.createElement('div');
  around.id = 'around';
  around.innerHTML = '<p id=p>x</p>';
  document.body.append(around);
  const p = document.getElementById('p');

  const ask = (rules, ...names) => {
    style.textContent = `body { margin: 0 } #around { width: 800px } ${rules}`;
    const computed = getComputedStyle(p);
    for (const name of names) answers[`${rules} ${name}`] = computed.getPropertyValue(name);
  };
  const askP = (declarations, ...names) => ask(`#p { ${declarations} }`, ...names);

  // Zeros that are lengths, and zeros that are numbers.
  for (const name of [
    'background-position', 'background-size', 'block-size', 'border-left-width', 'border-radius', 'border-spacing',
    'border-top-left-radius', 'bottom', 'column-gap', 'column-rule-width', 'column-width', 'flex-basis', 'font-size', 'gap',
    'grid-auto-rows', 'grid-template-columns', 'height', 'inline-size', 'inset', 'inset-inline-start', 'left', 'letter-spacing',
    'line-height', 'margin', 'margin-inline-start', 'margin-top', 'max-height', 'max-width', 'min-height', 'min-width',
    'outline-offset', 'outline-width', 'padding', 'padding-inline-start', 'padding-top', 'perspective', 'right', 'row-gap',
    'scroll-margin-top', 'scroll-padding-top', 'shape-margin', 'stroke-dashoffset', 'stroke-width', 'text-decoration-thickness',
    'text-indent', 'text-underline-offset', 'top', 'vertical-align', 'width', 'word-spacing',
    'animation-iteration-count', 'flex-grow', 'flex-shrink', 'opacity', 'order', 'scale', 'tab-size', 'z-index', '--length',
  ]) askP(`position: absolute; ${name}: 0`, name);
  for (const zero of ['-0', '+0', '0.0', '.0', '0e3', '00']) askP(`margin-top: ${zero}`, 'margin-top');

  // Shorthands.
  askP('margin: 0', 'margin', 'margin-top', 'margin-left');
  askP('padding: 0 10px', 'padding', 'padding-top', 'padding-left');
  askP('border: 0', 'border-top-width', 'border-top-style');
  askP('border: 0 solid transparent', 'border-top-width', 'border-top-style', 'border-top-color');
  askP('position: absolute; inset: 0 5px', 'top', 'left');
  askP('display: grid; gap: 0 5px', 'row-gap', 'column-gap', 'gap');
  askP('flex: 1 1 0', 'flex-basis', 'flex-grow');

  // Colors.
  askP('background: none', 'background-color');
  askP('background: transparent', 'background-color');
  for (const name of [
    'background-color', 'border-left-color', 'caret-color', 'color', 'fill', 'outline-color', 'stroke',
    'text-decoration-color', '--color',
  ]) askP(`${name}: Transparent`, name);

  // Margins.
  const sides = ['margin-top', 'margin-right', 'margin-bottom', 'margin-left', 'margin'];
  askP('margin: 0 auto; width: 100px', ...sides);
  askP('margin: 0 0 0 auto; width: 100px', ...sides);
  askP('margin: 0 auto', ...sides);
  askP('margin: 1% 2% 3% 4%', ...sides);
  askP('margin: 1em 2em', ...sides);
  askP('margin: -5px -1%', ...sides);
  askP('margin: 1% auto; display: none', ...sides);
  ask('#around { display: flex; height: 100px } #p { margin: auto; width: 100px; height: 20px }', ...sides);
  ask('#around { display: flex } #p { margin: 0 0 0 auto; width: 100px }', ...sides);
  ask('#around { position: relative } #p { position: absolute; left: 0; right: 0; width: 100px; margin: 0 auto }', ...sides);
  ask('#around { display: none } #p { margin: 1% auto }', ...sides);
  return JSON.stringify(answers);
})()
