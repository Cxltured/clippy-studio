// The Sources screen: the frame as it will be recorded, with everything on top of it in boxes you can drag and resize.
import { $, app, call, el, note, paint, tryCall } from './api.js';
import { cutOut, edgeColour } from './cutout.js';
import { redraw } from './main.js';

const box = $('sources'), frame = $('frame'), side = $('sources-side');
const MOST = 8, SMALLEST = 0.04, SNAP = 0.012;
let found = { devices: [], windows: [], monitors: [], sounds: [] };
let chosen = null, adding = false, looking = 0, picking = false, measuring = null, flashing = false;
const plates = new Map(); // layer id, or 'main' -> its box

const layers = () => app.settings.layers;
const named = s => s.kind === 'window' ? s.title || s.exe : s.kind === 'monitor' ? s.name.split(',')[0] : s.name;
const what = s => ({ device: 'Card or camera', window: 'Window', monitor: 'Monitor', image: 'Image' })[s.kind];

export async function openSources() {
  found = await call('sources');
  chosen = null; adding = false;
  draw();
  box.showModal();
  look();
}
function close() {
  box.close();
  looking++;
  plates.clear();
  frame.replaceChildren();
}
box.addEventListener('cancel', e => { e.preventDefault(); if (flashing) flashing = false; else if (measuring) { measuring = null; drawSide(); } else if (adding) { adding = false; drawSide(); } else close(); });
$('open-sources').onclick = openSources;

// One change at a time, so a quick second one can't undo the first.
let queue = Promise.resolve(), newest = 0;
function save(part) {
  const me = ++newest;
  Object.assign(app.settings, part);
  return queue = queue.then(async () => {
    const r = await tryCall('apply_settings', { settings: app.settings });
    if (!r) return;
    // Places are kept as they are on screen; the recorder rounds to the same spot.
    // An answer to an older change doesn't know about the newer one still waiting.
    if (!dragging && me === newest) app.settings = r[0];
    redraw();
  });
}
const change = (id, part) => save({ layers: layers().map(l => l.key === id ? { ...l, ...part } : l) });

// ---- The frame
function draw() { drawFrame(); drawSide(); }

function plate(key, s) {
  let p = plates.get(key);
  const is = s ? `${s.kind}|${s.id ?? ''}|${s.file ?? ''}|${s.exe ?? ''}` : 'game';
  if (p?.is === is) return p;
  p?.remove();
  p = el('div.plate' + (s?.kind === 'image' ? '.image' : ''));
  p.is = is;
  plates.set(key, p);
  if (s?.kind === 'device') p.append(el('canvas'), el('span'));
  else if (s?.kind === 'image') { p.append(el('canvas')); picture(p, s.file); }
  else p.append(el('span'));
  return p;
}

async function picture(p, file) {
  // It can only be shown once it's saved as a source.
  await queue;
  try {
    const blob = new Blob([await call('layer_image', { file })]);
    // As the recorder reads it, which is without turning photos round.
    const full = await createImageBitmap(blob, { imageOrientation: 'none' });
    const k = Math.min(1, 960 / Math.max(full.width, full.height)), c = new OffscreenCanvas(Math.max(1, Math.round(full.width * k)), Math.max(1, Math.round(full.height * k)));
    const d = c.getContext('2d');
    d.imageSmoothingQuality = 'high';
    d.drawImage(full, 0, 0, c.width, c.height);
    full.close();
    p.raw = d.getImageData(0, 0, c.width, c.height);
    show(p);
  } catch (e) { note(String(e), true); }
}

/** Draws a source's newest picture the way its layer wants it, without its background. */
function show(p) {
  const c = p.querySelector('canvas'), { raw, mix } = p;
  if (mix) {
    p.classList.toggle('through', !!(mix.cut || mix.clear));
    if (c) c.style.opacity = 1 - (mix.clear ?? 0) / 100;
    else p.style.setProperty('--solid', `${100 - (mix.clear ?? 0)}%`);
  }
  if (!c || !raw) return;
  if (c.width !== raw.width || c.height !== raw.height) { c.width = raw.width; c.height = raw.height; }
  c.getContext('2d').putImageData(mix?.cut && !picking ? cutOut(raw, mix) : raw, 0, 0);
}
/** Shows a change before it's saved, while a slider moves. */
function mixed(p, l) { p.mix = { cut: l.cut, clear: l.clear, cut_reach: l.cut_reach ?? 0, cut_soft: l.cut_soft ?? 0 }; show(p); }

