(() => { const out = {}; const el = (t, h = '') => { const e = document.createElement(t); e.innerHTML = h; return e; };
 const log = []; class A extends HTMLElement { static observedAttributes = ['class', 'style', 'data-x', 'id', 'part', 'hidden', 'title', 'aria-label', 'tabindex', 'dir', 'lang', 'slot', 'contenteditable', 'draggable', 'nonce']; attributeChangedCallback(n, o, v) { log.push(`${n}:${o}->${v}`); } } customElements.define('a-r', A);
 const t = (n, f, e = document.createElement('a-r')) => { let v; const m = new MutationObserver(() => {}); document.body.append(e); m.observe(e, { attributes: true, attributeOldValue: true, subtree: true }); log.length = 0; try { f(e); } catch (x) { v = `${x.name}: ${x.message}`; } out[n] = [m.takeRecords().map(r => `${r.attributeName}:${r.oldValue}->${r.target.getAttribute(r.attributeName)}`), log.slice(), v || null]; e.remove(); };
 t('classList.add', e => { e.classList.add('a'); e.classList.add('a'); e.classList.add('b', 'c'); });
 t('classList.remove', e => { e.className = 'a b'; e.classList.remove('a'); e.classList.remove('z'); e.classList.toggle('q'); e.classList.replace('b', 'c'); e.classList.value = 'x'; e.classList = 'y'; });
 t('className', e => { e.className = 'a'; e.className = 'a'; });
 t('style', e => { e.style.color = 'red'; e.style.color = 'red'; e.style.setProperty('top', '1px'); e.style.removeProperty('top'); e.style.cssText = 'left:0'; e.style = 'left:1px'; });
 t('dataset', e => { e.dataset.x = '1'; delete e.dataset.x; });
 t('reflected', e => { e.id = 'i'; e.hidden = true; e.hidden = false; e.title = 't'; e.ariaLabel = 'l'; e.tabIndex = 1; e.dir = 'rtl'; e.lang = 'en'; e.slot = 's'; e.contentEditable = 'true'; e.draggable = true; e.part = 'p'; e.part.add('q'); });
 t('toggleAttribute', e => { e.toggleAttribute('hidden'); e.toggleAttribute('hidden'); e.toggleAttribute('hidden', false); });
 t('attr value', e => { e.setAttribute('id', 'a'); e.attributes[0].value = 'b'; e.getAttributeNode('id').nodeValue = 'c'; e.getAttributeNode('id').textContent = 'd'; e.removeAttributeNode(e.attributes[0]); });
 t('named map', e => { const a = document.createAttribute('id'); a.value = 'z'; e.attributes.setNamedItem(a); e.attributes.removeNamedItem('id'); e.setAttributeNode(a); });
 t('input', e => { e.value = 'x'; e.checked = true; e.defaultValue = 'y'; e.type = 'checkbox'; e.disabled = true; e.name = 'n'; e.placeholder = 'p'; e.maxLength = 3; e.required = true; e.width = 3; }, document.createElement('input'));
 t('link', e => { e.href = '/a'; e.hash = 'x'; e.search = '?q'; e.relList.add('noopener'); e.target = '_blank'; e.download = 'f'; }, document.createElement('a'));
 t('image', e => { e.alt = 'x'; e.width = 1; e.loading = 'lazy'; e.srcset = ''; e.sizes = '1px'; }, document.createElement('img'));
 t('details', e => { e.open = true; e.open = false; }, el('details', '<summary>s</summary>'));
 t('dialog', e => { e.show(); e.close(); e.showModal(); e.close(); }, el('dialog'));
 t('option', e => { e.label = 'l'; e.value = 'v'; e.defaultSelected = true; e.disabled = true; }, document.createElement('option'));
 return JSON.stringify(out, null, 1); })()
