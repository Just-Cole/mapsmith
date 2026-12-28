'use strict';
const $ = id => document.getElementById(id);
const esc = s => String(s).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const send = m => window.ipc.postMessage(JSON.stringify(m));
const act = (name, more) => send({ do: name, ...more });
let S = {}, tab = 'models', openMap = null, noteSeen = 0, noteTimer, modalOpen = false;

/* ---------- commands ---------- */
document.addEventListener('click', e => {
  const b = e.target.closest('[data-do]'); if (b) return act(b.dataset.do);
  const t = e.target.closest('[data-tool]'); if (t) return act('tool', { tool: t.dataset.tool });
  const p = e.target.closest('[data-tab]'); if (p) { tab = p.dataset.tab; tabs(); }
});
document.addEventListener('mousedown', e => {
  if (e.button === 0 && e.target.hasAttribute('data-drag')) act(e.detail === 2 ? 'maximize' : 'drag');
});
document.addEventListener('contextmenu', e => { if (e.target.tagName !== 'INPUT') e.preventDefault(); });
document.addEventListener('keydown', e => {
  const typing = e.target.tagName === 'INPUT' && e.target.type !== 'range', k = e.key.toLowerCase();
  if (e.ctrlKey || e.metaKey) {
    const c = { s: 'save', o: 'open', d: 'duplicate' }[k] || (!typing && { z: e.shiftKey ? 'redo' : 'undo', y: 'redo' }[k]);
    if (c) { e.preventDefault(); act(c); } else if ('rfgpu'.includes(k) || (k === 'a' && !typing)) e.preventDefault();
    return;
  }
  if (/^F\d+$/.test(e.key)) return e.preventDefault();
  if (typing || modalOpen) return;
  const c = { delete: 'delete', escape: 'cancel', f: 'focus', g: 'ground', x: 'snap' }[k];
  if (c) act(c);
  const t = { 1: 'select', 2: 'move', 3: 'rotate' }[k];
  if (t) act('tool', { tool: t });
});

function tabs() {
  document.querySelectorAll('[data-tab]').forEach(b => b.setAttribute('aria-selected', b.dataset.tab === tab));
  document.querySelectorAll('[data-panel]').forEach(p => p.hidden = p.dataset.panel !== tab);
  if (tab === 'models') search(); else if (tab === 'maps' && openMap !== null) searchMap();
}
let wait;
const search = () => { clearTimeout(wait); wait = setTimeout(() => act('find', { in: 'models', text: $('q-models').value }), 120); };
const searchMap = () => { clearTimeout(wait); wait = setTimeout(() => act('find', { in: 'map', map: openMap, text: $('q-map').value }), 120); };
$('q-models').oninput = search;
$('q-map').oninput = searchMap;
$('models').onclick = e => { const r = e.target.closest('[data-model]'); if (r) act('place', { model: +r.dataset.model }); };
$('entities').onclick = e => { const r = e.target.closest('[data-index]'); if (r) act('select', { map: openMap, index: +r.dataset.index, focus: true }); };
$('maps').onclick = e => {
  const r = e.target.closest('[data-map]'); if (!r) return;
  const m = +r.dataset.map;
  if (e.target.closest('[data-target]')) return act('target', { map: m });
  openMap = openMap === m ? null : m; $('q-map').value = ''; if (openMap !== null) searchMap(); draw();
};
const addMap = () => { act('new_map', { name: $('new-name').value }); $('new-name').value = ''; };
$('new-map').onclick = addMap;
$('new-name').onkeydown = e => { if (e.key === 'Enter') addMap(); };
$('goto').onkeydown = e => { if (e.key === 'Enter') { act('goto', { at: e.target.value }); e.target.blur(); } };
$('layers').onclick = e => { const b = e.target.closest('[data-layer]'); if (b) act(b.dataset.what, { index: +b.dataset.layer }); };
$('detail').oninput = e => act('detail', { value: +e.target.value });
$('textures').onchange = e => act('textures', { value: +e.target.value });
// Put text on the clipboard, and say so on the button for a moment.
const copy = (button, text) => {
  const t = document.createElement('textarea'), was = button.dataset.was ??= button.textContent; t.value = text;
  document.body.append(t); t.select(); const ok = document.execCommand('copy'); t.remove();
  button.textContent = ok ? 'Copied' : "Couldn't copy"; setTimeout(() => button.textContent = was, 2000);
};
$('ai').onclick = e => copy(e.target, JSON.stringify({ mcpServers: { mapsmith: { command: S.program, args: ['--mcp'] } } }, null, 2));
$('copy').onclick = e => {
  const m = S.map, s = m.stats;
  copy(e.target, [`Mapsmith ${S.version}`, `Graphics: ${S.graphics}, ${s.memory} MB used`, `Folder: ${S.folder}`, `On top: ${m.layers.map(l => l.name).join(', ') || 'nothing'}`,
    `${S.fps} fps, ${s.objects} objects, ${s.triangles} triangles, ${s.draws} draws, ${s.waiting} still loading`,
    `Milliseconds a frame: loading ${m.times[0]}, choosing ${m.times[1]}, culling ${m.times[2]}, drawing ${m.times[3]}`,
    `Draw distance ${m.detail.toFixed(1)}, textures ${m.textures}, window ${innerWidth} x ${innerHeight}`, `At ${m.eye.join(', ')}`,
    `Missing textures (${m.missingCount}):`, ...m.missing.map(([a, b]) => `  ${a} in ${b}`), `Files that didn't open (${m.problems.length}):`, ...m.problems.map(p => '  ' + p)].join('\n'));
};
$('update').onclick = () => act('update');
$('recent').onclick = e => { const r = e.target.closest('[data-path]'); if (r) act('open', { path: r.dataset.path }); };