function put(p, l) {
  p.style.left = `${l.x * 100}%`; p.style.top = `${l.y * 100}%`;
  p.style.width = `${l.w * 100}%`; p.style.height = `${l.h * 100}%`;
}

function drawFrame() {
  const { main } = app.settings;
  const back = plate('main', main);
  back.classList.add('back');
  // Squares behind everything, as picture editors do, so see-through parts can be told from black ones.
  frame.classList.toggle('squares', main?.kind !== 'device' && layers().some(l => l.on && (l.cut || l.clear)));
  if (main?.kind !== 'device') back.querySelector('span').textContent = main ? named(main) : 'Your game';
  const boxes = layers().map(l => {
    const p = plate(l.key, l);
    const label = p.querySelector('span');
    if (label && l.kind !== 'device') label.textContent = named(l);
    p.classList.toggle('chosen', l.key === chosen);
    p.hidden = !l.on;
    Object.assign(p, { tabIndex: 0, ariaLabel: `${named(l)}. Arrow keys move it, Shift and arrow keys resize it, Delete removes it` });
    p.setAttribute('role', 'group');
    p.querySelectorAll('i').forEach(h => h.remove());
    if (l.key === chosen) {
      const ends = l.kind === 'image' ? ['nw', 'ne', 'sw', 'se'] : ['n', 's', 'w', 'e', 'nw', 'ne', 'sw', 'se'];
      p.append(...ends.map(k => { const h = el(`i.${k}`); h.dataset.k = k; return h; }));
    }
    p.onpointerdown = e => grab(e, l.key);
    p.onkeydown = e => keys(e, l.key);
    p.onfocus = () => choose(l.key);
    put(p, l);
    if (p.was !== [l.cut, l.clear, l.cut_reach, l.cut_soft].join()) { p.was = [l.cut, l.clear, l.cut_reach, l.cut_soft].join(); mixed(p, l); }
    return p;
  });
  const keep = new Set(['main', ...layers().map(l => l.key)]);
  for (const [k, p] of plates) if (!keep.has(k)) { p.remove(); plates.delete(k); }
  // Only touch the page when the order changed, so a box keeps its focus.
  const want = [back, ...boxes];
  if (want.length !== frame.children.length || want.some((p, i) => frame.children[i] !== p)) frame.replaceChildren(...want);
}

frame.onpointerdown = e => { if (e.target === frame || e.target.closest('.back')) choose(null); };
function choose(id) {
  if (chosen === id) return;
  chosen = id; adding = false; measuring = null;
  draw();
}

const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
/** Pulls an edge onto the frame's edges and middle when it's close. */
const snap = (v, size = 0) => {
  for (const line of [0, .5, 1]) for (const edge of [0, size / 2, size]) if (Math.abs(v + edge - line) < SNAP) return line - edge;
  return v;
};

/** Where a box ends up when the handle `k` is pulled by dx, dy. Corners keep its shape, sides change it. */
export function stretch(l, k, dx, dy) {
  let { x, y, w, h } = l;
  const right = x + w, bottom = y + h;
  if (k.length === 2) {
    const grow = Math.max((k.includes('e') ? dx : -dx) / w, (k.includes('s') ? dy : -dy) / h) + 1;
    const room = Math.min((k.includes('e') ? 1 - x : right) / w, (k.includes('s') ? 1 - y : bottom) / h);
    const g = Math.min(Math.max(grow, SMALLEST / Math.min(w, h)), room);
    w *= g; h *= g;
    if (k.includes('w')) x = right - w;
    if (k.includes('n')) y = bottom - h;
  } else if (k === 'e') w = clamp(snap(x + w + dx) - x, SMALLEST, 1 - x);
  else if (k === 's') h = clamp(snap(y + h + dy) - y, SMALLEST, 1 - y);
  else if (k === 'w') { x = clamp(snap(x + dx), 0, right - SMALLEST); w = right - x; }
  else if (k === 'n') { y = clamp(snap(y + dy), 0, bottom - SMALLEST); h = bottom - y; }
  return { x, y, w, h };
}
const slide = (l, dx, dy, pull) => ({ x: clamp(pull ? snap(l.x + dx, l.w) : l.x + dx, 0, 1 - l.w), y: clamp(pull ? snap(l.y + dy, l.h) : l.y + dy, 0, 1 - l.h) });

