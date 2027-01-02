/**
 * Chromia Debug Inspector — Application Shell, API Client, Auth & REPL.
 *
 * Zero external dependencies, strict CSP compliance (no inline script/style),
 * sessionStorage-backed Bearer auth, color-scheme theme toggle, native <dialog>,
 * WAI-ARIA keyboard tabs, and interactive JS evaluation REPL.
 */

import {
  buildSidebarCard,
  buildVerdictPill,
  clearChildren,
  createInspectorController,
  el,
  formatGeo,
  wireInspectorTabs,
  wireThemeSwitcher,
} from './inspector.js';
import { createPreviewController } from './preview.js';
import { createTabsController } from './tabs.js';

const TOKEN_KEY = 'chromia_bearer_token';
const THEME_KEY = 'chromia_theme';
const $ = (id) => document.getElementById(id);
const on = (id, ev, fn) => $(id).addEventListener(ev, fn);

const state = {
  profiles: [],
  instances: [],
  selectedId: null,
  reqSeq: { diag: 0, storage: 0, preview: 0 },
  replHistory: [],
  replCursor: -1,
  lastReplOutput: '',
  pending: 0,
};

const tabs = Array.from(document.querySelectorAll('#inspector-tablist [role="tab"]'));
const panels = Array.from(document.querySelectorAll('[role="tabpanel"]'));
const themeBtns = Array.from(document.querySelectorAll('[data-theme-choice]'));

/* ============================================================================
   Notifications, Busy Indicator, Clipboard & Action Helper
   ============================================================================ */

function announce(message, assertive = false) {
  const target = $(assertive ? 'live-assertive' : 'live-polite');
  target.textContent = '';
  requestAnimationFrame(() => { target.textContent = message; });
}

function notify(message, kind = 'info') {
  const symbols = { ok: '✓', error: '✕', info: 'ℹ' };
  const banner = $('toast-banner');
  banner.dataset.kind = kind;
  $('toast-symbol').textContent = symbols[kind] || 'ℹ';
  $('toast-message').textContent = message;
  banner.hidden = false;
  announce(message, kind === 'error');
}

async function copyText(text, successMsg) {
  try {
    await navigator.clipboard.writeText(text);
    notify(successMsg, 'ok');
  } catch {
    notify('Clipboard access denied by browser.', 'error');
  }
}

/** Runs an async action with shared progress indicator and uniform error handling. */
async function runAction(label, fn, { busy = true, onError = null, onNoPage = null } = {}) {
  if (busy) {
    state.pending += 1;
    $('nav-progress').hidden = false;
  }
  try {
    return await fn();
  } catch (err) {
    if (onNoPage && err.code === 'no_page') onNoPage();
    else if (onError) onError(err);
    else if (err.status !== 401) notify(`${label}: ${err.message}`, 'error');
    return undefined;
  } finally {
    if (busy) {
      state.pending = Math.max(0, state.pending - 1);
      $('nav-progress').hidden = state.pending === 0;
    }
  }
}

/* ============================================================================
   Bearer Auth (sessionStorage only; never bypasses server auth)
   ============================================================================ */

function getBearerToken() {
  try { return (sessionStorage.getItem(TOKEN_KEY) || '').trim(); }
  catch { return ''; }
}

function setBearerToken(raw) {
  const trimmed = String(raw || '').trim();
  try {
    if (trimmed) sessionStorage.setItem(TOKEN_KEY, trimmed);
    else sessionStorage.removeItem(TOKEN_KEY);
  } catch { /* ignore restricted storage */ }
  const active = getBearerToken().length > 0;
  $('auth-indicator').hidden = !active;
  $('btn-auth-clear').hidden = !active;
  $('auth-token-input').placeholder = active ? '•••••••• (token set)' : 'Bearer token (optional)';
}

/** Builds a same-origin WebSocket URL attaching `?token=` when configured. */
function buildWsUrl(path) {
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const base = `${proto}//${window.location.host}${path}`;
  const token = getBearerToken();
  return token ? `${base}?token=${encodeURIComponent(token)}` : base;
}