/* ---------- the hole the map is drawn in ---------- */
let sent = '';
function place() {
  const r = $('view').getBoundingClientRect(), hide = modalOpen || $('work').hidden;
  const m = JSON.stringify({ do: 'viewport', x: r.x, y: r.y, w: hide ? 0 : r.width, h: hide ? 0 : r.height, scale: devicePixelRatio });
  if (m !== sent) { sent = m; window.ipc.postMessage(m); }
}
new ResizeObserver(place).observe($('view'));
addEventListener('resize', place);

/* ---------- edges of the window, which has no frame of its own ---------- */
const edge = e => {
  const n = 5, v = e.clientY < n ? 'n' : e.clientY > innerHeight - n ? 's' : '', h = e.clientX < n ? 'w' : e.clientX > innerWidth - n ? 'e' : '';
  return S.maximized ? '' : v + h;
};
document.addEventListener('mousemove', e => { const d = edge(e); document.documentElement.style.cursor = d ? d + '-resize' : ''; });
document.addEventListener('mousedown', e => { const d = edge(e); if (d && e.button === 0) { e.stopImmediatePropagation(); e.preventDefault(); act('resize', { edge: d }); } }, true);

/* ---------- state from the app ---------- */
const put = (el, html) => { if (el._h !== html) { el._h = html; el.innerHTML = html; } };
const num = n => (Math.round(n * 1000) / 1000).toString();
window.ui = s => { S = s; draw(); };

