'use strict';
const $ = id => document.getElementById(id);
const status = t => { $('status').textContent = t; };
const esc = s => String(s).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const KINDS = { ydr: 0, ytd: 1, ymap: 2, ytyp: 3 };
const phone = matchMedia('(pointer: coarse)').matches;

/* ---------- core (Rust) ---------- */
let core;
async function startCore() {
  const wasm = self.CORE_WASM
    ? Uint8Array.from(atob(self.CORE_WASM), c => c.charCodeAt(0))
    : await (await fetch('core.wasm')).arrayBuffer();
  core = (await WebAssembly.instantiate(wasm, {})).instance.exports;
}
function readFile(kind, bytes) {
  const p = core.ms_alloc(bytes.length);
  new Uint8Array(core.memory.buffer, p, bytes.length).set(bytes);
  const r = core.ms_open(kind, p, bytes.length, phone ? 512 : 1024);
  core.ms_free(p, bytes.length);
  const [total, jl] = new Uint32Array(core.memory.buffer, r, 2);
  const out = new Uint8Array(core.memory.buffer, r, total).slice();
  core.ms_free(r, total);
  const json = JSON.parse(new TextDecoder().decode(out.subarray(8, 8 + jl)));
  if (json.error) throw new Error(json.error);
  return { json, data: out.subarray(8 + jl) };
}
function joaat(s) {
  let h = 0;
  for (const c of new TextEncoder().encode(s.toLowerCase())) { h = h + c | 0; h = h + (h << 10) | 0; h ^= h >>> 6; }
  h = h + (h << 3) | 0; h ^= h >>> 11; return (h + (h << 15) | 0) >>> 0;
}

/* ---------- what's open ---------- */
const files = [];              // {name, kind, error, ...}
const models = new Map();      // name hash -> model
const dicts = new Map();       // file name -> Map(texture name -> texture)
const types = new Map();       // archetype hash -> archetype
const names = new Map();       // hash -> text
let current = null;            // {model} or {map}
let tab = 'Files';

async function openFiles(list) {
  let show = null;
  for (const f of list) {
    const ext = f.name.split('.').pop().toLowerCase(), stem = f.name.replace(/\.[^.]*$/, '').toLowerCase();
    const rec = { name: f.name, kind: ext };
    const old = files.findIndex(x => x.name === f.name);
    if (old >= 0) { drop(files[old]); files.splice(old, 1); }
    files.push(rec);
    if (!(ext in KINDS)) { rec.error = `Can't open .${ext} files yet`; continue; }
    status(`Reading ${f.name}`);
    await new Promise(r => setTimeout(r));
    try {
      const { json, data } = readFile(KINDS[ext], new Uint8Array(await f.arrayBuffer()));
      rec.json = json;
      names.set(joaat(stem), stem);
      if (ext === 'ydr') { rec.model = uploadModel(stem, json, data); models.set(joaat(stem), rec.model); show = show || { model: rec.model }; }
      if (ext === 'ytd') { rec.textures = uploadTextures(json.textures, data); dicts.set(f.name, rec.textures); }
      if (ext === 'ytyp') json.archetypes.forEach(a => types.set(a.name, a));
      if (ext === 'ymap') rec.map = json;
    } catch (e) { rec.error = e.message; }
  }
  const map = files.filter(f => f.map && list.some(l => l.name === f.name)).map(f => ({ map: f, items: placements(f.map) })).find(m => m.items.some(i => i.model));
  if (map) show = map;
  if (show || !current) display(show); else { refresh(); render(); }
}
function drop(rec) {
  if (rec.model) {
    rec.model.meshes.forEach(m => { gl.deleteVertexArray(m.vao); gl.deleteBuffer(m.vb); gl.deleteBuffer(m.ib); });
    rec.model.textures.forEach(t => t.gl && gl.deleteTexture(t.gl));
    if (models.get(joaat(rec.model.name)) === rec.model) models.delete(joaat(rec.model.name));
    if (current && (current.model === rec.model || current.items)) current = null;
  }
  if (rec.textures) { rec.textures.forEach(t => t.gl && gl.deleteTexture(t.gl)); dicts.delete(rec.name); }
  if (rec.map && current && current.map === rec) current = null;
}

