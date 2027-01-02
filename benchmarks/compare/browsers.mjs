// One interface to every browser:
//
//   const browser = await start('chromia', '/path/to/chromia-manager')
//   const session = await browser.open()     // with cookies of its own
//   await session.load(url, ready)           // until the expression `ready` holds
//   await session.evaluate(expression)       // the result as a string
//   await session.close()
//   await browser.stop()
//
// Chromia is driven through its REST API, and as `chromia-cdp` like all others
// through the Chrome DevTools Protocol, without a library in between.

import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const LIMIT_MS = 30_000;

function freePort() {
  return new Promise((done) => {
    const server = net.createServer().listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => done(port));
    });
  });
}

const chromia = (port, folder) => ['--bind', `127.0.0.1:${port}`, '--data-dir', folder, '--max-instances', '1000'];
const lightpanda = (port) => ['serve', '--port', String(port), '--cdp-max-connections', '1000'];

/// The arguments of each browser. Chrome gets those that Puppeteer passes, as
/// far as they save work.
///
/// Lightpanda's server loads style sheets only if it is told to, and its agent
/// always does. The others do too, so it is told to here.
const ARGUMENTS = {
  chromia,
  'chromia-cdp': chromia,
  chrome: (port, folder) => [
    '--headless',
    `--remote-debugging-port=${port}`,
    `--user-data-dir=${folder}`,
    '--disable-background-networking',
    '--disable-breakpad',
    '--disable-client-side-phishing-detection',
    '--disable-component-extensions-with-background-pages',
    '--disable-component-update',
    '--disable-default-apps',
    '--disable-extensions',
    '--disable-features=Translate,MediaRouter,OptimizationHints',
    '--disable-gpu',
    '--disable-sync',
    '--mute-audio',
    '--no-default-browser-check',
    '--no-first-run',
    '--password-store=basic',
    '--use-mock-keychain',
  ],
  lightpanda: (port) => [...lightpanda(port), '--load-resources', 'stylesheet'],
  'lightpanda-defaults': lightpanda,
  obscura: (port) => ['serve', '--port', String(port), '--allow-private-network'],
};

/// The browsers that are known here. A longer name comes before its beginning.
export const KINDS = Object.keys(ARGUMENTS).sort().reverse();

function versionOf(kind, program) {
  const question = kind.startsWith('lightpanda') ? 'version' : '--version';
  const answer = execFileSync(program, [question], { encoding: 'utf8' });
  return answer.match(/\d+(\.\d+)+/)[0];
}

/// Browsers that run. They end with this process, however that ends.
const running = new Set();
process.on('exit', () => running.forEach((child) => child.kill('SIGKILL')));
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(signal, () => process.exit(1));

