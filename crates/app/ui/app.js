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
  const c = { delete: 'delete', escape: 'cancel', f: 'focus', g: 'ground', x: 'snap', c: 'solid_view', enter: e.target.tagName === 'BUTTON' ? null : 'enter' }[k];
  if (c) act(c);
  const t = { 1: 'select', 2: 'move', 3: 'rotate' }[k];
  if (t) act('tool', { tool: t });
});

function tabs() {
  document.querySelectorAll('[data-tab]').forEach(b => b.setAttribute('aria-selected', b.dataset.tab === tab));
  document.querySelectorAll('[data-panel]').forEach(p => p.hidden = p.dataset.panel !== tab);
  if (tab === 'models') search(); else if (tab === 'maps' && openMap !== null) searchMap(); else if (tab === 'inside') searchInside();
}
let wait;
const search = () => { clearTimeout(wait); wait = setTimeout(() => act('find', { in: 'models', text: $('q-models').value }), 120); };
const searchMap = () => { clearTimeout(wait); wait = setTimeout(() => act('find', { in: 'map', map: openMap, text: $('q-map').value }), 120); };
const searchInside = () => { clearTimeout(wait); wait = setTimeout(() => act('find', { in: 'inside', text: $('q-inside').value }), 120); };
$('q-inside').oninput = searchInside;
$('in-list').onclick = e => { const r = e.target.closest('[data-index]'); if (r) act('select', { index: +r.dataset.index, focus: !e.shiftKey, add: e.shiftKey }); };
for (const id of ['rooms', 'portals']) $(id).onclick = e => { const r = e.target.closest('[data-piece]'); if (r) act('piece', { kind: r.dataset.piece, index: +r.dataset.n }); };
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
$('new-mlo').onclick = () => { act('new_mlo', { name: $('new-name').value }); };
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
    if (m.inside) searchInside();
    if (openMap !== null) searchMap();
  } else if (!noteTimer) note(m.placing ? `Click where ${m.placing} should go. Esc to cancel.` : 'Click to select. Drag with the right button to look, WASD to fly, Shift for faster.', false);
  if (m.placing) note(`Click where ${m.placing} should go. Esc to cancel.`, false);
  const s = m.stats;
  $('stats').textContent = `${s.waiting ? `Loading ${s.waiting}   ` : ''}${m.eye.map(v => v.toFixed(1)).join(', ')}   ${s.objects.toLocaleString()} objects   ${(s.triangles / 1e6).toFixed(1)}M triangles   ${S.fps || 0} fps`;
  document.querySelectorAll('[data-tool]').forEach(b => b.setAttribute('aria-pressed', b.dataset.tool === m.tool));
  $('snap').setAttribute('aria-pressed', m.snap);
  document.querySelectorAll('.needs').forEach(b => b.disabled = !m.selected && !(m.inside && m.inside.piece && ['delete', 'focus'].includes(b.dataset.do)));

  const f = m.found;
  if (f && f.in === 'models') {
    $('models-hint').textContent = f.total ? `${f.total.toLocaleString()} model${f.total === 1 ? "" : "s"}${f.total > f.list.length ? `, showing ${f.list.length}` : ''}. Click one, then click the map.` : 'No models match.';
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
  $('solid-view').setAttribute('aria-pressed', m.solidView);
  insidePanel(m);
  inspector(m);
}

let shown;
const three = (field, names, attr = 'data-field') => names.map((n, i) => `<label><span>${n}</span><input ${attr}="${field}" data-part="${i}" spellcheck="false" aria-label="${field} ${n}"></label>`).join('');
const one = (field, unit, attr = 'data-piece-field') => `<div class="nums"><label>${unit ? `<span>${unit}</span>` : ''}<input ${attr}="${field}" data-part="0" spellcheck="false" aria-label="${field}"></label></div>`;
const roomPick = (inn, id, attrs) => `<div class="one"><select id="${id}" ${attrs || ''} aria-label="Room">${inn.rooms.map((r, i) => `<option value="${i}">${esc(r.name)}${i ? '' : ' (outside)'}</option>`).join('')}</select></div>`;