let dragging = false;
function grab(e, id) {
  if (e.button) return;
  e.preventDefault();
  const k = e.target.dataset?.k;
  choose(id);
  const p = plates.get(id), from = { ...layers().find(l => l.key === id) }, r = frame.getBoundingClientRect();
  p.focus({ preventScroll: true });
  let now = null;
  dragging = true;
  p.setPointerCapture(e.pointerId);
  p.onpointermove = m => {
    const dx = (m.clientX - e.clientX) / r.width, dy = (m.clientY - e.clientY) / r.height;
    if (!now && Math.hypot(m.clientX - e.clientX, m.clientY - e.clientY) < 3) return;
    now = k ? stretch(from, k, dx, dy) : slide(from, dx, dy, !m.altKey);
    put(p, { ...from, ...now });
  };
  p.onpointerup = p.onpointercancel = () => {
    p.onpointermove = p.onpointerup = p.onpointercancel = null;
    dragging = false;
    if (now) change(id, now);
  };
}

function keys(e, id) {
  const d = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
  if (e.key === 'Delete') { e.preventDefault(); return remove(id); }
  if (!d) return;
  e.preventDefault();
  const l = layers().find(l => l.key === id), step = .01;
  const next = e.shiftKey ? stretch(l, 'se', (d[0] + d[1]) * step, (d[0] + d[1]) * step * l.h / l.w) : slide(l, d[0] * step, d[1] * step, false);
  put(plates.get(id), { ...l, ...next });
  change(id, next);
}

/** Fetches small live pictures of cards and cameras while this screen is open and in front. */
async function look() {
  const me = ++looking, troubled = new Map();
  while (looking === me && box.open) {
    const all = [['main', app.settings.main], ...layers().filter(l => l.on).map(l => [l.key, l])].filter(([, s]) => s?.kind === 'device');
    if (!document.hidden) await Promise.all([...new Set(all.map(([, s]) => s.id))].map(async id => {
      const same = all.filter(([, s]) => s.id === id), spots = () => same.map(([k]) => plates.get(k)).filter(Boolean);
      const say = t => spots().forEach(p => { p.querySelector('span').textContent = t; p.classList.toggle('dark', !!t); });
      try {
        const buf = await call('device_look', { id, name: same[0][1].name });
        if (looking !== me) return;
        if (!buf.byteLength) { if (!troubled.has(id)) { troubled.set(id, 1); say(`Opening ${same[0][1].name}`); } return; }
        const [w, h] = new Uint32Array(buf.slice(0, 8)), data = new ImageData(new Uint8ClampedArray(buf, 8), w, h);
        for (const p of spots()) { p.raw = data; show(p); }
        troubled.set(id, 0);
        say('');
      } catch (e) { troubled.set(id, 2); say(String(e)); }
    }));
    await new Promise(r => setTimeout(r, all.length ? 66 : 400));
  }
}

// ---- The list beside it
const link = (text, onclick) => el('button.link', { onclick }, text);

function drawSide() {
  const top = el('div.side-top', {}, el('h2', {}, 'Sources'), el('button.icon', { ariaLabel: 'Back to clips', onclick: close, innerHTML: '<svg viewBox="0 0 24 24"><path d="m6 6 12 12M18 6 6 18"/></svg>' }));
  side.replaceChildren(top, ...(measuring ? measureSteps() : adding ? addList() : [onTop(), mainPicture()]));
}

function onTop() {
  const list = [...layers()].reverse();
  const full = layers().length >= MOST;
  return el('section', {}, el('h3', {}, 'On top'),
    list.length ? el('ul.stack', {}, ...list.map(row)) : el('p.meta', {}, 'Put a capture card, webcam, window or image over your game. Drag it where you want it.'),
    el('button.btn.wide', { onclick: () => startAdding('layer'), disabled: full }, full ? `${MOST} is the most` : 'Add a source'));
}