/** Entities in a map with interiors opened up, each tied to its model when that is loaded. */
function placements(map) {
  const out = [];
  const add = (e, pos, rot, depth) => {
    const t = types.get(e.archetype);
    out.push({ e, pos, rot, model: models.get(e.archetype) });
    if (t && depth < 2) for (const c of t.entities) add(c, vadd(pos, qrot(rot, c.position)), qmul(rot, c.rotation), depth + 1);
  };
  map.entities.forEach(e => add(e, e.position, e.rotation, 0));
  return out;
}
function display(what) {
  current = what;
  $('hint').hidden = !!what;
  $('title').textContent = !what ? '' : what.model ? what.model.name + '.ydr' : what.map.name;
  if (what) frame(); else render();
  refresh();
}
function findTexture(model, name) {
  if (!name) return null;
  const own = model.textures.get(name);
  if (own) return own;
  for (const d of dicts.values()) if (d.has(name)) return d.get(name);
  return null;
}

/* ---------- panels ---------- */
const count = (n, one, many = one + 's') => `${n.toLocaleString()} ${n === 1 ? one : many}`;
function refresh() {
  const m = current && current.model;
  const list = m ? ['Files', 'Materials', 'Textures'] : current ? ['Files', 'Entities'] : ['Files'];
  if (!list.includes(tab)) tab = 'Files';
  $('tabs').innerHTML = list.map(t => `<button role="tab" aria-selected="${t === tab}" data-tab="${t}">${t}</button>`).join('');
  const p = $('panel');
  if (tab === 'Files') {
    p.innerHTML = files.map((f, i) => {
      const on = current && (current.model ? current.model === f.model : current.map === f);
      const d = f.error ? `<small class="bad">${esc(f.error)}</small>` : `<small>${esc(
        f.model ? `${count(f.model.tris, 'triangle')}, ${count(f.model.shaders.length, 'material')}`
        : f.textures ? count(f.textures.size, 'texture')
        : f.map ? count(f.map.entities.length, 'entity', 'entities')
        : count(f.json.archetypes.length, 'type'))}</small>`;
      return `<button class="row${on ? ' on' : ''}" data-file="${i}"><div><b>${esc(f.name)}</b>${d}</div></button>`;
    }).join('') || '<p>Nothing open. This reads .ydr, .ytd, .ymap and .ytyp files.</p>';
  } else if (tab === 'Materials') {
    p.innerHTML = m.shaders.map(s => `<div class="row"><div><b>${esc(s.name)}</b>${
      !s.diffuse ? '<small>No texture</small>' : findTexture(m, s.diffuse) ? `<small>${esc(s.diffuse)}</small>`
      : `<small class="bad">Missing texture: ${esc(s.diffuse)}</small>`}</div></div>`).join('') || '<p>No materials.</p>';
  } else if (tab === 'Textures') {
    const all = [...m.textures.values()];
    p.innerHTML = all.map((t, i) => `<div class="row">${t.px ? `<canvas data-tex="${i}"></canvas>` : ''}<div><b>${esc(t.name)}</b>${
      t.error ? `<small class="bad">${esc(t.error)}</small>` : `<small>${t.width} × ${t.height}, ${esc(t.format)}</small>`}</div></div>`).join('') || '<p>No textures inside this model.</p>';
    p.querySelectorAll('canvas').forEach(c => {
      const t = all[c.dataset.tex]; c.width = t.w; c.height = t.h;
      c.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(t.px.buffer, t.px.byteOffset, t.px.length), t.w, t.h), 0, 0);
    });
  } else {
    const more = current.items.length - 300;
    p.innerHTML = current.items.slice(0, 300).map((it, i) => `<button class="row" data-ent="${i}"><div><b>${esc(names.get(it.e.archetype) || '0x' + it.e.archetype.toString(16).toUpperCase())}</b><small${
      it.model ? '' : ' class="bad"'}>${it.model ? it.pos.map(v => v.toFixed(2)).join(', ') : 'Model not open'}</small></div></button>`).join('') + (more > 0 ? `<p>And ${more.toLocaleString()} more.</p>` : '');
  }
}
$('tabs').onclick = e => { const b = e.target.closest('[data-tab]'); if (b) { tab = b.dataset.tab; refresh(); } };
$('panel').onclick = e => {
  const f = e.target.closest('[data-file]'), n = e.target.closest('[data-ent]');
  if (f) { const r = files[f.dataset.file]; if (r.model) display({ model: r.model }); else if (r.map) display({ map: r, items: placements(r.map) }); }
  if (n) { const it = current.items[n.dataset.ent]; frame(it); }
};
$('pick').onchange = async e => { const l = [...e.target.files]; e.target.value = ''; await openFiles(l); };
addEventListener('dragover', e => e.preventDefault());
addEventListener('drop', e => { e.preventDefault(); openFiles([...e.dataTransfer.files]); });