function inspector(m) {
  const s = m.selected, inn = m.inside, piece = !s && inn && inn.piece, el = $('inspector');
  const names = inn ? inn.rooms.map(r => r.name).join() + inn.portals.length : '';
  const key = piece ? `${piece}/${names}/${inn.portals[piece[1]] && inn.portals[piece[1]].upright}` : s ? `${s.map}/${s.index}/${s.name}/${s.count}/${names}` : inn ? 'inside' : '';
  if (key !== shown) {
    shown = key;
    if (piece) el.innerHTML = pieceForm(inn, piece);
    else if (!s) el.innerHTML = inn
      ? '<p class="empty">Click something in the interior, pick a room or doorway on the left, or add a model from Models.</p><p class="empty">Everything here is measured from the interior\'s own middle, wherever it stands in the world.</p>'
      : '<p class="empty">Nothing selected. Click something in the map, or add a model from the list on the left.</p><p class="empty">Shift+click adds to the selection, and Shift+drag selects everything in a box.</p>';
    else if (s.count > 1) el.innerHTML = `<div class="name">${s.count} selected</div><div class="sub">Move, turn, copy, drop or delete them together. They turn about the last one you picked, ${esc(s.name)}.</div>${
      inn ? `<h2>Room</h2>${roomPick(inn, 'belong')}` : ''}`;
    else {
      el.innerHTML = `<div class="name">${esc(s.name)}</div><div class="sub">${s.kind} in ${esc(s.mapName)}</div>${
        s.mlo ? '<div class="acts"><button data-do="enter" class="primary">Edit inside</button></div>' : ''}
      <h2>Position</h2><div class="nums">${three('position', ['X', 'Y', 'Z'])}</div>
      <h2>Rotation</h2><div class="nums">${three('rotation', ['X', 'Y', 'Z'])}</div>
      <h2>Scale</h2><div class="nums"><label><span>XY</span><input data-field="scale" data-part="0" aria-label="scale across"></label><label><span>Z</span><input data-field="scale" data-part="2" aria-label="scale up"></label></div>
      ${inn ? `<h2>Room</h2>${roomPick(inn, 'belong')}${inn.portals.length ? `<h2>Door for</h2><div class="one"><select id="door" aria-label="Doorway it closes"><option value="">Not a door</option>${inn.portals.map((p, i) => `<option value="${i}">${esc(way(inn, p))}</option>`).join('')}</select></div>` : ''}` : ''}
      <h2>Draw distance</h2><div class="nums"><label><span>m</span><input data-field="lod" data-part="0" aria-label="draw distance"></label></div>
      ${s.mlo ? '' : '<h2>Model</h2><div class="one"><input id="swap" spellcheck="false" aria-label="Model name"><button id="swap-go">Swap</button></div>'}
      <div class="facts">${s.textures && !s.mlo ? `Textures: ${esc(s.textures)}` : ''}${s.rooms && s.rooms.length ? `Rooms: ${s.rooms.map(esc).join(', ')}` : ''}</div>`;
      if (!s.mlo) { $('swap').value = s.name; $('swap-go').onclick = () => act('swap', { name: $('swap').value }); }
    }
    if ($('belong')) $('belong').onchange = e => act('belong', { room: +e.target.value });
    if ($('door')) $('door').onchange = e => act('belong', e.target.value === '' ? {} : { portal: +e.target.value });
    el.querySelectorAll('select[data-piece-field]').forEach(x => x.onchange = () => act('set_piece', { field: x.dataset.pieceField, value: +x.value }));
    el.querySelectorAll('button[data-piece-field]').forEach(x => x.onclick = () => act('set_piece', { field: x.dataset.pieceField }));
  }
  const fill = (x, v) => { if (document.activeElement !== x) x.value = typeof v === 'number' ? num(v) : v; };
  if (piece) {
    const p = inn[piece[0] + 's'][piece[1]];
    el.querySelectorAll('input[data-piece-field],select[data-piece-field]').forEach(x => { const v = p[x.dataset.pieceField]; fill(x, x.tagName === 'SELECT' ? String(v) : Array.isArray(v) ? v[+x.dataset.part] : v); });
  } else if (s) {
    const v = { position: s.position, rotation: s.rotation, scale: [s.scale[0], 0, s.scale[1]], lod: [s.lod] };
    el.querySelectorAll('[data-field]').forEach(x => fill(x, v[x.dataset.field][+x.dataset.part]));
    if ($('belong')) fill($('belong'), s.room === null ? '' : String(s.room));
    if ($('door')) fill($('door'), s.portal === null ? '' : String(s.portal));
  }
}
const way = (inn, p) => `${inn.rooms[p.from] ? inn.rooms[p.from].name : '?'} to ${p.to === 0 ? 'outside' : inn.rooms[p.to] ? inn.rooms[p.to].name : '?'}`;
function pieceForm(inn, [kind, i]) {
  if (kind === 'room' && i === 0) return '<div class="name">limbo</div><div class="sub">Stands for the outside. Walls and roofs seen from the street belong here, but no more than about 12 things.</div>';
  if (kind === 'room') return `<div class="name">Room</div><div class="sub">Drag its handles to move it, or type the corners.</div>
    <h2>Name</h2>${one('name')}<h2>Lowest corner</h2><div class="nums">${three('min', ['X', 'Y', 'Z'], 'data-piece-field')}</div>
    <h2>Highest corner</h2><div class="nums">${three('max', ['X', 'Y', 'Z'], 'data-piece-field')}</div>
    <h2>Lighting (timecycle)</h2>${one('timecycle')}<h2>Flags</h2>${one('flags')}
    <div class="acts"><button data-piece-field="fit">Fit to objects</button><button data-do="delete">Delete room</button></div>`;
  const p = inn.portals[i];
  return `<div class="name">Doorway</div><div class="sub">${p.to === 0 ? 'Leads outside. Its line has to point out of the building.' : 'Joins two rooms. Without one, nobody can see from one into the other.'}</div>
    <h2>From</h2>${roomPick(inn, 'p-from', 'data-piece-field="from"')}<h2>To</h2>${roomPick(inn, 'p-to', 'data-piece-field="to"')}
    ${p.upright ? `<h2>Middle of its lower edge</h2><div class="nums">${three('position', ['X', 'Y', 'Z'], 'data-piece-field')}</div>
    <h2>Width and height</h2><div class="nums"><label><span>W</span><input data-piece-field="width" aria-label="width"></label><label><span>H</span><input data-piece-field="height" aria-label="height"></label></div>
    <h2>Faces</h2>${one('heading', '°')}` : '<p class="empty">This one is tilted, so move it with its handles.</p>'}
    <h2>Flags</h2>${one('flags')}
    <div class="acts"><button data-piece-field="flip">Flip</button><button data-do="delete">Delete doorway</button></div>`;
}
$('inspector').addEventListener('keydown', e => {
  if (e.key === 'Enter' && e.target.tagName === 'INPUT') { if (e.target.id === 'swap') $('swap-go').click(); e.target.blur(); }
  if (e.key === 'Escape') { e.target.dataset.cancel = '1'; e.target.blur(); }
});
const typed = i => i.tagName === 'INPUT' && (i.dataset.field || i.dataset.pieceField);
$('inspector').addEventListener('focusin', e => { if (typed(e.target)) { e.target._was = e.target.value; e.target.select(); } });
$('inspector').addEventListener('focusout', e => {
  const i = e.target; if (!typed(i)) return;
  if (i.dataset.cancel) { delete i.dataset.cancel; return draw(); }
  if (i.value === i._was) return;
  const words = ['name', 'timecycle'].includes(i.dataset.pieceField), v = words ? i.value : i.value.trim() === '' ? null : Number(i.value);
  act(i.dataset.field ? 'set' : 'set_piece', { field: i.dataset.field || i.dataset.pieceField, part: +(i.dataset.part || 0), value: v });
});

