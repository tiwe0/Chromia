/**
 * BrowserOxide Debug Inspector — Diagnostics, Network & Storage Renderers.
 *
 * Strictly XSS-safe: constructs every DOM node via document.createElement and
 * textContent. Never writes untrusted page or API strings to innerHTML.
 */

const MAX_JSON_TREE_DEPTH = 12;

/**
 * Safely creates a DOM element with attributes and children.
 * Refuses inline `style` and `on*` event attributes for strict CSP & XSS hygiene.
 */
export function el(tag, attrs = null, ...children) {
  const node = document.createElement(tag);
  if (attrs) {
    for (const [key, value] of Object.entries(attrs)) {
      if (value == null || value === false) continue;
      if (key === 'className') {
        node.className = String(value);
      } else if (key === 'dataset' && typeof value === 'object') {
        for (const [dKey, dVal] of Object.entries(value)) {
          if (dVal != null) node.dataset[dKey] = String(dVal);
        }
      } else if (key === 'text') {
        node.textContent = String(value);
      } else if (key === 'style' || /^on/i.test(key)) {
        continue;
      } else if (value === true) {
        node.setAttribute(key, '');
      } else {
        node.setAttribute(key, String(value));
      }
    }
  }

  for (const child of children) {
    if (child == null || child === false) continue;
    node.appendChild(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

/** Removes all children from a DOM container. */
export function clearChildren(node) {
  if (node) node.replaceChildren();
}

/** Formats a byte count into a concise human-readable string. */
export function formatBytes(bytes) {
  if (typeof bytes !== 'number' || !Number.isFinite(bytes) || bytes < 0) return '—';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

/** Formats a millisecond duration nicely for network tables. */
export function formatDuration(ms) {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms < 0) return '—';
  if (ms < 1) return `${ms.toFixed(2)} ms`;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}

/**
 * Maps an engine navigation verdict to an accessible label, non-color symbol,
 * and semantic CSS pill class (WCAG 1.4.1: never rely on color alone).
 */
export function verdictBadgeInfo(verdict, isChallenge = false) {
  const normalized = (verdict || '').toLowerCase();
  if (!normalized) return { label: 'idle', symbol: '○', pillClass: 'pill pill-muted' };
  if (normalized === 'pass' && !isChallenge) return { label: verdict, symbol: '✓', pillClass: 'pill pill-ok' };
  if (normalized.includes('block') || normalized.includes('error') || normalized.includes('fail')) {
    return { label: verdict, symbol: '✕', pillClass: 'pill pill-err' };
  }
  if (isChallenge || normalized.includes('thin') || normalized.includes('challenge')) {
    return { label: verdict, symbol: '▲', pillClass: 'pill pill-warn' };
  }
  return { label: verdict, symbol: '●', pillClass: 'pill pill-info' };
}

/** Formats geolocation metadata (`country_code / city · ip`) concisely. */
export function formatGeo(geo) {
  if (!geo) return '—';
  const loc = [geo.country_code, geo.city].filter(Boolean).join(' / ');
  return [loc, geo.ip].filter(Boolean).join(' · ') || '—';
}

/** Builds an accessible status pill combining symbol and label. */
export function buildVerdictPill(verdict, isChallenge = false) {
  const v = verdictBadgeInfo(verdict, isChallenge);
  return el(
    'span',
    { className: v.pillClass },
    el('span', { 'aria-hidden': 'true', text: v.symbol }),
    el('span', { text: v.label })
  );
}

/** Builds a sidebar entity card for either a Profile or an Active Instance. */
export function buildSidebarCard({ titleNode, badgeNode, metaLines, actions, selected = false }) {
  const meta = el('div', { className: 'entity-meta stack' });
  for (const [text, isMono] of metaLines) {
    if (text) meta.appendChild(el('span', { className: isMono ? 'mono' : null, text }));
  }
  return el(
    'li',
    { className: selected ? 'entity-card stack is-selected' : 'entity-card stack' },
    el('div', { className: 'spread-row' }, titleNode, badgeNode),
    meta,
    el('div', { className: 'inline-row' }, ...actions)
  );
}

/**
 * Wires WAI-ARIA keyboard navigation (`ArrowLeft`/`ArrowRight`/`Home`/`End`),
 * roving tabindex, and `hidden="until-found"` find-in-page `beforematch` sync
 * onto the inspector tablist.
 */
export function wireInspectorTabs(tabs, panels, onTabSelect) {
  function selectTab(tabId, focusTab = false) {
    for (const tab of tabs) {
      const selected = tab.id === tabId;
      tab.setAttribute('aria-selected', String(selected));
      tab.tabIndex = selected ? 0 : -1;
      if (selected) {
        tab.scrollIntoView({ block: 'nearest', inline: 'nearest' });
        if (focusTab) tab.focus();
      }
    }
    for (const panel of panels) {
      if (panel.getAttribute('aria-labelledby') === tabId) panel.removeAttribute('hidden');
      else panel.hidden = 'until-found';
    }
    onTabSelect(tabId);
  }

  for (const tab of tabs) {
    tab.addEventListener('click', () => selectTab(tab.id, false));
    tab.addEventListener('keydown', (e) => {
      const idx = tabs.indexOf(tab);
      const next = {
        ArrowRight: (idx + 1) % tabs.length,
        ArrowLeft: (idx - 1 + tabs.length) % tabs.length,
        Home: 0,
        End: tabs.length - 1,
      };
      if (e.key in next) {
        e.preventDefault();
        selectTab(tabs[next[e.key]].id, true);
      }
    });
  }

  for (const panel of panels) {
    panel.addEventListener('beforematch', () => {
      const ownerId = panel.getAttribute('aria-labelledby');
      if (ownerId) selectTab(ownerId, false);
    });
  }

  return { selectTab };
}

/**
 * Wires the three-state theme switcher (`auto` / `light` / `dark`), syncing
 * `<meta name="color-scheme">`, `localStorage`, OS preference hints, and
 * cross-tab `storage` events without retroactively clearing user overrides.
 */
export function wireThemeSwitcher(themeBtns, storageKey) {
  const darkMql = window.matchMedia('(prefers-color-scheme: dark)');

  function readStored() {
    try {
      const val = localStorage.getItem(storageKey);
      return val === 'light' || val === 'dark' ? val : 'auto';
    } catch {
      return 'auto';
    }
  }

  function apply(choice, persist = false) {
    const mode = choice === 'light' || choice === 'dark' ? choice : 'auto';
    const meta = document.querySelector('meta[name="color-scheme"]');
    if (meta) meta.content = mode === 'auto' ? 'light dark' : mode;
    if (persist) {
      try {
        if (mode === 'auto') localStorage.removeItem(storageKey);
        else localStorage.setItem(storageKey, mode);
      } catch {
        // Theme still applies to the active document even without storage.
      }
    }
    const osScheme = darkMql.matches ? 'dark' : 'light';
    for (const btn of themeBtns) {
      btn.setAttribute('aria-pressed', String(btn.dataset.themeChoice === mode));
      if (btn.dataset.themeChoice === 'auto') btn.title = `Follow system preference (currently ${osScheme})`;
    }
  }

  apply(readStored(), false);
  themeBtns.forEach((btn) => btn.addEventListener('click', () => apply(btn.dataset.themeChoice, true)));
  darkMql.addEventListener('change', () => apply(readStored(), false));
  window.addEventListener('storage', (e) => {
    if (e.key === storageKey) apply(readStored(), false);
  });
}

/** Maps console log levels to symbol + CSS pill class. */
function consoleLevelMeta(level) {
  const lv = String(level || 'log').toLowerCase();
  if (lv === 'error') return { level: lv, symbol: '✕', pillClass: 'pill pill-err' };
  if (lv === 'warn') return { level: lv, symbol: '▲', pillClass: 'pill pill-warn' };
  if (lv === 'info') return { level: lv, symbol: 'ℹ', pillClass: 'pill pill-info' };
  return { level: lv, symbol: '›', pillClass: 'pill pill-muted' };
}

/** Renders an empty-row placeholder inside a table body. */
function renderEmptyRow(tbody, colSpan, message) {
  clearChildren(tbody);
  tbody.appendChild(el('tr', null, el('td', { colspan: colSpan, className: 'empty-hint', text: message })));
}

/** Formats cookie expiry timestamps cleanly. */
function formatCookieExpiry(expires) {
  if (expires == null) return 'Session';
  const sec = Number(expires);
  if (!Number.isFinite(sec) || sec <= 0) return 'Session';
  const date = new Date(sec * 1000);
  return Number.isNaN(date.getTime()) ? String(expires) : `${date.toISOString().replace('T', ' ').slice(0, 19)}Z`;
}

/** Builds a single key/value leaf line inside the IndexedDB JSON tree. */
function jsonLeaf(label, valueClass, text) {
  return el(
    'div',
    { className: 'json-leaf mono' },
    el('span', { className: 'json-key', text: `${label}: ` }),
    el('span', { className: valueClass, text })
  );
}

/**
 * Recursively constructs a collapsible, XSS-safe DOM tree for IndexedDB JSON.
 * Depth is bounded to guard against pathological payloads.
 */
function buildJsonTreeNode(label, value, depth = 0) {
  if (value === null || value === undefined) {
    return jsonLeaf(label, 'json-null', value === null ? 'null' : 'undefined');
  }

  if (typeof value !== 'object') {
    const valClass = typeof value === 'string' ? 'json-str' : 'json-num';
    return jsonLeaf(label, valClass, typeof value === 'string' ? JSON.stringify(value) : String(value));
  }

  const isArr = Array.isArray(value);
  const entries = isArr ? value.map((v, i) => [String(i), v]) : Object.entries(value);
  const summaryLabel = isArr ? `${label} [${entries.length}]` : `${label} {${entries.length}}`;

  if (depth >= MAX_JSON_TREE_DEPTH) {
    return jsonLeaf(summaryLabel, 'json-null', '[max depth reached]');
  }

  const details = el('details', { className: 'json-node', open: depth < 2 });
  details.appendChild(el('summary', { className: 'json-summary mono', text: summaryLabel }));
  if (entries.length === 0) {
    details.appendChild(el('div', { className: 'json-leaf mono json-null', text: isArr ? '(empty array)' : '(empty object)' }));
  } else {
    for (const [childKey, childVal] of entries) {
      details.appendChild(buildJsonTreeNode(childKey, childVal, depth + 1));
    }
  }
  return details;
}

/** Queries the DOM nodes owned by the Console, Network, and Storage tabs. */
function queryInspectorDom() {
  const byId = (id) => document.getElementById(id);
  return {
    badgeConsole: byId('badge-console'),
    badgeNetwork: byId('badge-network'),
    badgeStorage: byId('badge-storage'),
    telemetryCards: byId('telemetry-cards'),
    consoleLevelBtns: Array.from(document.querySelectorAll('[data-console-level]')),
    consoleFilter: byId('console-filter'),
    consoleTbody: byId('console-tbody'),
    scriptErrorsCount: byId('script-errors-count'),
    scriptErrorsList: byId('script-errors-list'),
    cookieWritesCount: byId('cookie-writes-count'),
    cookieWritesList: byId('cookie-writes-list'),
    netStatusBtns: Array.from(document.querySelectorAll('[data-net-status]')),
    networkFilter: byId('network-filter'),
    networkTbody: byId('network-tbody'),
    storageFilter: byId('storage-filter'),
    btnStorageSave: byId('btn-storage-save'),
    btnStorageDownload: byId('btn-storage-download'),
    cookiesCount: byId('cookies-count'),
    cookiesTbody: byId('cookies-tbody'),
    lsCount: byId('ls-count'),
    lsTbody: byId('ls-tbody'),
    idbCount: byId('idb-count'),
    idbTree: byId('idb-tree'),
  };
}

/**
 * Creates the Console, Network, and Storage inspector controller.
 */
export function createInspectorController(hooks) {
  const dom = queryInspectorDom();
  const state = {
    diagnostics: null,
    storage: null,
    selectedInstance: null,
    consoleLevel: 'all',
    consoleQuery: '',
    netStatus: 'all',
    netQuery: '',
    storageQuery: '',
  };

  /** Renders DOM & viewport telemetry cards from DiagnosticsSnapshot. */
  function renderTelemetry(diag) {
    clearChildren(dom.telemetryCards);
    if (!diag) {
      dom.telemetryCards.appendChild(
        el('p', { className: 'empty-hint', text: 'Navigate an instance and refresh diagnostics to inspect telemetry.' })
      );
      return;
    }

    const stats = diag.dom_stats || {};
    const vp = diag.viewport || {};
    const cards = [
      ['Ready State', diag.ready_state || '—'],
      ['Elements', stats.element_count != null ? String(stats.element_count) : '—'],
      ['Scripts', stats.script_count != null ? String(stats.script_count) : '—'],
      ['Iframes', stats.iframe_count != null ? String(stats.iframe_count) : '—'],
      ['HTML Size', formatBytes(stats.html_bytes)],
      ['Text Size', formatBytes(stats.text_bytes)],
      ['Inner Viewport', vp.inner_width != null ? `${Math.round(vp.inner_width)} × ${Math.round(vp.inner_height)}` : '—'],
      ['Client Box', vp.client_width != null ? `${Math.round(vp.client_width)} × ${Math.round(vp.client_height)}` : '—'],
      ['Screen', vp.screen_width != null ? `${vp.screen_width} × ${vp.screen_height}` : '—'],
      ['Device Pixel Ratio', vp.device_pixel_ratio != null ? `${vp.device_pixel_ratio}x` : '—'],
    ];

    for (const [label, value] of cards) {
      dom.telemetryCards.appendChild(
        el('div', { className: 'metric-card' }, el('span', { className: 'metric-label', text: label }), el('span', { className: 'metric-value mono', text: value }))
      );
    }
  }

  /** Renders filtered Console output table, JS Exceptions, and Cookie Writes. */
  function renderConsoleAndErrors() {
    const diag = state.diagnostics;
    const logs = Array.isArray(diag?.console_logs) ? diag.console_logs : [];
    const errors = Array.isArray(diag?.script_errors) ? diag.script_errors : [];
    const writes = Array.isArray(diag?.cookie_writes) ? diag.cookie_writes : [];

    dom.badgeConsole.textContent = String(logs.length + errors.length);
    dom.scriptErrorsCount.textContent = String(errors.length);
    dom.cookieWritesCount.textContent = String(writes.length);

    const query = state.consoleQuery.trim().toLowerCase();
    const filtered = logs.filter((entry) => {
      const lv = String(entry?.level || 'log').toLowerCase();
      if (state.consoleLevel !== 'all' && lv !== state.consoleLevel) return false;
      if (!query) return true;
      const body = String(entry?.text || (Array.isArray(entry?.args) ? entry.args.join(' ') : ''));
      return lv.includes(query) || body.toLowerCase().includes(query);
    });

    if (filtered.length === 0) {
      renderEmptyRow(
        dom.consoleTbody,
        3,
        logs.length === 0 ? 'No console messages captured yet.' : 'No console messages match the active filter.'
      );
    } else {
      clearChildren(dom.consoleTbody);
      filtered.forEach((entry, idx) => {
        const meta = consoleLevelMeta(entry?.level);
        const text =
          entry?.text && String(entry.text).length > 0
            ? String(entry.text)
            : Array.isArray(entry?.args)
              ? entry.args.join(' ')
              : '';
        dom.consoleTbody.appendChild(
          el(
            'tr',
            null,
            el('td', { className: 'mono', text: String(idx + 1) }),
            el('td', null, el('span', { className: meta.pillClass }, el('span', { 'aria-hidden': 'true', text: meta.symbol }), el('span', { text: meta.level }))),
            el('td', { className: 'mono', text })
          )
        );
      });
    }

    clearChildren(dom.scriptErrorsList);
    if (errors.length === 0) {
      dom.scriptErrorsList.appendChild(el('li', { className: 'empty-hint', text: 'No uncaught JS exceptions.' }));
    } else {
      for (const msg of errors) {
        dom.scriptErrorsList.appendChild(el('li', { className: 'mono' }, el('span', { className: 'pill pill-err', text: '✕ ERR' }), ' ', String(msg)));
      }
    }

    clearChildren(dom.cookieWritesList);
    if (writes.length === 0) {
      dom.cookieWritesList.appendChild(el('li', { className: 'empty-hint', text: 'No document.cookie writes recorded.' }));
    } else {
      for (const write of writes) {
        dom.cookieWritesList.appendChild(el('li', { className: 'mono', text: String(write) }));
      }
    }
  }

  /** Renders the Fetch / XHR waterfall table from diagnostics.fetch_log. */
  function renderNetwork() {
    const entries = Array.isArray(state.diagnostics?.fetch_log) ? state.diagnostics.fetch_log : [];
    dom.badgeNetwork.textContent = String(entries.length);

    const query = state.netQuery.trim().toLowerCase();
    const filtered = entries.filter((item) => {
      const status = typeof item?.status === 'number' ? item.status : null;
      const isOk = item?.ok === true || (status !== null && status >= 200 && status < 300 && !item?.error);
      if (state.netStatus === 'ok' && !isOk) return false;
      if (state.netStatus === 'error' && isOk) return false;
      if (!query) return true;
      const hay = [item?.method, item?.url, item?.source, status != null ? String(status) : '', item?.error]
        .filter(Boolean)
        .join(' ')
        .toLowerCase();
      return hay.includes(query);
    });

    if (filtered.length === 0) {
      renderEmptyRow(
        dom.networkTbody,
        7,
        entries.length === 0 ? 'No Fetch or XHR requests recorded yet.' : 'No requests match the active filter.'
      );
      return;
    }

    const maxDuration = Math.max(
      1,
      ...filtered.map((item) => (typeof item?.duration_ms === 'number' && item.duration_ms > 0 ? item.duration_ms : 0))
    );

    clearChildren(dom.networkTbody);
    filtered.forEach((item, idx) => {
      const method = String(item?.method || 'GET').toUpperCase();
      const source = item?.source ? String(item.source) : '—';
      const url = String(item?.url || '');
      const status = typeof item?.status === 'number' ? item.status : null;

      let statusPill;
      if (item?.error && status == null) statusPill = el('span', { className: 'pill pill-err', text: '✕ ERR' });
      else if (status != null && status >= 200 && status < 300) statusPill = el('span', { className: 'pill pill-ok', text: `✓ ${status}` });
      else if (status != null && status >= 300 && status < 400) statusPill = el('span', { className: 'pill pill-info', text: `↪ ${status}` });
      else if (status != null) statusPill = el('span', { className: 'pill pill-err', text: `✕ ${status}` });
      else statusPill = el('span', { className: 'pill pill-muted', text: '… pending' });

      const durationCell = el('div', { className: 'duration-cell mono' }, el('span', { text: formatDuration(item?.duration_ms) }));
      if (typeof item?.duration_ms === 'number' && Number.isFinite(item.duration_ms)) {
        durationCell.appendChild(
          el('meter', {
            className: 'duration-meter',
            min: '0',
            max: String(maxDuration),
            value: String(Math.max(0, item.duration_ms)),
            'aria-label': `Duration ${formatDuration(item.duration_ms)}`,
          })
        );
      }

      const detailParts = [];
      if (item?.has_body) detailParts.push(el('span', { className: 'pill pill-muted', text: 'body' }));
      if (item?.error) {
        if (detailParts.length) detailParts.push(' ');
        detailParts.push(el('span', { className: 'mono', text: String(item.error) }));
      }
      if (detailParts.length === 0) detailParts.push('—');

      dom.networkTbody.appendChild(
        el(
          'tr',
          null,
          el('td', { className: 'mono', text: String(idx + 1) }),
          el('td', null, el('span', { className: 'pill pill-info mono', text: method })),
          el('td', { className: 'mono', text: source }),
          el('td', { className: 'mono', text: url }),
          el('td', null, statusPill),
          el('td', null, durationCell),
          el('td', null, ...detailParts)
        )
      );
    });
  }

  /** Renders Cookies, per-origin localStorage, and IndexedDB JSON tree. */
  function renderStorage() {
    const persisted = state.storage;
    const cookies = Array.isArray(persisted?.cookies) ? persisted.cookies : [];
    const localStorageMap = persisted?.local_storage && typeof persisted.local_storage === 'object' ? persisted.local_storage : {};
    const indexedDbMap = persisted?.indexed_db && typeof persisted.indexed_db === 'object' ? persisted.indexed_db : {};

    const lsRows = [];
    for (const origin of Object.keys(localStorageMap).sort()) {
      const kv = localStorageMap[origin];
      if (!kv || typeof kv !== 'object') continue;
      for (const key of Object.keys(kv).sort()) {
        lsRows.push({ origin, key, value: String(kv[key] ?? '') });
      }
    }

    const idbOrigins = Object.keys(indexedDbMap).sort();
    dom.cookiesCount.textContent = String(cookies.length);
    dom.lsCount.textContent = String(lsRows.length);
    dom.idbCount.textContent = String(idbOrigins.length);
    dom.badgeStorage.textContent = String(cookies.length + lsRows.length + idbOrigins.length);

    const hasProfile = Boolean(state.selectedInstance?.profile_id);
    dom.btnStorageSave.disabled = !hasProfile;
    dom.btnStorageSave.title = hasProfile
      ? `Persist live state to profile "${state.selectedInstance.profile_id}"`
      : 'Ephemeral instance is not bound to a profile';
    dom.btnStorageDownload.disabled = !persisted;

    const query = state.storageQuery.trim().toLowerCase();

    const filteredCookies = cookies.filter((c) => {
      if (!query) return true;
      return [c?.name, c?.domain, c?.path, c?.value, c?.same_site].filter(Boolean).join(' ').toLowerCase().includes(query);
    });

    if (filteredCookies.length === 0) {
      renderEmptyRow(dom.cookiesTbody, 5, cookies.length === 0 ? 'No cookies stored for this instance.' : 'No cookies match the active filter.');
    } else {
      clearChildren(dom.cookiesTbody);
      for (const c of filteredCookies) {
        const flags = el('div', { className: 'inline-row' });
        if (c.http_only) flags.appendChild(el('span', { className: 'pill pill-info', text: 'HttpOnly' }));
        if (c.secure) flags.appendChild(el('span', { className: 'pill pill-ok', text: 'Secure' }));
        if (c.same_site) flags.appendChild(el('span', { className: 'pill pill-muted', text: `SameSite=${c.same_site}` }));
        if (c.host_only) flags.appendChild(el('span', { className: 'pill pill-muted', text: 'HostOnly' }));
        flags.appendChild(el('span', { className: 'pill pill-muted mono', text: formatCookieExpiry(c.expires) }));

        dom.cookiesTbody.appendChild(
          el(
            'tr',
            null,
            el('td', { className: 'mono', text: String(c.name || '') }),
            el('td', { className: 'mono', text: String(c.domain || '') }),
            el('td', { className: 'mono', text: String(c.path || '/') }),
            el('td', null, flags),
            el('td', { className: 'mono', text: String(c.value ?? '') })
          )
        );
      }
    }

    const filteredLs = lsRows.filter((row) => !query || `${row.origin} ${row.key} ${row.value}`.toLowerCase().includes(query));
    if (filteredLs.length === 0) {
      renderEmptyRow(dom.lsTbody, 3, lsRows.length === 0 ? 'No localStorage entries recorded.' : 'No localStorage entries match the active filter.');
    } else {
      clearChildren(dom.lsTbody);
      for (const row of filteredLs) {
        dom.lsTbody.appendChild(
          el('tr', null, el('td', { className: 'mono', text: row.origin }), el('td', { className: 'mono', text: row.key }), el('td', { className: 'mono', text: row.value }))
        );
      }
    }

    clearChildren(dom.idbTree);
    if (idbOrigins.length === 0) {
      dom.idbTree.appendChild(el('p', { className: 'empty-hint', text: 'No IndexedDB snapshots stored.' }));
    } else {
      for (const origin of idbOrigins) {
        dom.idbTree.appendChild(buildJsonTreeNode(origin, indexedDbMap[origin], 0));
      }
    }
  }

  // Bind filter pill groups and search inputs
  const bindFilterGroup = (buttons, onPick) => {
    for (const btn of buttons) {
      btn.addEventListener('click', () => {
        buttons.forEach((b) => b.setAttribute('aria-pressed', String(b === btn)));
        onPick(btn);
      });
    }
  };
  bindFilterGroup(dom.consoleLevelBtns, (btn) => {
    state.consoleLevel = btn.dataset.consoleLevel || 'all';
    renderConsoleAndErrors();
  });
  bindFilterGroup(dom.netStatusBtns, (btn) => {
    state.netStatus = btn.dataset.netStatus || 'all';
    renderNetwork();
  });
  dom.consoleFilter.addEventListener('input', () => { state.consoleQuery = dom.consoleFilter.value; renderConsoleAndErrors(); });
  dom.networkFilter.addEventListener('input', () => { state.netQuery = dom.networkFilter.value; renderNetwork(); });
  dom.storageFilter.addEventListener('input', () => { state.storageQuery = dom.storageFilter.value; renderStorage(); });

  dom.btnStorageDownload.addEventListener('click', () => {
    if (!state.storage) return;
    const instId = String(state.selectedInstance?.id || 'instance').replace(/[^a-zA-Z0-9._-]/g, '_');
    const blob = new Blob([JSON.stringify(state.storage, null, 2)], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const link = el('a', { href: url, download: `browseroxide-${instId}-state.json` });
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    hooks.announce(`Downloaded state JSON for ${instId}.`);
  });

  return {
    setDiagnostics(diag) {
      state.diagnostics = diag;
      renderTelemetry(diag);
      renderConsoleAndErrors();
      renderNetwork();
    },
    setStorage(persisted, instanceInfo) {
      state.storage = persisted;
      state.selectedInstance = instanceInfo || null;
      renderStorage();
    },
    clear(instanceInfo = null) {
      state.diagnostics = null;
      state.storage = null;
      state.selectedInstance = instanceInfo;
      renderTelemetry(null);
      renderConsoleAndErrors();
      renderNetwork();
      renderStorage();
    },
  };
}
