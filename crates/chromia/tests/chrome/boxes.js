// What a declaration does to a box that has a border of 7px and a content of
// 20 by 10px. One that is not valid changes nothing.
(() => {
  document.body.style = 'margin:0;--w:1px;--s:solid;--c:red';
  document.body.innerHTML = '<div style="width:600px;height:400px;position:relative"><div id="box"></div></div>';
  const box = document.getElementById('box');
  box.innerHTML = '<div style="width:20px;height:10px"></div>';
  const answers = {};
  const ask = (declaration) => {
    const style = document.createElement('style');
    style.textContent = `#box{position:absolute;border:7px solid}\n#box{${declaration}}`;
    document.head.append(style);
    answers[declaration] = [box.offsetWidth, box.offsetHeight, box.offsetLeft, box.offsetTop].join(' ');
    style.remove();
  };

  for (const border of [
    '1px solid red', 'red solid 1px', '2px dashed', 'solid', '3px', 'red', 'none', 'hidden 4px', '0 solid',
    'solid 5px #00f', '1px solid#000', '1px/**/solid', '/**/2px/**/solid/**/', '2PX SOLID RED',
    'thin double', 'medium groove currentcolor', 'thick solid rgb(1,2,3)', '.5em solid', '6px solid!important',
    '1px solid var(--none, red)', '1px 2px solid', 'solid dashed', '1px/2px solid', '1px solid, 2px',
    'none,', '1px solid red,', '1px solid , ', '1px solid,,', ',1px solid', ',', '1px, solid', '1px,solid,red', '1px,,solid',
    '(1px) solid', '"a" solid', 'url(x) solid', '5 solid', '10% solid', '1px solid {}', '', '-1px solid', '1dvw', '1px solid red 2px',
    'var(--w) solid red', 'var(--w) solid var(--c)', 'solid var(--c)', '2px solid var(--c)', 'var(--w) none var(--c)',
    'var(--c) solid 2px', 'rgb(1,2,3) solid', 'var(--w) var(--s) var(--c)', '2px var(--s) red', 'max(1px, .5px) solid red',
  ]) ask(`border:${border}`);
  for (const side of ['top', 'right', 'bottom', 'left']) {
    ask(`border-${side}:1px solid`);
    ask(`border-${side}:none`);
    ask(`border-${side}:1px/2px solid`);
    ask(`border-${side}:1px solid,`);
    ask(`border-${side}:1px, solid`);
    ask(`border-${side}:var(--w) solid var(--c)`);
    ask(`border-${side}-width:2px`);
    ask(`border-${side}-width:2px 3px`);
    ask(`border-${side}-width:var(--w)`);
    ask(`border-${side}-width:-2px`);
    ask(`border-${side}-style:none`);
    ask(`border-${side}-style:none none`);
  }
  for (const width of [
    '1px', '1px 2px', '1px 2px 3px', '1px 2px 3px 4px', '1px 2px 3px 4px 5px', 'thin thick', '0',
    '1px/2px', '1px,2px', '1px red', '5', '1px solid', '', '-1px', '2px -1px',
    'var(--w)', '0 0 var(--w)', 'var(--w) 2px', '2px var(--w) 3px', '0 max(1px, .5px)',
  ]) ask(`border-width:${width}`);
  for (const style of [
    'none', 'none solid', 'solid none solid none', 'hidden', 'DOTTED', 'none 1px', 'none/none', 'none,none',
    'foo', 'solid solid solid solid solid', '', 'var(--s)', 'none var(--s)', 'var(--s) none none', 'none foo',
  ]) ask(`border-style:${style}`);

  for (const value of [
    '10px', '0', '5', '-7px', '10%', 'auto', '1in', '+4px', '.5in', '1e2px', '1E1PX', '4 px', '3px 4px', '1px/2px',
    'url(a)', '"10px"', '(10px)', '10px,', '10px!important', '10px ! important', '10px\r\n!important',
    '/**/10px/**/', '#123', '',
  ]) {
    ask(`left:${value}`);
    ask(`margin-top:${value}`);
  }
  for (const value of [
    '1px', '1px 2px', '1px 2px 3px', '1px 2px 3px 4px', '1px 2px 3px 4px 5px', 'auto', '1px,2px', '1px / 2px', '5', '',
  ]) {
    ask(`inset:${value}`);
    ask(`margin:${value}`);
    ask(`padding:${value}`);
  }

  // Large numbers end somewhere, they do not make a declaration invalid.
  for (const value of ['1e30px', '1e99px', '1e999px', `1${'0'.repeat(400)}px`, `${'9'.repeat(40)}px`]) {
    ask(`width:${value}`);
    ask(`max-width:${value}`);
    ask(`margin-left:-${value}`);
  }
  for (const value of ['1e-99px', '1e-999px', `0.${'0'.repeat(400)}1px`, '1e0px', '1e+1px', '1e']) ask(`width:${value}`);

  // Units that are as long as another one in a window without bars
  const widthOf = (value) => {
    box.style.width = value;
    const { width } = box.getBoundingClientRect();
    box.style.width = '';
    return width;
  };
  for (const [common, ...units] of [
    ['vw', 'svw', 'lvw', 'dvw', 'vi', 'svi', 'lvi', 'dvi', 'cqw', 'cqi'],
    ['vh', 'svh', 'lvh', 'dvh', 'vb', 'svb', 'lvb', 'dvb', 'cqh', 'cqb'],
    ['vmin', 'svmin', 'lvmin', 'dvmin'],
    ['vmax', 'svmax', 'lvmax', 'dvmax'],
  ]) {
    const expected = widthOf(`50${common}`);
    for (const unit of units) answers[`1${unit} is 1${common}`] = widthOf(`50${unit}`) === expected && expected > 100;
  }

  // Ends of lines and of the sheet
  ask('width\r\n:\r\n30px\r\n\r\n;\r\nheight:\f40px');
  ask('width:30px;\r\rheight:40px');
  ask('width:30px;height:40px');
  ask('wid\\\r\nth:30px;height:40px');
  ask('width:30px\\\r\n;height:40px');
  ask('w\\69 dth:30px');
  ask('w\\69\r\ndth:30px');
  ask('width:30\\70\r\nx');
  return JSON.stringify(answers);
})()
