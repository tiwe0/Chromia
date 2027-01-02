// What a page only creates when a script first reads it, and the objects that every
// page has: constructors with a name of their own, namespaces, iterators, and which
// objects listeners can be added to.
(() => {
  const answers = {};
  const describe = (object, key) => {
    const own = Object.getOwnPropertyDescriptor(object, key);
    return own && [typeof own.value, own.writable, own.enumerable, own.configurable, !!own.get];
  };
  const thrown = (work) => {
    try { return work(); } catch (error) { return `${error.name}: ${error.message}`; }
  };

  for (const name of ['Image', 'Audio', 'Option']) {
    const constructor = window[name];
    const { prototype } = constructor;
    const element = new constructor();
    answers[name] = [
      describe(window, name), constructor.name, constructor.length, String(constructor),
      describe(constructor, 'prototype'), prototype === Object.getPrototypeOf(element),
      prototype.constructor.name, element.localName, constructor === window[name],
      Object.getOwnPropertyNames(constructor).sort(), thrown(() => constructor()),
      Object.getPrototypeOf(constructor) === Function.prototype,
    ];
  }

  for (const name of ['GPUBufferUsage', 'GPUMapMode', 'GPUTextureUsage', 'GPUShaderStage', 'GPUColorWrite']) {
    const namespace = window[name];
    answers[name] = [
      describe(window, name), String(namespace), Object.entries(namespace),
      describe(namespace, Object.keys(namespace)[0]), describe(namespace, Symbol.toStringTag),
      namespace === window[name], Object.getPrototypeOf(namespace) === Object.prototype,
    ];
  }

  for (const [name, method] of [
    ['URLSearchParams', 'entries'], ['Headers', 'entries'], ['FormData', 'entries'],
    ['RTCStatsReport', 'entries'], ['GPUSupportedFeatures', 'values'], ['WGSLLanguageFeatures', 'values'],
  ]) {
    const { prototype } = window[name];
    const iterator = prototype[Symbol.iterator];
    answers[`${name}[Symbol.iterator]`] = [
      iterator === prototype[method], iterator.name, iterator.length,
      describe(prototype, Symbol.iterator), describe(prototype, method),
    ];
  }

  const objects = {
    visualViewport, documentPictureInPicture, performance, speechSynthesis, cookieStore,
    orientation: screen.orientation,
  };
  for (const name of [
    'bluetooth', 'clipboard', 'connection', 'devicePosture', 'gpu', 'hid', 'ink', 'keyboard', 'locks',
    'mediaDevices', 'mediaSession', 'permissions', 'serial', 'serviceWorker', 'storage', 'usb',
    'virtualKeyboard', 'wakeLock', 'windowControlsOverlay',
  ]) objects[`navigator.${name}`] = navigator[name];
  for (const [name, object] of Object.entries(objects)) {
    answers[`listeners of ${name}`] = object && thrown(() => {
      let heard = 0;
      EventTarget.prototype.addEventListener.call(object, 'x', () => { heard += 1; });
      EventTarget.prototype.dispatchEvent.call(object, new Event('x'));
      return [object instanceof EventTarget, heard];
    });
  }
  return JSON.stringify(answers);
})()