function row(l) {
  const on = el('input.switch', { type: 'checkbox', checked: l.on, ariaLabel: `Show ${named(l)}` });
  on.onchange = async () => { await change(l.key, { on: on.checked }); drawFrame(); };
  const head = el('button.name-of', { ariaExpanded: String(l.key === chosen), onclick: () => choose(l.key === chosen ? null : l.key) }, el('strong', {}, named(l)), el('small', {}, what(l)));
  const item = el('li' + (l.key === chosen ? '.chosen' : ''), {}, el('div.stack-head', {}, head, on));
  if (l.key !== chosen) return item;
  const i = layers().indexOf(l);
  const shift = by => { const a = [...layers()]; a.splice(i, 1); a.splice(i + by, 0, l); save({ layers: a }); draw(); };
  const fit = l.kind === 'image' ? null : link('Fill frame', () => { change(l.key, { x: 0, y: 0, w: 1, h: 1 }); draw(); });
  item.append(...looks(l), ...sound(l, part => change(l.key, part)), ...lateness(l), el('div.links', {}, i < layers().length - 1 ? link('Forward', () => shift(1)) : null, i ? link('Back', () => shift(-1)) : null, fit, link('Remove', () => remove(l.key))));
  return item;
}

function remove(id) {
  const was = layers(), gone = was.find(l => l.key === id);
  if (!gone) return;
  chosen = null;
  save({ layers: was.filter(l => l.key !== id) });
  draw();
  note(`${named(gone)} removed`, false, ['Undo', () => { if (layers().length < MOST) save({ layers: [...layers(), gone] }); draw(); }]);
}

const slider = (label, value, max, moving, done) => {
  const out = el('output', {}, `${value}%`), r = el('input', { type: 'range', min: 0, max, step: 1, value, ariaLabel: label });
  r.oninput = () => { out.textContent = `${r.value}%`; paint(r); moving(+r.value); };
  r.onchange = () => done(+r.value);
  paint(r);
  return el('label.dial', {}, el('span', {}, label), out, r);
};

/** How see-through a layer is, and which background colour it leaves out. */
function looks(l) {
  const now = () => layers().find(x => x.key === l.key), p = plates.get(l.key);
  const moving = part => mixed(p, { ...now(), ...part });
  const set = part => { const done = change(l.key, part); drawFrame(); return done; };
  const dial = (label, name, max) => slider(label, now()[name] ?? 0, max, v => moving({ [name]: v }), v => set({ [name]: v }));
  const on = el('input.switch', { type: 'checkbox', checked: !!l.cut });
  const more = el('div.cut', { hidden: !l.cut });
  const colour = el('input.swatch', { type: 'color', value: l.cut || '#00ff00', ariaLabel: 'Background colour' });
  const use = c => { colour.value = c; set({ cut: c }); };
  colour.oninput = () => moving({ cut: colour.value });
  colour.onchange = () => use(colour.value);
  const pick = el('button.btn', { onclick: async () => {
    // The whole picture comes back while choosing, so there's a background to click.
    picking = true; show(p);
    try { use((await new EyeDropper().open()).sRGBHex); } catch {} // Esc
    picking = false; show(p);
  } }, 'Pick colour');
  const fill = () => more.replaceChildren(el('div.links', {}, colour, pick), dial('Amount', 'cut_reach', 100), dial('Soft edges', 'cut_soft', 100),
    el('p.meta', {}, { image: 'Everything in this colour goes, also inside the image.', device: 'Needs one plain colour behind you, such as a green screen.' }[l.kind] ?? 'Click the colour in the window itself. It\'s left out of the clip, this screen only shows a box.'));
  on.onchange = () => {
    if (!on.checked) { set({ cut: '' }); more.hidden = true; return; }
    const guess = p.raw && edgeColour(p.raw);
    // Drawings and logos have hard edges that fade into their background. Cameras are noisier.
    colour.value = guess ?? '#00ff00';
    set({ cut: colour.value, ...(l.kind === 'image' ? { cut_reach: 10, cut_soft: 40 } : { cut_reach: 20, cut_soft: 15 }) });
    fill(); more.hidden = false;
    if (p.raw && !guess) note('No plain background found. Press Pick colour and click the one to remove.');
  };
  fill();
  return [dial('Transparency', 'clear', 95), el('label.stack-head', {}, el('span.grow', {}, 'Remove background'), on), more];
}