let wasIn = false, hadIn = -1;
function insidePanel(m) {
  const n = m.inside;
  $('tab-inside').hidden = !n;
  // Going in or out is when the lists on the left change what they're for.
  if (!!n !== wasIn) { wasIn = !!n; $('q-inside').value = ''; tab = n ? 'inside' : tab === 'inside' ? 'maps' : tab; tabs(); }
  if (!n) return;
  if (n.objects !== hadIn) { hadIn = n.objects; if (tab === 'inside') searchInside(); }
  $('in-name').textContent = n.name;
  const on = (k, i) => n.piece && n.piece[0] === k && n.piece[1] === i ? ' on' : '';
  put($('rooms'), n.rooms.map((r, i) => `<button class="row${on('room', i)}" data-piece="room" data-n="${i}"><span>${esc(r.name)}</span><small>${i ? '' : 'outside, '}${r.objects}</small></button>`).join(''));
  put($('portals'), n.portals.map((p, i) => `<button class="row${on('portal', i)}" data-piece="portal" data-n="${i}"><span>${esc(way(n, p))}</span><small>${p.objects ? p.objects + (p.objects > 1 ? ' doors' : ' door') : ''}</small></button>`).join('') || '<p class="empty">None yet.</p>');
  $('make-solid').disabled = n.making; $('make-solid').textContent = n.making ? 'Working' : n.solid ? 'Make it again' : 'Make collision';
  $('solid-hint').textContent = n.solid ? 'It has a collision file. Making it again replaces that with one traced from what\'s in here.' : 'Makes walls and floors solid, following the shape of whatever in here isn\'t solid already.';
  put($('in-check'), n.check.map(c => `<div>${esc(c)}</div>`).join(''));
  const f = m.found, sel = m.selected;
  if (f && f.in === 'inside') put($('in-list'), f.list.map(x => `<button class="row${sel && sel.index === x.index ? ' on' : ''}" data-index="${x.index}"><span>${esc(x.name)}</span><small>${x.index}</small></button>`).join('') || '<p class="empty">Nothing in here yet. Add models from Models.</p>');
}

function modal(c) {
  modalOpen = !!c; $('modal').hidden = !c;
  if (!c || $('modal')._c === c.text) { if (!c) $('modal')._c = ''; return; }
  $('modal')._c = c.text; $('modal-text').textContent = c.text;
  $('modal-buttons').innerHTML = c.buttons.map(([label, name], i) => `<button data-do="${name}"${i === 0 ? ' class="primary"' : ''}>${esc(label)}</button>`).join('');
  $('modal-buttons').firstElementChild.focus();
}
tabs(); act('ready');