/** Performs a REST API request attaching `Authorization: Bearer <token>` on `/api/v1/*`. */
async function apiFetch(path, options = {}) {
  const headers = new Headers(options.headers || {});
  if (options.body !== undefined && !headers.has('Content-Type')) headers.set('Content-Type', 'application/json');
  if (path.startsWith('/api/')) {
    const token = getBearerToken();
    if (token) headers.set('Authorization', `Bearer ${token}`);
  }

  const res = await fetch(path, { ...options, headers });
  const isJson = (res.headers.get('content-type') || '').includes('application/json');
  const payload = isJson ? await res.json() : await res.text();
  if (!res.ok) {
    const err = new Error(payload?.error?.message || (typeof payload === 'string' && payload) || res.statusText);
    err.status = res.status;
    err.code = payload?.error?.code || `http_${res.status}`;
    if (res.status === 401) notify('Authentication required (401). Enter the Bearer token in the top bar.', 'error');
    throw err;
  }
  return payload;
}

/** Invokes the WebSocket `debug.diagnostics` RPC over `/ws` (auth via `?token=`). */
function fetchDiagnosticsViaWs(instanceId, tabId, maxBoxes) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(buildWsUrl('/ws'));
    const reqId = `diag-${Date.now()}`;
    let settled = false;
    const finish = (cb, value) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) ws.close();
      cb(value);
    };
    const timer = setTimeout(() => finish(reject, new Error('WebSocket diagnostics timed out')), 10000);

    ws.addEventListener('open', () => {
      const params = { instance_id: instanceId, max_boxes: maxBoxes };
      if (tabId) params.tab_id = tabId;
      ws.send(JSON.stringify({ id: reqId, method: 'debug.diagnostics', params }));
    });
    ws.addEventListener('message', (event) => {
      try {
        const msg = JSON.parse(String(event.data));
        if (msg.id !== reqId) return;
        if (msg.ok) finish(resolve, msg.result);
        else {
          const err = new Error(msg.error?.message || 'WebSocket diagnostics failed');
          err.code = msg.error?.code || 'ws_error';
          finish(reject, err);
        }
      } catch (e) {
        finish(reject, e);
      }
    });
    ws.addEventListener('error', () => finish(reject, new Error('WebSocket connection error (check Bearer token if auth is enabled)')));
    ws.addEventListener('close', () => finish(reject, new Error('WebSocket closed before diagnostics response')));
  });
}

/* ============================================================================
   Sub-module Controllers
   ============================================================================ */

const inspector = createInspectorController({ announce, notify });
const preview = createPreviewController({
  notify,
  copyText,
  onReloadPreview: () => loadSelectedPreview(),
  onMaxBoxesChange: () => loadSelectedDiagnostics(false),
});
const tabsCtrl = createTabsController({
  apiFetch,
  notify,
  runAction,
  onTabChanged: async (tab) => {
    syncNavUrl(tab?.url || '', true);
    await loadInstances();
    if (state.selectedId) await loadSelectedTelemetry();
  },
});

/* ============================================================================
   Health, Sidebar Rendering & Telemetry Synchronization
   ============================================================================ */

const instIdOf = (inst) => inst?.id ?? inst?.instance_id;
const instUrl = (id, suffix = '') => `/api/v1/instances/${encodeURIComponent(id)}${suffix}`;
const activeTabUrl = (id, suffix = '') => tabsCtrl.tabUrl(id, suffix);
const getSelected = () => state.instances.find((inst) => instIdOf(inst) === state.selectedId) || null;

function syncNavUrl(url, force = false) {
  const input = $('nav-url');
  if (!input) return;
  if (force || document.activeElement !== input) input.value = url || '';
}

function clearSelected() {
  state.selectedId = null;
  tabsCtrl.clear();
  inspector.clear(null);
  preview.clear();
}