/* ---------- maths (z is up, as in the game) ---------- */
const vadd = (a, b) => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const vmul = (a, s) => [a[0] * s, a[1] * s, a[2] * s];
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const qmul = (a, b) => [
  a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1], a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
  a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3], a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2]];
const qrot = (q, v) => { const t = vmul(cross(q, v), 2); return vadd(vadd(v, vmul(t, q[3])), cross(q, t)); };

/* ---------- camera ---------- */
const cam = { walk: false, yaw: 0.8, pitch: -0.6, dist: 10, at: [0, 0, 0], size: 10, move: [0, 0], lift: 0 };
const forward = () => { const c = Math.cos(cam.pitch); return [Math.sin(cam.yaw) * c, Math.cos(cam.yaw) * c, Math.sin(cam.pitch)]; };
const right = () => [Math.cos(cam.yaw), -Math.sin(cam.yaw), 0];
const eye = () => cam.walk ? cam.at : vadd(cam.at, vmul(forward(), -cam.dist));
/** Fit something in view: one placed item, or everything open. */
function frame(item) {
  let lo = [Infinity, Infinity, Infinity], hi = [-Infinity, -Infinity, -Infinity];
  const items = item ? [item] : current.model ? [{ model: current.model, pos: [0, 0, 0], rot: [0, 0, 0, 1] }] : current.items.filter(i => i.model);
  for (const i of items) {
    const c = i.model ? vadd(i.pos, qrot(i.rot, i.model.center)) : i.pos, r = i.model ? i.model.radius * Math.max(...(i.e ? i.e.scale : [1])) : 2;
    for (let k = 0; k < 3; k++) { lo[k] = Math.min(lo[k], c[k] - r); hi[k] = Math.max(hi[k], c[k] + r); }
  }
  if (lo[0] > hi[0]) return;
  cam.at = vmul(vadd(lo, hi), 0.5);
  cam.size = Math.max(0.2, Math.hypot(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]) / 2 / Math.sqrt(3));
  cam.dist = cam.size * 1.7;
  if (cam.walk) setWalk(true); else { cam.yaw = 0.8; cam.pitch = -0.6; }
  render();
}
function setWalk(on) {
  if (on) { cam.pitch = 0; if (!cam.walk) cam.dist = cam.size * 2.1; }
  else if (cam.walk) { cam.at = vadd(cam.at, vmul(forward(), cam.dist = Math.min(cam.dist, cam.size))); cam.pitch = Math.min(cam.pitch, -0.3); }
  cam.walk = on;
  $('orbit').ariaPressed = String(!on); $('walk').ariaPressed = String(on);
  $('stick').hidden = !(on && phone);
  render();
}

