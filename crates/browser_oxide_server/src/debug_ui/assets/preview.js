/**
 * BrowserOxide Debug Inspector — Sandboxed DOM Preview & Layout Wireframe.
 *
 * Renders server-sanitized `sandbox_html` inside `<iframe sandbox="allow-same-origin">`
 * (NEVER `allow-scripts`), overlays scaled SVG layout wireframes from Taffy
 * `getBoundingClientRect` telemetry, and exposes a strictly XSS-safe raw HTML viewer.
 */

import { clearChildren, formatBytes } from './inspector.js';

const SVG_NS = 'http://www.w3.org/2000/svg';
const HEADING_TAGS = new Set(['h1', 'h2', 'h3', 'h4', 'h5', 'h6']);
const INTERACTIVE_TAGS = new Set(['a', 'button', 'input', 'select', 'textarea', 'form', 'label']);
const MEDIA_TAGS = new Set(['img', 'svg', 'picture', 'video', 'audio', 'canvas', 'iframe']);

/** Creates an SVG element cleanly using setAttribute (zero inline styles). */
function svgEl(tag, attrs = null) {
  const node = document.createElementNS(SVG_NS, tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v != null && k !== 'style' && !/^on/i.test(k)) {
        node.setAttribute(k, String(v));
      }
    }
  }
  return node;
}

/** Formats a `<tag#id.class>` selector summary for a LayoutBoxEntry. */
function formatBoxSelector(box) {
  const tag = String(box?.tag || 'el').toLowerCase();
  const idPart = box?.id ? `#${String(box.id).trim()}` : '';
  const classes = String(box?.class_name || '')
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 3)
    .map((c) => `.${c}`)
    .join('');
  return `<${tag}${idPart}${classes}>`;
}

/** Formats box geometry `w×h @ (x, y)` cleanly. */
function formatBoxGeometry(box) {
  const w = Math.round(Number(box?.width || 0));
  const h = Math.round(Number(box?.height || 0));
  const x = Math.round(Number(box?.x || 0));
  const y = Math.round(Number(box?.y || 0));
  return `${w}×${h} @ (${x}, ${y})`;
}

/** Truncates text cleanly with an ellipsis. */
function truncateText(text, maxLen) {
  const cleaned = String(text || '').replace(/\s+/g, ' ').trim();
  if (cleaned.length <= maxLen) return cleaned;
  return `${cleaned.slice(0, maxLen - 1)}…`;
}

/** Picks a semantic visual category class for a wireframe box tag. */
function wireframeBoxClass(tag) {
  const t = String(tag || '').toLowerCase();
  if (HEADING_TAGS.has(t)) return 'wf-box wf-box-heading';
  if (INTERACTIVE_TAGS.has(t)) return 'wf-box wf-box-interactive';
  if (MEDIA_TAGS.has(t)) return 'wf-box wf-box-media';
  return 'wf-box';
}

/** Queries the DOM nodes owned by the DOM Preview & Wireframe tab. */
function queryPreviewDom() {
  const byId = (id) => document.getElementById(id);
  return {
    btnPreviewReload: byId('btn-preview-reload'),
    btnToggleWireframe: byId('btn-toggle-wireframe'),
    wireframeMaxBoxes: byId('wireframe-max-boxes'),
    btnToggleRawHtml: byId('btn-toggle-raw-html'),
    btnCopyRawHtml: byId('btn-copy-raw-html'),
    previewMeta: byId('preview-meta'),
    wireframeReadout: byId('wireframe-readout'),
    previewFrame: byId('preview-frame'),
    wireframeLayer: byId('wireframe-layer'),
    wireframeSvg: byId('wireframe-svg'),
    rawHtmlPane: byId('raw-html-pane'),
    rawHtmlCode: byId('raw-html-code'),
  };
}

/**
 * Creates the DOM Preview, Layout Wireframe Overlay, and Raw HTML controller.
 */