function draw() {
  const m = S.map;
  $('work').hidden = !m; $('welcome').hidden = !!m;
  $('title').textContent = S.folder ? S.folder + (m && m.dirty ? '  (unsaved changes)' : '') : '';
  $('update').hidden = !S.update; if (S.update) $('update').textContent = S.updating ? 'Updating' : `Update to ${S.update}`;
  $('update').disabled = !!S.updating;
  $('save').disabled = !m || !m.dirty; $('undo').disabled = !m || !m.undo; $('redo').disabled = !m || !m.redo;
  $('undo').title = m && m.undo ? `Undo: ${m.undo} (Ctrl+Z)` : 'Undo (Ctrl+Z)'; $('redo').title = m && m.redo ? `Redo: ${m.redo} (Ctrl+Y)` : 'Redo (Ctrl+Y)';
  modal(S.confirm);
  if (m) drawMap(m); else drawWelcome();
  place();
}
function drawWelcome() {
  const busy = S.loading;
  $('welcome-title').textContent = busy ? 'Opening' : S.error ? "That didn't open" : 'Open a map';
  $('welcome-text').textContent = busy || S.error || 'Choose your GTA V Legacy folder to see the whole map, or a FiveM resource folder to work on just that.';
  $('welcome-open').hidden = !!busy;
  put($('recent'), busy ? '' : (S.recent || []).map(p => `<button class="row" data-path="${esc(p)}"><span>${esc(p)}</span></button>`).join(''));
  note(S.version ? `Mapsmith ${S.version}` : '', false); $('stats').textContent = '';
}
function note(text, bad) { $('note').textContent = text; document.querySelector('footer').className = bad ? 'bad' : ''; }
function drawMap(m) {
  if (m.note.id !== noteSeen) {
    noteSeen = m.note.id; clearTimeout(noteTimer); note(m.note.text, m.note.bad);
    noteTimer = setTimeout(() => { noteTimer = 0; draw(); }, m.note.bad ? 9000 : 5000);
    if (openMap !== null) searchMap();
  } else if (!noteTimer) note(m.placing ? `Click where ${m.placing} should go. Esc to cancel.` : 'Click to select. Drag with the right button to look, WASD to fly, Shift for faster.', false);
  if (m.placing) note(`Click where ${m.placing} should go. Esc to cancel.`, false);
  const s = m.stats;
  $('stats').textContent = `${s.waiting ? `Loading ${s.waiting}   ` : ''}${m.eye.map(v => v.toFixed(1)).join(', ')}   ${s.objects.toLocaleString()} objects   ${(s.triangles / 1e6).toFixed(1)}M triangles   ${S.fps || 0} fps`;
  document.querySelectorAll('[data-tool]').forEach(b => b.setAttribute('aria-pressed', b.dataset.tool === m.tool));
  $('snap').setAttribute('aria-pressed', m.snap);
  document.querySelectorAll('.needs').forEach(b => b.disabled = !m.selected);

  const f = m.found;
  if (f && f.in === 'models') {
    $('models-hint').textContent = f.total ? `${f.total.toLocaleString()} models${f.total > f.list.length ? `, showing ${f.list.length}` : ''}. Click one, then click the map.` : 'No models match.';
    put($('models'), f.list.map(x => `<button class="row" data-model="${x.model}"><span>${esc(x.name)}</span><small>${x.note}</small></button>`).join(''));
  }
  if (openMap !== null && !m.maps.some(x => x.map === openMap)) openMap = null;
  $('in-map').hidden = openMap === null;
  put($('maps'), m.maps.map(x => `<button class="row${x.map === openMap ? ' on' : ''}" data-map="${x.map}"><span>${x.changed ? '<b class="mark">● </b>' : ''}${esc(x.name)}</span><small data-target="1" title="New objects go into the marked map">${x.target ? 'adding here' : x.count}</small></button>`).join('') || '<p class="empty">No maps here.</p>');
  if (openMap !== null && f && f.in === 'map' && f.map === openMap) {
    const sel = m.selected;
    put($('entities'), f.list.map(x => `<button class="row${sel && sel.map === openMap && sel.index === x.index ? ' on' : ''}" data-index="${x.index}"><span>${esc(x.name)}</span><small>${x.index}</small></button>`).join('') + (f.total > f.list.length ? `<p class="empty">Showing ${f.list.length} of ${f.total.toLocaleString()}. Search to narrow it.</p>` : '') || '<p class="empty">Nothing in this map.</p>');
  }
  put($('layers'), (S.layering ? '<p class="empty">Reading the folders</p>' : '') + m.layers.map((l, i) => `<div class="layer"><b>${esc(l.name)}</b><small>${l.models} model types, ${l.maps} maps</small>${
    l.problem ? `<small class="bad">${esc(l.problem)}</small>` : ''}${l.placed ? '' : '<small>Nothing in it says where it goes. Find it under Models and click the map to place it.</small>'}
    <div>${l.placed ? `<button data-what="goto_layer" data-layer="${i}">Go to it</button>` : ''}<button data-what="remove_layer" data-layer="${i}">Remove</button></div></div>`).join(''));
  if (document.activeElement !== $('detail')) $('detail').value = m.detail;
  $('detail-now').textContent = Math.round(m.detail * 100) + '%'; $('textures').value = m.textures;
  put($('report'), (m.searching ? `<p>Searching every texture file for missing ones, ${Math.round(m.searching[0] / m.searching[1] * 100)}%</p>` : '') + (m.missingCount ? `<h2>${m.missingCount} missing textures nearby</h2>` + m.missing.map(([t, by]) => `<div>${esc(t)} <small>in ${esc(by)}</small></div>`).join('') : '<p>No missing textures so far.</p>')
    + (m.problems.length ? '<h2>Files that didn\'t open</h2>' + m.problems.map(p => `<div>${esc(p)}</div>`).join('') : '')
    + `<h2>Graphics</h2><div>${esc(S.graphics || '')}, using ${s.memory} MB<br>${s.draws.toLocaleString()} draws a frame</div>`);
  inspector(m.selected);
}