/* ---------- input ---------- */
const canvas = $('gl'), ptr = new Map();
canvas.onpointerdown = e => { canvas.setPointerCapture(e.pointerId); ptr.set(e.pointerId, [e.clientX, e.clientY, e.button]); };
canvas.onpointerup = canvas.onpointercancel = e => ptr.delete(e.pointerId);
canvas.oncontextmenu = e => e.preventDefault();
canvas.onpointermove = e => {
  const p = ptr.get(e.pointerId); if (!p) return;
  const dx = e.clientX - p[0], dy = e.clientY - p[1], pan = (sx, sy) => {
    const k = cam.dist / canvas.clientHeight, up = cross(right(), forward());
    cam.at = vadd(cam.at, vadd(vmul(right(), -sx * k), vmul(up, sy * k)));
  };
  if (ptr.size === 2 && !cam.walk) {
    const o = [...ptr.entries()].find(([id]) => id !== e.pointerId)[1];
    const a = Math.hypot(p[0] - o[0], p[1] - o[1]), b = Math.hypot(e.clientX - o[0], e.clientY - o[1]);
    if (b > 5) zoom(a / b);
    pan(dx / 2, dy / 2);
  } else if (p[2] && !cam.walk) pan(dx, dy);
  else { const s = cam.walk ? -0.005 : 0.007; cam.yaw += dx * s * (cam.walk ? -1 : 1); cam.pitch = Math.max(-1.55, Math.min(1.55, cam.pitch - dy * 0.006)); }
  p[0] = e.clientX; p[1] = e.clientY; render();
};
function zoom(f) { cam.dist = Math.max(cam.size * 0.02, Math.min(cam.size * 20, cam.dist * f)); render(); }
canvas.addEventListener('wheel', e => { e.preventDefault(); if (cam.walk) cam.at = vadd(cam.at, vmul(forward(), -e.deltaY * 0.002)); else zoom(Math.exp(e.deltaY * 0.001)); render(); }, { passive: false });

const keys = new Set();
canvas.onkeydown = e => { if (/^(Key[WASDQE]|Arrow\w+)$/.test(e.code)) { keys.add(e.code); e.preventDefault(); drive(); } };
addEventListener('keyup', e => { keys.delete(e.code); drive(); });
addEventListener('blur', () => { keys.clear(); drive(); });
let stick = [0, 0], last = 0, ticking = false;
function drive() {
  const k = (...c) => c.some(x => keys.has(x)) ? 1 : 0;
  cam.move = [stick[0] + k('KeyD', 'ArrowRight') - k('KeyA', 'ArrowLeft'), stick[1] + k('KeyW', 'ArrowUp') - k('KeyS', 'ArrowDown')];
  cam.lift = k('KeyE') - k('KeyQ');
  if (!ticking && (cam.move[0] || cam.move[1] || cam.lift)) { ticking = true; last = performance.now(); requestAnimationFrame(tick); }
}
function tick(t) {
  const dt = Math.min(0.1, Math.max(0, (t - last) / 1000)); last = t;
  if (!(cam.move[0] || cam.move[1] || cam.lift)) { ticking = false; return; }
  const v = cam.walk ? 3 : cam.size, f = cam.walk ? forward() : [Math.sin(cam.yaw), Math.cos(cam.yaw), 0];
  cam.at = vadd(cam.at, vadd(vmul(right(), cam.move[0] * v * dt), vadd(vmul(f, cam.move[1] * v * dt), [0, 0, cam.lift * v * dt])));
  render(); requestAnimationFrame(tick);
}
const pad = $('stick');
pad.onpointerdown = e => { pad.setPointerCapture(e.pointerId); pad.onpointermove(e); };
pad.onpointermove = e => {
  if (!pad.hasPointerCapture(e.pointerId)) return;
  const b = pad.getBoundingClientRect(); let x = (e.clientX - b.left) / 55 - 1, y = 1 - (e.clientY - b.top) / 55;
  const l = Math.max(1, Math.hypot(x, y)); stick = [x / l, y / l];
  pad.firstElementChild.style.transform = `translate(${stick[0] * 33}px,${-stick[1] * 33}px)`; drive();
};
pad.onpointerup = pad.onpointercancel = () => { stick = [0, 0]; pad.firstElementChild.style.transform = ''; drive(); };
const toggle = (id, fn) => { $(id).onclick = () => { const on = $(id).ariaPressed !== 'true'; $(id).ariaPressed = String(on); fn(on); render(); }; };
let cull = true, textured = true;
toggle('cull', v => cull = v); toggle('tex', v => textured = v);
$('orbit').onclick = () => setWalk(false); $('walk').onclick = () => setWalk(true);
$('frame').onclick = () => current && frame();