export function createPreviewController(hooks) {
  const dom = queryPreviewDom();
  const state = {
    preview: null,
    layoutBoxes: [],
    viewport: null,
    wireframeOn: false,
    rawHtmlOn: false,
    pinnedIndex: null,
    viewW: 1280,
    viewH: 800,
  };

  // Defense-in-depth: guarantee the preview iframe NEVER gains `allow-scripts`.
  dom.previewFrame.setAttribute('sandbox', 'allow-same-origin');
  dom.previewFrame.setAttribute('referrerpolicy', 'no-referrer');

  /** Updates the accessible readout bar with full box metadata. */
  function updateReadout(box, pinned = false) {
    if (!box) {
      dom.wireframeReadout.textContent =
        state.layoutBoxes.length > 0
          ? `Showing ${state.layoutBoxes.length} layout boxes (${state.viewW}×${state.viewH} coord space). Hover or focus a box to inspect; click to pin.`
          : 'No layout boxes returned for the current page.';
      return;
    }

    const selector = formatBoxSelector(box);
    const geom = formatBoxGeometry(box);
    const preview = truncateText(box.text_preview, 120);
    const pinPrefix = pinned ? '[Pinned] ' : '';
    dom.wireframeReadout.textContent = preview
      ? `${pinPrefix}${selector}  |  ${geom}  |  "${preview}"`
      : `${pinPrefix}${selector}  |  ${geom}`;
  }

  /** Renders or hides the SVG hover tooltip group right beside the active box. */
  function updateSvgTooltip(tipGroup, box) {
    clearChildren(tipGroup);
    if (!box) {
      tipGroup.setAttribute('hidden', '');
      return;
    }
    tipGroup.removeAttribute('hidden');

    const line1 = truncateText(formatBoxSelector(box), 44);
    const line2 = formatBoxGeometry(box);
    const preview = truncateText(box.text_preview, 44);
    const lines = preview ? [line1, line2, `"${preview}"`] : [line1, line2];

    const maxChars = Math.max(...lines.map((l) => l.length));
    const tipW = Math.min(state.viewW - 16, Math.max(190, maxChars * 7.6 + 20));
    const lineH = 16;
    const tipH = lines.length * lineH + 14;

    const boxX = Number(box.x || 0);
    const boxY = Number(box.y || 0);
    const boxH = Number(box.height || 0);
    const clampedX = Math.max(8, Math.min(boxX, state.viewW - tipW - 8));
    const preferTop = boxY - tipH - 6 >= 8;
    const rawY = preferTop ? boxY - tipH - 6 : boxY + boxH + 6;
    const clampedY = Math.max(8, Math.min(rawY, state.viewH - tipH - 8));

    tipGroup.appendChild(
      svgEl('rect', { class: 'wf-tip-bg', x: clampedX, y: clampedY, width: tipW, height: tipH, rx: 5 })
    );

    lines.forEach((line, idx) => {
      const textNode = svgEl('text', { class: 'wf-tip-text', x: clampedX + 10, y: clampedY + 18 + idx * lineH });
      textNode.textContent = line;
      tipGroup.appendChild(textNode);
    });
  }

  /** Rebuilds the SVG wireframe layer from `diagnostics.layout_boxes` + `viewport`. */
  function renderWireframe() {
    clearChildren(dom.wireframeSvg);

    if (!state.wireframeOn) {
      dom.wireframeLayer.hidden = true;
      dom.wireframeReadout.hidden = true;
      return;
    }

    dom.wireframeLayer.hidden = false;
    dom.wireframeReadout.hidden = false;

    const vp = state.viewport || {};
    const baseW = Number(vp.inner_width) || Number(vp.client_width) || 1280;
    const baseH = Number(vp.inner_height) || Number(vp.client_height) || 800;

    let maxRight = baseW;
    let maxBottom = baseH;
    for (const box of state.layoutBoxes) {
      const right = Number(box?.x || 0) + Number(box?.width || 0);
      const bottom = Number(box?.y || 0) + Number(box?.height || 0);
      if (Number.isFinite(right) && right > maxRight) maxRight = right;
      if (Number.isFinite(bottom) && bottom > maxBottom) maxBottom = bottom;
    }

    state.viewW = Math.round(Math.min(maxRight, Math.max(baseW * 2, 2560)));
    state.viewH = Math.round(Math.min(maxBottom, Math.max(baseH * 3, 2400)));

    dom.wireframeSvg.setAttribute('viewBox', `0 0 ${state.viewW} ${state.viewH}`);
    dom.wireframeSvg.setAttribute('preserveAspectRatio', 'xMinYMin meet');

    const boxesGroup = svgEl('g', { class: 'wf-boxes-group' });
    const tipGroup = svgEl('g', { class: 'wf-svg-tip', hidden: '' });

    const rects = [];
    state.layoutBoxes.forEach((box, idx) => {
      const w = Number(box?.width || 0);
      const h = Number(box?.height || 0);
      const x = Number(box?.x || 0);
      const y = Number(box?.y || 0);
      if (!(w > 0 && h > 0)) return;

      const selector = formatBoxSelector(box);
      const geom = formatBoxGeometry(box);
      const rect = svgEl('rect', {
        class: wireframeBoxClass(box.tag),
        x: x.toFixed(1),
        y: y.toFixed(1),
        width: w.toFixed(1),
        height: h.toFixed(1),
        tabindex: '0',
        role: 'button',
        'aria-label': `${selector} ${geom}`,
      });

      const activateHover = () => {
        updateReadout(box, state.pinnedIndex === idx);
        updateSvgTooltip(tipGroup, box);
      };

      const deactivateHover = () => {
        if (state.pinnedIndex !== null && state.layoutBoxes[state.pinnedIndex]) {
          const pinned = state.layoutBoxes[state.pinnedIndex];
          updateReadout(pinned, true);
          updateSvgTooltip(tipGroup, pinned);
        } else {
          updateReadout(null, false);
          updateSvgTooltip(tipGroup, null);
        }
      };

      const togglePin = () => {
        state.pinnedIndex = state.pinnedIndex === idx ? null : idx;
        rects.forEach(({ rect: r, idx: boxIdx }) => r.classList.toggle('is-selected', state.pinnedIndex === boxIdx));
        if (state.pinnedIndex === idx) {
          updateReadout(box, true);
          updateSvgTooltip(tipGroup, box);
        } else {
          updateReadout(null, false);
          updateSvgTooltip(tipGroup, null);
        }
      };

      rect.addEventListener('pointerenter', activateHover);
      rect.addEventListener('focus', activateHover);
      rect.addEventListener('pointerleave', deactivateHover);
      rect.addEventListener('blur', deactivateHover);
      rect.addEventListener('click', togglePin);
      rect.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          togglePin();
        } else if (e.key === 'Escape') {
          state.pinnedIndex = null;
          rects.forEach(({ rect: r }) => r.classList.remove('is-selected'));
          updateReadout(null, false);
          updateSvgTooltip(tipGroup, null);
        }
      });

      rects.push({ rect, idx });
      boxesGroup.appendChild(rect);
    });

    dom.wireframeSvg.appendChild(boxesGroup);
    dom.wireframeSvg.appendChild(tipGroup);
    updateReadout(null, false);
  }

  /** Renders preview HTML into the sandboxed iframe and raw HTML code viewer. */
  function renderPreviewContent() {
    const data = state.preview;
    if (!data) {
      dom.previewFrame.srcdoc = '';
      dom.rawHtmlCode.textContent = '';
      dom.previewMeta.textContent = 'No preview loaded';
      return;
    }

    // Re-assert strict sandbox without allow-scripts before loading srcdoc.
    dom.previewFrame.setAttribute('sandbox', 'allow-same-origin');
    dom.previewFrame.srcdoc = typeof data.sandbox_html === 'string' ? data.sandbox_html : '';

    // Strictly textContent so raw scraped HTML can NEVER execute in the inspector DOM.
    const rawHtml = typeof data.html === 'string' ? data.html : '';
    dom.rawHtmlCode.textContent = rawHtml;

    const titlePart = data.title ? `"${truncateText(data.title, 48)}" · ` : '';
    const urlPart = data.url ? truncateText(data.url, 64) : 'about:blank';
    dom.previewMeta.textContent = `${titlePart}${urlPart} (${formatBytes(rawHtml.length)})`;
  }

  // Wire preview toolbar controls
  dom.btnToggleWireframe.addEventListener('click', () => {
    state.wireframeOn = !state.wireframeOn;
    state.pinnedIndex = null;
    dom.btnToggleWireframe.setAttribute('aria-pressed', String(state.wireframeOn));
    renderWireframe();
  });

  dom.btnToggleRawHtml.addEventListener('click', () => {
    state.rawHtmlOn = !state.rawHtmlOn;
    dom.btnToggleRawHtml.setAttribute('aria-pressed', String(state.rawHtmlOn));
    dom.rawHtmlPane.hidden = !state.rawHtmlOn;
  });

  dom.btnCopyRawHtml.addEventListener('click', () => {
    const html = state.preview?.html || '';
    if (!html) hooks.notify('No raw HTML loaded to copy.', 'info');
    else hooks.copyText(html, `Copied ${formatBytes(html.length)} of raw HTML.`);
  });

  dom.btnPreviewReload.addEventListener('click', () => hooks.onReloadPreview());
  dom.wireframeMaxBoxes.addEventListener('change', () => {
    hooks.onMaxBoxesChange(Number(dom.wireframeMaxBoxes.value) || 250);
  });

  return {
    getMaxBoxes() {
      return Number(dom.wireframeMaxBoxes.value) || 250;
    },
    setPreview(data) {
      state.preview = data;
      renderPreviewContent();
    },
    setLayoutData(layoutBoxes, viewport) {
      state.layoutBoxes = Array.isArray(layoutBoxes) ? layoutBoxes : [];
      state.viewport = viewport || null;
      state.pinnedIndex = null;
      if (state.wireframeOn) renderWireframe();
    },
    clear() {
      state.preview = null;
      state.layoutBoxes = [];
      state.viewport = null;
      state.pinnedIndex = null;
      renderPreviewContent();
      if (state.wireframeOn) renderWireframe();
    },
  };
}