/// Start `kind` from the file `program` and wait until it answers.
/// `prefix` is a command to run it with, such as a sandbox.
export async function start(kind, program, prefix = []) {
  const port = await freePort();
  const folder = mkdtempSync(path.join(os.tmpdir(), 'chromia-bench-'));
  const [command, ...args] = [...prefix, program, ...ARGUMENTS[kind](port, folder)];
  const child = spawn(command, args, {
    stdio: 'ignore',
    env: { ...process.env, RUST_LOG: 'error', LIGHTPANDA_DISABLE_TELEMETRY: 'true' },
  });
  running.add(child);
  const ended = new Promise((done) => child.once('exit', done)).then(() => running.delete(child));
  child.once('error', (error) => {
    throw error;
  });

  const connect = kind === 'chromia' ? connectRest : connectDevTools;
  const deadline = Date.now() + LIMIT_MS;
  let connection;
  while (!connection) {
    connection = await connect(port).catch(() => undefined);
    if (child.exitCode !== null || Date.now() > deadline) throw new Error(`${kind} did not start`);
    if (!connection) await sleep(2);
  }
  return {
    pid: child.pid,
    version: versionOf(kind, program),
    open: connection.open,
    async stop() {
      connection.disconnect?.();
      child.kill('SIGTERM');
      const hard = setTimeout(() => child.kill('SIGKILL'), 5000);
      await ended;
      clearTimeout(hard);
      rmSync(folder, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    },
  };
}

// --- Chromia -----------------------------------------------------------------

async function connectRest(port) {
  const root = `http://127.0.0.1:${port}`;
  const send = async (method, route, body) => {
    const response = await fetch(root + route, {
      method,
      headers: { 'content-type': 'application/json' },
      body: body && JSON.stringify(body),
    });
    const text = await response.text();
    if (!response.ok) throw new Error(`${method} ${route}: ${response.status} ${text}`);
    return text ? JSON.parse(text) : undefined;
  };
  await send('GET', '/health');
  const preset = { darwin: 'chrome_160_macos', linux: 'chrome_160_linux' }[os.platform()];
  return {
    async open() {
      const { id } = await send('POST', '/api/v1/instances', { preset, direct: true });
      const route = `/api/v1/instances/${id}`;
      const evaluate = async (script) => (await send('POST', `${route}/evaluate`, { script })).result;
      return {
        evaluate,
        async load(url, ready) {
          // The other browsers do not send their pages along either.
          await send('POST', `${route}/navigate`, { url, include_html: false, include_text: false });
          if ((await evaluate(`String(${ready})`)) !== 'true') throw new Error(`${url} is not ready`);
        },
        close: () => send('DELETE', route),
      };
    },
  };
}

// --- Chrome DevTools Protocol --------------------------------------------------

function openSocket(url) {
  const socket = new WebSocket(url);
  const pending = new Map();
  const listeners = new Set();
  let last = 0;
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    const answer = pending.get(message.id);
    if (!answer) {
      for (const listener of listeners) listener(message);
      return;
    }
    pending.delete(message.id);
    if (message.error) answer.fail(new Error(message.error.message));
    else answer.done(message.result);
  };
  const client = {
    send(method, params = {}, sessionId) {
      const id = ++last;
      socket.send(JSON.stringify({ id, method, params, sessionId }));
      return new Promise((done, fail) => pending.set(id, { done, fail }));
    },
    /// The next event `method` of a session.
    once(method, sessionId) {
      return new Promise((done, fail) => {
        const timer = setTimeout(() => fail(new Error(`no ${method}`)), LIMIT_MS);
        const listener = (message) => {
          if (message.method !== method || message.sessionId !== sessionId) return;
          clearTimeout(timer);
          listeners.delete(listener);
          done(message.params);
        };
        listeners.add(listener);
      });
    },
    close: () => socket.close(),
  };
  return new Promise((done, fail) => {
    socket.onopen = () => done(client);
    socket.onerror = () => fail(new Error(`no connection to ${url}`));
  });
}

async function connectDevTools(port) {
  const { webSocketDebuggerUrl: endpoint } = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
  // One connection for each session, as agents that know nothing of each other
  // would have. Lightpanda and Obscura need it to keep the sessions apart.
  return {
    async open() {
      const client = await openSocket(endpoint);
      const { browserContextId } = await client.send('Target.createBrowserContext');
      const { targetId } = await client.send('Target.createTarget', { url: 'about:blank', browserContextId });
      const { sessionId } = await client.send('Target.attachToTarget', { targetId, flatten: true });
      await client.send('Page.enable', {}, sessionId);
      const evaluate = async (expression) => {
        const params = { expression, awaitPromise: true, returnByValue: true };
        const { result, exceptionDetails } = await client.send('Runtime.evaluate', params, sessionId);
        if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
        return String(result.value);
      };
      return {
        evaluate,
        async load(url, ready) {
          const loaded = client.once('Page.loadEventFired', sessionId);
          await client.send('Page.navigate', { url }, sessionId);
          await loaded;
          await evaluate(`new Promise((done) => {
            const look = () => (${ready} ? done(true) : setTimeout(look, 1));
            look();
          })`);
        },
        async close() {
          await client.send('Target.disposeBrowserContext', { browserContextId });
          client.close();
        },
      };
    },
  };
}
