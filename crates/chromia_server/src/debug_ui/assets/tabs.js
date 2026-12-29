/**
 * Chromia Debug Inspector — Multi-Tab Bar Controller.
 *
 * Manages listing, creating, switching, and closing tabs for the selected
 * browser instance via `/api/v1/instances/{id}/tabs`. Strictly CSP-safe:
 * builds all DOM nodes programmatically via `el()` and `textContent` (zero
 * `innerHTML`, zero inline event handlers, zero inline styles).
 */

import { clearChildren, el } from './inspector.js';

const $ = (id) => document.getElementById(id);

/** Formats a concise human-readable label for a tab chip. */
function formatTabLabel(tab) {
  const title = (tab.title || '').trim();
  if (title) return title;
  const rawUrl = (tab.url || '').trim();
  if (rawUrl) {
    try {
      const parsed = new URL(rawUrl);
      const path = parsed.pathname && parsed.pathname !== '/' ? parsed.pathname : '';
      return `${parsed.host}${path}`;
    } catch {
      return rawUrl;
    }
  }
  return (tab.name || '').trim() || 'about:blank';
}

/** Builds a descriptive hover tooltip for a tab chip. */
function formatTabTooltip(tab) {
  const parts = [tab.tab_id];
  if (tab.name) parts.push(`name=${tab.name}`);
  parts.push(tab.url || 'about:blank');
  if (tab.opener_tab_id) parts.push(`opened by ${tab.opener_tab_id}`);
  return parts.join(' · ');
}

/**
 * Creates the multi-tab bar controller bound to `#browser-tab-list`,
 * `#tabs-count`, and `#btn-new-tab`.
 */