/** The sound choice and volume for a source that can have sound. */
function sound(s, set) {
  if (s.kind === 'image' || (s.kind === 'monitor' && s !== app.settings.main)) return [];
  let pick;
  if (s.kind === 'device') {
    const gone = s.sound && !found.sounds.some(([id]) => id === s.sound);
    pick = el('select', { ariaLabel: `Sound for ${named(s)}` }, el('option', { value: '' }, 'No sound'), ...found.sounds.map(([id, n]) => el('option', { value: id }, n)), ...(gone ? [el('option', { value: s.sound }, 'Not connected')] : []));
    pick.value = s.sound;
  } else {
    pick = el('select', { ariaLabel: `Sound for ${named(s)}` }, el('option', { value: '' }, 'No sound'), el('option', { value: 'on' }, s.kind === 'monitor' ? 'Everything you hear' : 'This program'));
    pick.value = s.sound ? 'on' : '';
  }
  const out = el('output', {}, `${s.volume}%`);
  const vol = el('input', { type: 'range', min: 0, max: 200, step: 5, value: s.volume, ariaLabel: `Volume of ${named(s)}` });
  const level = el('div.level', { hidden: !s.sound }, vol, out);
  vol.oninput = () => { out.textContent = `${vol.value}%`; paint(vol); };
  vol.onchange = () => set({ volume: +vol.value });
  paint(vol);
  pick.onchange = () => { level.hidden = !pick.value; set({ sound: pick.value }); };
  return [pick, level];
}

function mainPicture() {
  const m = app.settings.main, set = part => save({ main: { ...app.settings.main, ...part } });
  const now = el('div.links', {}, link('Change', () => startAdding('main')), m ? link('Back to games', async () => { await save({ main: null }); draw(); }) : null);
  return el('section', {}, el('h3', {}, 'Main picture'), el('p', {}, el('strong', {}, m ? named(m) : 'Your game')),
    el('p.meta', {}, m ? 'Kept ready to clip while it\'s connected, instead of your games.' : 'Whichever game you open. You can use a capture card, window or monitor instead.'),
    ...(m ? [...sound(m, set), ...lateness(m)] : []),
    msDial('Extra delay', app.settings.main_delay, ms => { save({ main_delay: ms }); drawSide(); }), el('p.meta', {}, waiting()), now);
}

// ---- Delay. Everything else waits for the source that runs latest; Settings::holds in the recorder does the same sums.
const MOST_DELAY = 1000;
const delayKey = s => s?.kind === 'device' ? `device:${s.id}` : s?.kind === 'window' ? `window:${s.exe}` : null;
const lateOf = s => app.settings.late[delayKey(s)] ?? 0;
const setLate = (s, ms) => { save({ late: { ...app.settings.late, [delayKey(s)]: ms } }); drawSide(); };

/** A slider and a box to type in, both in milliseconds. */
function msDial(label, value, done) {
  const n = el('input.ms', { type: 'number', min: 0, max: MOST_DELAY, step: 1, value, ariaLabel: `${label}, in milliseconds` });
  const r = el('input', { type: 'range', min: 0, max: MOST_DELAY, step: 5, value, ariaLabel: label });
  r.oninput = () => { n.value = r.value; paint(r); };
  r.onchange = () => done(+r.value);
  n.onchange = () => done(clamp(Math.round(+n.value) || 0, 0, MOST_DELAY));
  paint(r);
  return el('div.dial', {}, el('span', {}, label), el('span.ms-of', {}, n, 'ms'), r);
}

function lateness(s) {
  if (!delayKey(s)) return [];
  return [msDial('How late it is', lateOf(s), ms => setLate(s, ms)),
    el('div.links', {}, s.kind === 'device' ? link('Measure it', () => { measuring = s; drawSide(); }) : null),
  ].slice(0, s.kind === 'device' ? 2 : 1);
}

/** What the main picture waits for, and what that costs. */
function waiting() {
  const { main, main_delay, height, fps } = app.settings;
  const all = [main, ...layers().filter(l => l.on)].filter(Boolean), last = all.reduce((a, s) => lateOf(s) > lateOf(a) ? s : a, null);
  const held = Math.min(lateOf(last) + main_delay, MOST_DELAY) - lateOf(main);
  if (held <= 0) return 'Holds the main picture, its sound and your mic back. Set how late a card is, and this happens by itself.';
  const mb = Math.round(held / 1000 * fps * height * height * 16 / 9 * 1.5 / 1e6);
  return `${main ? 'The main picture' : 'Your game'} waits ${held} ms${lateOf(last) > lateOf(main) ? ` for ${named(last)}` : ''}, and your mic with it. Takes about ${mb} MB of graphics memory.`;
}