async function loadHealth() {
  try {
    const d = await apiFetch('/health');
    $('health-badge').dataset.state = d.debug_enabled ? 'ok' : 'warn';
    $('health-text').textContent = `v${d.version || '?'} · ${d.active_instances ?? 0}/${d.max_instances ?? '?'} instances · ${d.debug_enabled ? 'debug ON' : 'debug OFF'}`;
  } catch (err) {
    $('health-badge').dataset.state = 'error';
    $('health-text').textContent = `Offline (${err.message})`;
  }
}

function renderProfiles() {
  const list = $('profiles-list');
  $('profiles-count').textContent = String(state.profiles.length);
  $('profiles-empty').hidden = state.profiles.length > 0;
  clearChildren(list);

  for (const prof of state.profiles) {
    const fp = prof.fingerprint || {};
    const platform = [fp.browser_name, fp.browser_version, fp.os_name].filter(Boolean).join(' · ') || 'Custom fingerprint';

    const launchBtn = el('button', {
      type: 'button',
      className: 'btn btn-sm btn-primary',
      'aria-label': `Launch instance from profile ${prof.name || prof.id}`,
      text: 'Launch Instance',
    });
    launchBtn.addEventListener('click', () => launchInstance({ profile_id: prof.id }, `from profile ${prof.id}`));

    const deleteBtn = el('button', {
      type: 'button',
      className: 'btn btn-sm btn-danger',
      'aria-label': `Delete profile ${prof.name || prof.id}`,
      text: 'Delete',
    });
    deleteBtn.addEventListener('click', () => deleteProfile(prof.id));

    list.appendChild(buildSidebarCard({
      titleNode: el('strong', { text: prof.name || prof.id }),
      badgeNode: prof.auto_calibrate_geo ? el('span', { className: 'pill pill-info', text: 'Auto-Geo' }) : null,
      metaLines: [[`id: ${prof.id}`, true], [platform, false], [prof.proxy ? `proxy: ${prof.proxy}` : '', true]],
      actions: [launchBtn, deleteBtn],
    }));
  }
}

function renderInstances() {
  const list = $('instances-list');
  $('instances-count').textContent = String(state.instances.length);
  $('instances-empty').hidden = state.instances.length > 0;
  clearChildren(list);

  for (const inst of state.instances) {
    const id = instIdOf(inst);
    const selected = id === state.selectedId;
    const selectBtn = el('button', { type: 'button', className: 'entity-select-btn mono', 'aria-current': selected ? 'true' : null, text: id });
    selectBtn.addEventListener('click', () => selectInstance(id));

    const destroyBtn = el('button', { type: 'button', className: 'btn btn-sm btn-danger', 'aria-label': `Destroy instance ${id}`, text: 'Destroy' });
    destroyBtn.addEventListener('click', () => destroyInstance(id));

    list.appendChild(buildSidebarCard({
      titleNode: selectBtn,
      badgeNode: buildVerdictPill(inst.verdict),
      metaLines: [
        [`profile: ${inst.profile_id || 'ephemeral'}${inst.tab_count ? ` · ${inst.tab_count} tab${inst.tab_count === 1 ? '' : 's'}` : ''}`, true],
        [inst.proxy ? `proxy: ${inst.proxy}` : '', true],
        [[inst.timezone, inst.language].filter(Boolean).join(' · '), true],
        [inst.geo ? `geo: ${formatGeo(inst.geo)}` : '', true],
        [inst.current_url || '(no page loaded)', true],
      ],
      actions: [destroyBtn],
      selected,
    }));
  }
}

function renderSelectedBanner() {
  const inst = getSelected();
  $('workspace-empty').hidden = Boolean(inst);
  $('workspace-active').hidden = !inst;
  if (!inst) return;

  const verdictEl = $('ws-inst-verdict');
  const freshPill = buildVerdictPill(inst.verdict);
  $('ws-inst-id').textContent = instIdOf(inst);
  $('ws-inst-profile').textContent = inst.profile_id ? `profile: ${inst.profile_id}` : 'ephemeral';
  verdictEl.className = freshPill.className;
  verdictEl.replaceChildren(...freshPill.childNodes);

  $('ws-inst-proxy').textContent = inst.proxy || 'Direct (no proxy)';
  $('ws-inst-geo').textContent = formatGeo(inst.geo);
  $('ws-inst-locale').textContent = [inst.timezone, inst.language].filter(Boolean).join(' · ') || '—';
  $('ws-inst-ua').textContent = inst.user_agent || '—';
  $('ws-inst-ua').title = inst.user_agent || '';
  const activeUrl = tabsCtrl.getActiveTab()?.url || inst.current_url || '';
  if (activeUrl) syncNavUrl(activeUrl, false);
}