export function createTabsController({ apiFetch, notify, runAction, onTabChanged }) {
  let currentInstanceId = null;
  let tabs = [];
  let activeTabId = null;
  let reqSeq = 0;

  const tabsApiBase = (instanceId) => `/api/v1/instances/${encodeURIComponent(instanceId)}/tabs`;
  const getActiveTab = () => tabs.find((t) => t.tab_id === activeTabId) || null;

  function render() {
    const list = $('browser-tab-list');
    const countEl = $('tabs-count');
    const newBtn = $('btn-new-tab');
    if (!list || !countEl || !newBtn) return;

    countEl.textContent = String(tabs.length);
    newBtn.disabled = !currentInstanceId;
    clearChildren(list);

    if (!currentInstanceId || tabs.length === 0) {
      list.appendChild(el('span', { className: 'empty-hint', text: 'No open tabs' }));
      return;
    }

    const selectButtons = [];

    for (const tab of tabs) {
      const isActive = tab.tab_id === activeTabId;
      const chip = el('div', {
        className: isActive ? 'browser-tab-chip is-active' : 'browser-tab-chip',
        title: formatTabTooltip(tab),
      });

      const selectBtn = el(
        'button',
        {
          type: 'button',
          role: 'tab',
          className: 'browser-tab-select',
          'aria-selected': String(isActive),
          tabindex: isActive ? '0' : '-1',
        },
        el('span', { className: 'browser-tab-id mono', text: tab.tab_id }),
        el('span', { className: 'browser-tab-title', text: formatTabLabel(tab) })
      );
      selectBtn.addEventListener('click', () => activateTab(tab.tab_id));
      selectButtons.push({ btn: selectBtn, tabId: tab.tab_id });
      chip.appendChild(selectBtn);

      if (tab.opener_tab_id) {
        chip.appendChild(el('span', {
          className: 'pill pill-info browser-tab-badge mono',
          title: `Popup opened by ${tab.opener_tab_id}`,
          text: `popup ← ${tab.opener_tab_id}`,
        }));
      }

      const closeBtn = el('button', {
        type: 'button',
        className: 'browser-tab-close',
        'aria-label': `Close tab ${tab.tab_id}`,
        title: `Close ${tab.tab_id}`,
        text: '×',
      });
      closeBtn.addEventListener('click', () => closeTab(tab.tab_id));
      chip.appendChild(closeBtn);

      list.appendChild(chip);
    }

    // WAI-ARIA Left/Right/Home/End keyboard navigation across browser tab chips
    selectButtons.forEach(({ btn }, index) => {
      btn.addEventListener('keydown', (event) => {
        let nextIndex = null;
        if (event.key === 'ArrowRight') nextIndex = (index + 1) % selectButtons.length;
        else if (event.key === 'ArrowLeft') nextIndex = (index - 1 + selectButtons.length) % selectButtons.length;
        else if (event.key === 'Home') nextIndex = 0;
        else if (event.key === 'End') nextIndex = selectButtons.length - 1;
        if (nextIndex === null) return;
        event.preventDefault();
        const target = selectButtons[nextIndex];
        target.btn.focus();
        activateTab(target.tabId);
      });
    });
  }

  async function loadTabs(instanceId) {
    currentInstanceId = instanceId;
    if (!instanceId) {
      tabs = [];
      activeTabId = null;
      render();
      return null;
    }

    const seq = ++reqSeq;
    return runAction('Failed to load tabs', async () => {
      const data = await apiFetch(tabsApiBase(instanceId));
      if (currentInstanceId !== instanceId || reqSeq !== seq) return null;
      tabs = Array.isArray(data.tabs) ? data.tabs : [];
      activeTabId = data.active_tab_id || tabs.find((t) => t.active)?.tab_id || tabs[0]?.tab_id || null;
      render();
      return getActiveTab();
    }, { busy: false });
  }

  async function createTab() {
    const id = currentInstanceId;
    if (!id) return;
    await runAction('Create tab failed', async () => {
      const created = await apiFetch(tabsApiBase(id), {
        method: 'POST',
        body: JSON.stringify({ activate: true }),
      });
      if (currentInstanceId !== id) return;
      notify(`Opened new tab ${created.tab_id}.`, 'ok');
      const active = await loadTabs(id);
      if (onTabChanged) await onTabChanged(active);
    });
  }

  async function activateTab(tabId) {
    const id = currentInstanceId;
    if (!id || !tabId) return;
    if (tabId === activeTabId) return;
    await runAction('Activate tab failed', async () => {
      await apiFetch(`${tabsApiBase(id)}/${encodeURIComponent(tabId)}/activate`, { method: 'POST' });
      if (currentInstanceId !== id) return;
      const active = await loadTabs(id);
      if (onTabChanged) await onTabChanged(active);
    });
  }

  async function closeTab(tabId) {
    const id = currentInstanceId;
    if (!id || !tabId) return;
    await runAction('Close tab failed', async () => {
      await apiFetch(`${tabsApiBase(id)}/${encodeURIComponent(tabId)}`, { method: 'DELETE' });
      if (currentInstanceId !== id) return;
      notify(`Closed tab ${tabId}.`, 'ok');
      const active = await loadTabs(id);
      if (onTabChanged) await onTabChanged(active);
    });
  }

  function clear() {
    currentInstanceId = null;
    tabs = [];
    activeTabId = null;
    reqSeq += 1;
    render();
  }

  function tabUrl(instanceId, suffix = '') {
    const encodedInst = encodeURIComponent(instanceId);
    if (currentInstanceId === instanceId && activeTabId) {
      return `/api/v1/instances/${encodedInst}/tabs/${encodeURIComponent(activeTabId)}${suffix}`;
    }
    return `/api/v1/instances/${encodedInst}${suffix}`;
  }

  const newTabBtn = $('btn-new-tab');
  if (newTabBtn) newTabBtn.addEventListener('click', createTab);
  render();

  return {
    loadTabs,
    clear,
    tabUrl,
    getActiveTab,
    getActiveTabId: () => activeTabId,
    getTabs: () => tabs,
  };
}