let shown;
function inspector(s) {
  const key = s && `${s.map}/${s.index}/${s.name}`, el = $('inspector');
  if (key !== shown) {
    shown = key;
    if (!s) { el.innerHTML = '<p class="empty">Nothing selected. Click something in the map, or add a model from the list on the left.</p>'; return; }
    const three = (field, names) => names.map((n, i) => `<label><span>${n}</span><input data-field="${field}" data-part="${i}" spellcheck="false" aria-label="${field} ${n}"></label>`).join('');
    el.innerHTML = `<div class="name">${esc(s.name)}</div><div class="sub">${s.kind} in ${esc(s.mapName)}</div>
      <h2>Position</h2><div class="nums">${three('position', ['X', 'Y', 'Z'])}</div>
      <h2>Rotation</h2><div class="nums">${three('rotation', ['X', 'Y', 'Z'])}</div>
      <h2>Scale</h2><div class="nums"><label><span>XY</span><input data-field="scale" data-part="0" aria-label="scale across"></label><label><span>Z</span><input data-field="scale" data-part="2" aria-label="scale up"></label></div>
      <h2>Draw distance</h2><div class="nums"><label><span>m</span><input data-field="lod" data-part="0" aria-label="draw distance"></label></div>
      <h2>Model</h2><div class="one"><input id="swap" spellcheck="false" aria-label="Model name"><button id="swap-go">Swap</button></div>
      <div class="facts">${s.textures ? `Textures: ${esc(s.textures)}` : ''}${s.rooms && s.rooms.length ? `<br>Rooms: ${s.rooms.map(esc).join(', ')}` : ''}</div>`;
    $('swap').value = s.name;
    $('swap-go').onclick = () => act('swap', { name: $('swap').value });
  }
  if (!s) return;
  const v = { position: s.position, rotation: s.rotation, scale: [s.scale[0], 0, s.scale[1]], lod: [s.lod] };
  el.querySelectorAll('[data-field]').forEach(i => { if (document.activeElement !== i) i.value = num(v[i.dataset.field][+i.dataset.part]); });
}
$('inspector').addEventListener('keydown', e => {
  if (e.key === 'Enter') { if (e.target.id === 'swap') $('swap-go').click(); e.target.blur(); }
  if (e.key === 'Escape') { e.target.dataset.cancel = '1'; e.target.blur(); }
});
$('inspector').addEventListener('focusin', e => { if (e.target.dataset.field) { e.target._was = e.target.value; e.target.select(); } });
$('inspector').addEventListener('focusout', e => {
  const i = e.target; if (!i.dataset.field) return;
  if (i.dataset.cancel) { delete i.dataset.cancel; return draw(); }
  if (i.value !== i._was) act('set', { field: i.dataset.field, part: +i.dataset.part, value: i.value.trim() === '' ? null : Number(i.value) });
});

function modal(c) {
  modalOpen = !!c; $('modal').hidden = !c;
  if (!c || $('modal')._c === c.text) { if (!c) $('modal')._c = ''; return; }
  $('modal')._c = c.text; $('modal-text').textContent = c.text;
  $('modal-buttons').innerHTML = c.buttons.map(([label, name], i) => `<button data-do="${name}"${i === 0 ? ' class="primary"' : ''}>${esc(label)}</button>`).join('');
  $('modal-buttons').firstElementChild.focus();
}
tabs(); act('ready');