const loadProfiles = () => runAction('Failed to load profiles', async () => {
  const data = await apiFetch('/api/v1/profiles');
  state.profiles = Array.isArray(data.profiles) ? data.profiles : [];
  renderProfiles();
}, { busy: false });

const loadInstances = () => runAction('Failed to load instances', async () => {
  const data = await apiFetch('/api/v1/instances');
  state.instances = Array.isArray(data.instances) ? data.instances : [];
  if (state.selectedId && !getSelected()) clearSelected();
  if (!state.selectedId && state.instances.length > 0) state.selectedId = instIdOf(state.instances[0]);
  renderInstances();
  renderSelectedBanner();
}, { busy: false });

const isCurrentReq = (id, key, seq) => state.selectedId === id && state.reqSeq[key] === seq;

async function loadSelectedDiagnostics(viaWs = false) {
  const inst = getSelected();
  if (!inst) return;
  const id = instIdOf(inst);
  const tabId = tabsCtrl.getActiveTabId();
  const seq = ++state.reqSeq.diag;
  const maxBoxes = preview.getMaxBoxes();
  await runAction('Diagnostics error', async () => {
    const diag = viaWs
      ? await fetchDiagnosticsViaWs(id, tabId, maxBoxes)
      : await apiFetch(activeTabUrl(id, `/diagnostics?max_boxes=${maxBoxes}`));
    if (!isCurrentReq(id, 'diag', seq)) return;
    inspector.setDiagnostics(diag);
    preview.setLayoutData(diag.layout_boxes, diag.viewport);
    if (viaWs) notify(`Diagnostics refreshed over WebSocket (/ws)${tabId ? ` for ${tabId}` : ''}.`, 'ok');
  }, {
    onNoPage: () => {
      if (!isCurrentReq(id, 'diag', seq)) return;
      inspector.setDiagnostics(null);
      preview.setLayoutData([], null);
    },
  });
}

async function loadSelectedStorage() {
  const inst = getSelected();
  if (!inst) return;
  const id = instIdOf(inst);
  const seq = ++state.reqSeq.storage;
  await runAction('Failed to load storage state', async () => {
    const persisted = await apiFetch(instUrl(id, '/state'));
    if (!isCurrentReq(id, 'storage', seq)) return;
    inspector.setStorage(persisted, inst);
  }, { busy: false });
}

async function loadSelectedPreview() {
  const inst = getSelected();
  if (!inst) return;
  const id = instIdOf(inst);
  const seq = ++state.reqSeq.preview;
  await runAction('Failed to load preview', async () => {
    const data = await apiFetch(activeTabUrl(id, '/preview'));
    if (!isCurrentReq(id, 'preview', seq)) return;
    preview.setPreview(data);
  }, {
    busy: false,
    onNoPage: () => {
      if (isCurrentReq(id, 'preview', seq)) preview.clear();
    },
  });
}

const loadSelectedTelemetry = () => Promise.all([loadSelectedDiagnostics(false), loadSelectedStorage(), loadSelectedPreview()]);

async function selectInstance(id) {
  state.selectedId = id;
  renderInstances();
  renderSelectedBanner();
  const activeTab = await tabsCtrl.loadTabs(id);
  if (state.selectedId !== id) return;
  syncNavUrl(activeTab?.url || getSelected()?.current_url || '', true);
  await loadSelectedTelemetry();
}

