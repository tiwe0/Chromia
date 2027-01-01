// What `import` gives, and what it says about modules that cannot be loaded.
(async () => {
  const out = {};
  const blob = (text, type) => URL.createObjectURL(new Blob([text], { type }));
  const short = (text) => text.replaceAll(location.origin, 'ORIGIN').replace(/blob:\S*/, 'BLOB');
  const load = async (name, address, options) => {
    try {
      const module = await import(address, options);
      out[name] = Object.entries(module).map(([key, value]) => `${key}=${value?.constructor.name} ${JSON.stringify(value)}`);
    } catch (e) {
      out[name] = short(`${e.constructor.name} ${e.name}: ${e.message}`);
    }
  };
  for (const specifier of ['lodash', '@scope/pkg', 'http://[', './x', '', ' ', 'foo:bar', 'file:///etc/passwd', 'javascript:1']) {
    await load(`import('${specifier}')`, specifier);
  }
  const json = { with: { type: 'json' } };
  await load('blob', blob('export default 42; export const a = [1];', 'text/javascript'));
  await load('blob with charset', blob('export default 42', 'application/javascript; charset=utf-8'));
  await load('blob in capitals', blob('export default 42', 'Text/JavaScript'));
  await load('blob without type', blob('export default 42', ''));
  await load('blob of a page', blob('<!DOCTYPE html>', 'text/html'));
  await load('blob with json', blob('{"a": [1]}', 'application/json'), json);
  await load('blob with +json', blob('[2]', 'application/ld+json'), json);
  await load('json without type', blob('{"a": [1]}', 'application/json'));
  await load('script as json', blob('1', 'text/javascript'), json);
  await load('invalid json', blob('{', 'application/json'), json);
  const revoked = blob('export default 42', 'text/javascript');
  URL.revokeObjectURL(revoked);
  await load('revoked blob', revoked);
  await load('data', 'data:text/javascript,export default 42');
  await load('data without type', 'data:,export default 42');
  await load('data with json', 'data:application/json,{"a": 1}', json);
  await load('throws', 'data:text/javascript,throw new RangeError("no")');
  await load('syntax error', 'data:text/javascript,<');
  await load('static bare import', blob('import "lodash"', 'text/javascript'));
  await load('static import of nothing', blob('import "http://127.0.0.1:1/x.js"', 'text/javascript'));
  await load('static import of a name that is missing', blob('import { a } from "data:text/javascript,"', 'text/javascript'));
  return JSON.stringify(out);
})()