function measureSteps() {
  const s = measuring;
  return [el('section', {}, el('h3', {}, `Measure ${named(s)}`),
    el('p', {}, 'It has to see this screen for a moment:'),
    el('p', {}, el('strong', {}, 'Capture card: '), 'plug it into this PC like a second monitor, then drag Clippy Studio onto that monitor.'),
    el('p', {}, el('strong', {}, 'Camera: '), 'point it at this screen.'),
    el('p.meta', {}, 'The answer is kept for this device, so you can plug your console back in afterwards.'),
    el('p.meta', {}, 'This window flashes black and white for about 7 seconds. Don\'t use it if flashing lights can affect you. Esc stops it.'),
    el('button.btn.wide', { onclick: () => measure(s) }, 'Start'),
    el('div.links', {}, link('Back to your sources', () => { measuring = null; drawSide(); })))];
}

async function measure(s) {
  const rest = ms => new Promise(r => setTimeout(r, ms)), drawn = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  const sheet = el('div.flash'), seen = [];
  const turn = async white => { sheet.classList.toggle('white', white); await drawn(); seen.push([Date.now(), white]); };
  flashing = true;
  await call('watch_flashes', { id: s.id, name: s.name });
  box.append(sheet);
  await turn(false);
  await rest(500);
  // Uneven gaps, so a late flash can't be mistaken for the next one. Never more than three changes a second.
  for (let i = 0; i < 10 && flashing; i++) { await turn(i % 2 === 0); await rest(350 + Math.random() * 500); }
  seen.push([Date.now(), false]);
  sheet.remove();
  if (!flashing) { call('measured_delay', { flashes: [] }).catch(() => {}); return; }
  flashing = false;
  note('Measuring…');
  await rest(MOST_DELAY);
  const ms = await tryCall('measured_delay', { flashes: seen });
  if (ms == null) return;
  measuring = null;
  setLate(s, ms);
  note(`${named(s)} is ${ms} ms late. Everything else now waits for it.`);
}

async function startAdding(to) {
  adding = to;
  drawSide();
  found = await call('sources');
  if (adding) drawSide();
}

function addList() {
  const main = adding === 'main';
  const choice = (name, sub, s) => el('button.choice', { onclick: () => add(s) }, el('strong', {}, name), sub ? el('small', {}, sub) : null);
  const group = (title, items, none) => items.length || none ? el('section', {}, el('h3', {}, title), ...(items.length ? items : [el('p.meta', {}, none)])) : null;
  return [
    el('div.links', {}, link(main ? 'Keep the main picture as it is' : 'Back to your sources', () => { adding = false; drawSide(); })),
    group('Capture cards and cameras', found.devices.map(([id, name, sound, wanted]) => choice(name, '', { kind: 'device', id, name, sound: main && sound || wanted ? sound : '' })), 'None found. Plug one in, and it shows up here.'),
    main ? null : group('Image', [el('button.choice', { onclick: addImage }, el('strong', {}, 'Choose an image'), el('small', {}, 'PNGs keep their see-through parts'))]),
    group('Windows', found.windows.map(([exe, title]) => choice(title, exe, { kind: 'window', exe, title, sound: main ? 'on' : '' }))),
    group('Monitors', found.monitors.map(([id, name]) => choice(name, '', { kind: 'monitor', id, name, sound: main ? 'on' : '' }))),
  ].filter(Boolean);
}

async function add(s, shape = 1) {
  const source = { sound: '', volume: 100, ...s };
  if (adding === 'main') {
    adding = false;
    save({ main: source });
    return draw();
  }
  // A quarter of the frame, in the first corner that's free. `shape` is its width over its height, against the frame's own.
  const w = Math.min(.28, .5 * shape), h = w / shape, gap = .02;
  const spots = [[1 - w - gap, 1 - h - gap * 16 / 9], [gap, 1 - h - gap * 16 / 9], [1 - w - gap, gap * 16 / 9], [gap, gap * 16 / 9]];
  const [x, y] = spots.find(([a, b]) => !layers().some(l => Math.abs(l.x + l.w / 2 - a - w / 2) < .1 && Math.abs(l.y + l.h / 2 - b - h / 2) < .1)) ?? [.5 - w / 2, .5 - h / 2];
  chosen = Date.now(); adding = false;
  save({ layers: [...layers(), { key: chosen, on: true, x, y, w, h, ...source }] });
  draw();
}

async function addImage() {
  const r = await tryCall('add_image');
  if (r) add({ kind: 'image', file: r[0], name: r[1] }, r[2] / r[3] * 9 / 16);
}