const refreshAll = () => runAction('Refresh failed', async () => {
  await Promise.all([loadHealth(), loadProfiles(), loadInstances()]);
  if (state.selectedId) {
    const activeTab = await tabsCtrl.loadTabs(state.selectedId);
    if (state.selectedId) {
      syncNavUrl(activeTab?.url || getSelected()?.current_url || '', false);
      await loadSelectedTelemetry();
    }
  }
});

/* ============================================================================
   Profile & Instance Mutations + Native Modal <dialog>
   ============================================================================ */

const launchInstance = (body, label) => runAction('Launch failed', async () => {
  const created = await apiFetch('/api/v1/instances', { method: 'POST', body: JSON.stringify(body) });
  const newId = instIdOf(created);
  notify(`Launched instance ${newId} ${label}.`, 'ok');
  await Promise.all([loadHealth(), loadInstances()]);
  await selectInstance(newId);
});

const deleteProfile = (profileId) => runAction('Delete profile failed', async () => {
  await apiFetch(`/api/v1/profiles/${encodeURIComponent(profileId)}`, { method: 'DELETE' });
  notify(`Deleted profile "${profileId}".`, 'ok');
  await loadProfiles();
});

const destroyInstance = (instanceId) => runAction('Destroy failed', async () => {
  const res = await apiFetch(instUrl(instanceId, '?save_state=true'), { method: 'DELETE' });
  notify(`Destroyed instance ${instanceId}${res.state_saved ? ' (state saved to profile)' : ''}.`, 'ok');
  const prevSelected = state.selectedId;
  if (prevSelected === instanceId) clearSelected();
  await Promise.all([loadHealth(), loadInstances()]);
  if (state.selectedId && state.selectedId !== prevSelected) await selectInstance(state.selectedId);
});

/** Validates and constructs the `POST /api/v1/profiles` JSON request body. */
function buildProfilePayload(fd) {
  const body = { auto_calibrate_geo: fd.get('auto_calibrate_geo') === 'on' };
  for (const key of ['name', 'id', 'proxy', 'notes']) {
    const val = String(fd.get(key) || '').trim();
    if (val) body[key] = val;
  }
  if (fd.get('fp_mode') === 'preset') {
    body.preset = String(fd.get('preset') || 'chrome_160_macos');
    return { body };
  }

  const generate = {};
  for (const [field, prop] of [['os', 'operating_systems'], ['browser', 'browsers'], ['device', 'devices']]) {
    const vals = fd.getAll(field).map(String);
    if (vals.length) generate[prop] = vals;
  }
  const locales = String(fd.get('locales') || '').split(',').map((s) => s.trim()).filter(Boolean);
  if (locales.length) generate.locales = locales;
  const seedRaw = String(fd.get('seed') || '').trim();
  if (seedRaw) {
    if (!/^\d+$/.test(seedRaw)) return { error: 'Seed must be a non-negative integer.' };
    if (BigInt(seedRaw) > BigInt(Number.MAX_SAFE_INTEGER)) {
      return { error: `Seed must be <= ${Number.MAX_SAFE_INTEGER} (JS safe integer limit).` };
    }
    generate.seed = Number(seedRaw);
  }
  body.generate = generate;
  return { body };
}

function openProfileDialog() {
  $('profile-create-form').reset();
  $('bayesian-fields').hidden = false;
  $('preset-fields').hidden = true;
  $('profile-dialog-error').hidden = true;
  $('profile-dialog').showModal();
}