/* ---------- drawing ---------- */
const gl = canvas.getContext('webgl2', { antialias: true, alpha: false });
let prog, u = {}, white;
const VS = `#version 300 es
layout(location=0) in vec3 p; layout(location=1) in vec3 n; layout(location=2) in vec2 t; layout(location=3) in vec4 c;
uniform mat4 vp; uniform vec3 off; uniform vec4 q; uniform vec3 s;
out vec3 N; out vec2 T; out vec4 C;
vec3 r(vec3 v){ vec3 a=2.*cross(q.xyz,v); return v+q.w*a+cross(q.xyz,a); }
void main(){ gl_Position=vp*vec4(r(p*s)+off,1.); N=r(n/s); T=t; C=c; }`;
const FS = `#version 300 es
precision highp float;
in vec3 N; in vec2 T; in vec4 C; uniform sampler2D tex; uniform int mode; uniform float glow; out vec4 o;
void main(){
  vec4 t=texture(tex,T);
  if(mode==3 && t.a<.35) discard;
  // Vertex red is baked ambient occlusion from natural light, green from artificial.
  float ao=mix(.55,1.,max(C.r,C.g));
  vec3 n=normalize(N+vec3(0,0,1e-5)); if(!gl_FrontFacing) n=-n;
  float l=.62+.2*n.z+.22*max(dot(n,normalize(vec3(.5,-.35,.6))),0.)+.08*n.x;
  o=vec4(t.rgb*mix(l*ao,1.15,glow),(mode==1||mode==2)?t.a*C.a:1.);
}`;
function initGl() {
  prog = gl.createProgram();
  for (const [type, src] of [[gl.VERTEX_SHADER, VS], [gl.FRAGMENT_SHADER, FS]]) {
    const s = gl.createShader(type); gl.shaderSource(s, src); gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
    gl.attachShader(prog, s);
  }
  gl.linkProgram(prog); gl.useProgram(prog);
  for (const n of ['vp', 'off', 'q', 's', 'mode', 'glow']) u[n] = gl.getUniformLocation(prog, n);
  white = makeTexture(1, 1, new Uint8Array([205, 205, 205, 255]));
  new ResizeObserver(render).observe(canvas);
}
function makeTexture(w, h, px) {
  const t = gl.createTexture(), an = gl.getExtension('EXT_texture_filter_anisotropic');
  gl.bindTexture(gl.TEXTURE_2D, t);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, px);
  gl.generateMipmap(gl.TEXTURE_2D);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
  if (an) gl.texParameterf(gl.TEXTURE_2D, an.TEXTURE_MAX_ANISOTROPY_EXT, 4);
  return t;
}
function uploadTextures(list, data) {
  const m = new Map();
  for (const t of list) {
    if (!t.error) { t.px = data.subarray(t.at, t.at + t.w * t.h * 4); t.gl = makeTexture(t.w, t.h, t.px); }
    m.set(t.name, t);
  }
  return m;
}
function uploadModel(name, j, data) {
  const buf = (target, from, len) => { const b = gl.createBuffer(); gl.bindBuffer(target, b); gl.bufferData(target, data.subarray(from, from + len), gl.STATIC_DRAW); return b; };
  let tris = 0;
  const meshes = j.meshes.map(m => {
    const vao = gl.createVertexArray(); gl.bindVertexArray(vao);
    const vb = buf(gl.ARRAY_BUFFER, m.vertices, m.vertexCount * 36), ib = buf(gl.ELEMENT_ARRAY_BUFFER, m.indices, m.indexCount * 2);
    [[3, gl.FLOAT, 0], [3, gl.FLOAT, 12], [2, gl.FLOAT, 24], [4, gl.UNSIGNED_BYTE, 32]].forEach(([n, t, o], i) => {
      gl.enableVertexAttribArray(i); gl.vertexAttribPointer(i, n, t, i === 3, 36, o);
    });
    tris += m.indexCount / 3;
    return { vao, vb, ib, n: m.indexCount, shader: j.shaders[m.shader] || { name: 'none', bucket: 0 } };
  });
  gl.bindVertexArray(null);
  return { name, center: j.center, radius: j.radius || 1, shaders: j.shaders, meshes, tris, textures: uploadTextures(j.textures, data) };
}
let queued = false;
function render() { if (!queued) { queued = true; requestAnimationFrame(draw); } }
function viewProj(aspect) {
  const f = forward(), r = right(), up = cross(r, f), tan = Math.tan(aspect < 1 ? 0.62 : 0.5);
  const near = cam.walk ? 0.03 : Math.max(0.02, cam.dist * 0.01), far = Math.max(cam.dist, cam.size) * 40 + 100;
  const sx = 1 / (tan * (aspect < 1 ? aspect * 1.25 : aspect)), sy = 1 / (tan * (aspect < 1 ? 1.25 : 1)), a = (far + near) / (far - near), b = -2 * far * near / (far - near);
  // Column major. Clip w is distance along the view direction.
  return new Float32Array([0, 1, 2].flatMap(i => [r[i] * sx, up[i] * sy, f[i] * a, f[i]]).concat([0, 0, b, 0]));
}
function draw() {
  queued = false;
  const d = Math.min(devicePixelRatio || 1, 2), w = Math.round(canvas.clientWidth * d), h = Math.round(canvas.clientHeight * d);
  if (!w || !h || !prog) return;
  if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
  gl.viewport(0, 0, w, h); gl.depthMask(true); gl.clearColor(0.17, 0.19, 0.21, 1); gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
  if (!current) return;
  gl.enable(gl.DEPTH_TEST); gl.depthFunc(gl.LEQUAL);
  gl[cull ? 'enable' : 'disable'](gl.CULL_FACE); gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
  gl.uniformMatrix4fv(u.vp, false, viewProj(w / h));
  const from = eye(), items = current.model ? [{ model: current.model, pos: [0, 0, 0], rot: [0, 0, 0, 1] }] : current.items.filter(i => i.model);
  // Solid first, then decals on top of it, then glass.
  for (const pass of [0, 2, 1]) {
    gl[pass ? 'enable' : 'disable'](gl.BLEND); gl.depthMask(!pass);
    gl[pass === 2 ? 'enable' : 'disable'](gl.POLYGON_OFFSET_FILL); gl.polygonOffset(-1, -2);
    for (const it of items) {
      const s = it.e ? it.e.scale : [1, 1];
      // Relative to the camera, so far corners of the map don't jitter.
      gl.uniform3fv(u.off, vadd(it.pos, vmul(from, -1))); gl.uniform4fv(u.q, it.rot); gl.uniform3f(u.s, s[0], s[0], s[1]);
      for (const m of it.model.meshes) {
        const b = m.shader.bucket, mode = b === 1 || b === 2 || b === 3 ? b : 0;
        if ((mode === 3 ? 0 : mode) !== pass) continue;
        const t = textured && findTexture(it.model, m.shader.diffuse);
        gl.bindTexture(gl.TEXTURE_2D, t && t.gl || white);
        gl.uniform1i(u.mode, mode); gl.uniform1f(u.glow, /emissive/.test(m.shader.name) ? 1 : 0);
        gl.bindVertexArray(m.vao); gl.drawElements(gl.TRIANGLES, m.n, gl.UNSIGNED_SHORT, 0);
      }
    }
  }
  gl.depthMask(true); gl.bindVertexArray(null);
  const missing = new Set(items.flatMap(i => i.model.shaders.map(s => s.diffuse).filter(n => n && !findTexture(i.model, n))));
  status(`${count(items.reduce((n, i) => n + i.model.tris, 0), 'triangle')}${missing.size ? `, ${count(missing.size, 'missing texture')}` : ''}`);
}

/* ---------- start ---------- */
(async () => {
  if (!gl) { $('hint').textContent = "This browser can't show 3D graphics."; status('No WebGL 2'); return; }
  canvas.addEventListener('webglcontextlost', () => status('The graphics driver reset. Reload the page.'));
  try {
    initGl(); await startCore(); refresh(); status('Ready');
    if (self.SAMPLE) await openFiles(self.SAMPLE.map(s => new File([Uint8Array.from(atob(s.data), c => c.charCodeAt(0))], s.name)));
  } catch (e) { $('hint').textContent = 'The viewer could not start: ' + e.message; status('Error'); }
})();