function wireProfileDialog() {
  const dialog = $('profile-dialog');
  const form = $('profile-create-form');
  const errEl = $('profile-dialog-error');

  for (const radio of form.querySelectorAll('input[name="fp_mode"]')) {
    radio.addEventListener('change', () => {
      const isPreset = form.querySelector('input[name="fp_mode"]:checked')?.value === 'preset';
      $('bayesian-fields').hidden = isPreset;
      $('preset-fields').hidden = !isPreset;
    });
  }
  on('btn-dialog-close', 'click', () => dialog.close('cancel'));
  on('btn-dialog-cancel', 'click', () => dialog.close('cancel'));
  dialog.addEventListener('close', () => { dialog.returnValue = ''; });

  // Fallback click-outside dismissal for browsers without native `closedby="any"`
  if (!('closedBy' in HTMLDialogElement.prototype)) {
    const outside = (e) => {
      const r = dialog.getBoundingClientRect();
      return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    };
    let downOut = false;
    dialog.addEventListener('pointerdown', (e) => { downOut = outside(e); });
    dialog.addEventListener('pointerup', (e) => { if (downOut && outside(e)) dialog.close('dismiss'); });
  }

  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    errEl.hidden = true;
    const { body, error } = buildProfilePayload(new FormData(form));
    if (error) {
      errEl.textContent = error;
      errEl.hidden = false;
      return;
    }
    await runAction('Create profile failed', async () => {
      const created = await apiFetch('/api/v1/profiles', { method: 'POST', body: JSON.stringify(body) });
      dialog.close('created');
      notify(`Created profile "${created.name}" (${created.id}).`, 'ok');
      await loadProfiles();
    }, { onError: (err) => { errEl.textContent = err.message; errEl.hidden = false; } });
  });
}

/* ============================================================================
   Navigation, Interactive JS REPL & Accessible WAI-ARIA Tabs
   ============================================================================ */

async function handleNavigate(event) {
  event.preventDefault();
  const inst = getSelected();
  if (!inst) return;
  const id = instIdOf(inst);
  const body = { url: $('nav-url').value.trim(), include_html: false, include_text: false };
  const timeoutVal = Number($('nav-timeout').value);
  if (Number.isFinite(timeoutVal) && timeoutVal > 0) body.timeout_ms = Math.round(timeoutVal);

  $('btn-navigate').disabled = true;
  await runAction('Navigation failed', async () => {
    const snap = await apiFetch(activeTabUrl(id, '/navigate'), { method: 'POST', body: JSON.stringify(body) });
    notify(`Navigated to ${snap.url} (${snap.verdict}).`, 'ok');
    await Promise.all([loadInstances(), tabsCtrl.loadTabs(id)]);
    if (state.selectedId === id) {
      syncNavUrl(tabsCtrl.getActiveTab()?.url || snap.url, false);
      await loadSelectedTelemetry();
    }
  });
  $('btn-navigate').disabled = false;
}

function appendReplEntry(command, output, isError = false) {
  const box = $('repl-output');
  box.querySelector('.empty-hint')?.remove();
  const stamp = new Date().toLocaleTimeString([], { hour12: false });
  const copyBtn = el('button', { type: 'button', className: 'btn btn-sm btn-ghost', text: 'Copy' });
  copyBtn.addEventListener('click', () => copyText(output, 'Copied REPL output to clipboard.'));

  box.appendChild(el(
    'article',
    { className: isError ? 'repl-entry stack is-error' : 'repl-entry stack' },
    el('div', { className: 'repl-entry-head spread-row mono' }, el('span', { text: `[${stamp}] ${isError ? '✕ Error' : '✓ Result'}` }), copyBtn),
    el('pre', { className: 'repl-code-block mono', text: `> ${command}` }),
    el('pre', { className: 'repl-code-block mono', text: output })
  ));
  box.scrollTop = box.scrollHeight;
  state.lastReplOutput = output;
}

async function runReplExpression() {
  const inst = getSelected();
  const input = $('repl-input');
  const script = input.value.trim();
  if (!inst || !script) return;
  const id = instIdOf(inst);

  if (state.replHistory[state.replHistory.length - 1] !== script) state.replHistory.push(script);
  state.replCursor = state.replHistory.length;
  input.value = '';

  const awaitPromise = Boolean($('repl-await-promise')?.checked);

  await runAction('Evaluate failed', async () => {
    const res = await apiFetch(activeTabUrl(id, '/evaluate'), {
      method: 'POST',
      body: JSON.stringify({ script, await_promise: awaitPromise }),
    });
    if (state.selectedId !== id) return;
    appendReplEntry(script, String(res.result ?? ''), false);
    await tabsCtrl.loadTabs(id);
    if (state.selectedId === id) await loadSelectedDiagnostics(false);
  }, { onError: (err) => { if (state.selectedId === id) appendReplEntry(script, err.message, true); } });
}

function handleReplKeydown(e) {
  const input = $('repl-input');
  if (e.isComposing) return;
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault();
    runReplExpression();
  } else if (e.key === 'ArrowUp' && input.selectionStart === 0 && state.replHistory.length > 0) {
    e.preventDefault();
    state.replCursor = Math.max(0, state.replCursor - 1);
    input.value = state.replHistory[state.replCursor] || '';
  } else if (e.key === 'ArrowDown' && input.selectionEnd === input.value.length) {
    e.preventDefault();
    state.replCursor = Math.min(state.replHistory.length, state.replCursor + 1);
    input.value = state.replHistory[state.replCursor] || '';
  }
}

/* ============================================================================
   Startup & Event Binding
   ============================================================================ */

function updateBearerAuth(raw, emptyMsg) {
  setBearerToken(raw);
  $('auth-token-input').value = '';
  notify(getBearerToken() ? 'Bearer token saved in sessionStorage.' : emptyMsg, getBearerToken() ? 'ok' : 'info');
  refreshAll();
}

function init() {
  wireThemeSwitcher(themeBtns, THEME_KEY);
  setBearerToken(getBearerToken());
  wireInspectorTabs(tabs, panels, (tabId) => {
    if (tabId === 'tab-storage' && state.selectedId) loadSelectedStorage();
    if (tabId === 'tab-preview' && state.selectedId) loadSelectedPreview();
  });
  wireProfileDialog();

  on('toast-dismiss', 'click', () => { $('toast-banner').hidden = true; });
  on('health-badge', 'click', loadHealth);
  on('btn-refresh-all', 'click', refreshAll);

  on('auth-form', 'submit', (e) => {
    e.preventDefault();
    updateBearerAuth($('auth-token-input').value, 'Bearer token cleared.');
  });
  on('btn-auth-clear', 'click', () => updateBearerAuth('', 'Bearer token cleared from sessionStorage.'));

  on('btn-new-profile', 'click', openProfileDialog);
  on('btn-empty-create-profile', 'click', openProfileDialog);
  on('btn-quick-launch', 'click', () => launchInstance({}, '(ephemeral)'));
  on('btn-empty-quick-launch', 'click', () => launchInstance({}, '(ephemeral)'));
  on('btn-destroy-selected', 'click', () => { if (state.selectedId) destroyInstance(state.selectedId); });
  on('btn-ws-diag', 'click', () => loadSelectedDiagnostics(true));
  on('btn-refresh-diag', 'click', async () => {
    if (state.selectedId) await tabsCtrl.loadTabs(state.selectedId);
    await loadSelectedTelemetry();
  });

  on('nav-form', 'submit', handleNavigate);
  on('repl-form', 'submit', (e) => { e.preventDefault(); runReplExpression(); });
  on('repl-input', 'keydown', handleReplKeydown);
  on('btn-repl-copy-last', 'click', () => {
    if (!state.lastReplOutput) notify('No REPL output yet.', 'info');
    else copyText(state.lastReplOutput, 'Copied last REPL output.');
  });
  on('btn-repl-clear', 'click', () => {
    const box = $('repl-output');
    clearChildren(box);
    box.appendChild(el('p', { className: 'empty-hint', text: 'REPL transcript cleared.' }));
    state.lastReplOutput = '';
  });

  on('btn-storage-reload', 'click', loadSelectedStorage);
  on('btn-storage-save', 'click', () => {
    const inst = getSelected();
    if (!inst) return;
    runAction('Save state failed', async () => {
      const res = await apiFetch(instUrl(instIdOf(inst), '/state/save'), { method: 'POST' });
      notify(`Saved ${res.cookies} cookies, ${res.local_storage_origins} localStorage & ${res.indexed_db_origins} IndexedDB origins to "${res.profile_id}".`, 'ok');
    });
  });

  refreshAll();
}

init();
