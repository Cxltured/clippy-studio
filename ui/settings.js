import { $, app, call, el, listen, note, paint, size, tryCall } from './api.js';
import { redraw, refresh, setTheme } from './main.js';
import { chooseWall, place, placer, removeWall } from './wall.js';

const box = $('settings'), body = $('settings-body');
const GB = [1, 2, 5, 10, 15, 20, 30, 40, 50, 75, 100, 150, 200, 300, 400, 500, 750, 1000, 2000, 4000];
let trouble = {}, listening = null;

export async function openSettings(section) {
  await refresh();
  trouble = {};
  draw();
  box.showModal();
  if (section) $(section)?.scrollIntoView({ block: 'start' });
  drawOpenApps();
}

function close() {
  if (!box.open || box.classList.contains('closing')) return;
  stopListening();
  box.classList.add('closing');
  box.addEventListener('animationend', () => { box.classList.remove('closing'); box.close(); }, { once: true });
}
box.addEventListener('cancel', e => { e.preventDefault(); if (!listening) close(); });
box.addEventListener('click', e => { if (e.target === box) close(); });

/** Saves a change. Returns the messages about shortcuts, if any. */
async function change(part) {
  const r = await tryCall('apply_settings', { settings: { ...app.settings, ...part } });
  if (!r) { draw(); return ['']; }
  app.settings = r[0];
  redraw();
  return r[1];
}

// ---- Building blocks
const row = (label, control, help, stack) => el('div.row' + (stack ? '.stack' : ''), {}, el('span', {}, label), control, help ? el('p', {}, help) : null);
const toggle = (key, label, help) => {
  const i = el('input.switch', { type: 'checkbox', checked: app.settings[key], ariaLabel: label });
  i.onchange = () => change({ [key]: i.checked });
  return row(label, i, help);
};
const pick = (key, label, options, help) => {
  const seg = el('div.seg', { role: 'radiogroup', ariaLabel: label });
  const paintSeg = () => seg.replaceChildren(...options.map(([v, t]) => el('button', { role: 'radio', ariaChecked: String(app.settings[key] === v), onclick: async () => { app.settings[key] = v; paintSeg(); await change({ [key]: v }); memory(); } }, t)));
  paintSeg();
  return row(label, seg, help);
};
const slide = (key, label, min, max, step, unit) => {
  const out = el('output', {}, unit(app.settings[key]));
  const r = el('input', { type: 'range', min, max, step, value: app.settings[key], ariaLabel: label });
  r.oninput = () => { out.textContent = unit(+r.value); paint(r); memory({ [key]: +r.value }); };
  r.onchange = () => change({ [key]: +r.value });
  paint(r);
  const n = row(label, out); n.append(r); r.style.gridColumn = '1 / -1';
  return n;
};

function memory(part = {}) {
  const s = { ...app.settings, ...part }, p = $('memory');
  if (p) p.textContent = `Keeping ${s.clip_seconds} seconds ready uses about ${Math.round(s.clip_seconds * s.bitrate_mbps / 8)} MB of memory, only while a game is open.`;
}

// ---- Shortcuts
const CODES = { ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right', NumpadAdd: 'NumAdd', NumpadSubtract: 'NumSubtract', NumpadMultiply: 'NumMultiply', NumpadDivide: 'NumDivide', NumpadDecimal: 'NumDecimal', NumpadEnter: 'Enter' };
const keyName = code => CODES[code] ?? code.replace(/^(Key|Digit)/, '').replace(/^Numpad/, 'Num');
const isMod = k => ['Control', 'Alt', 'AltGraph', 'Shift', 'Meta'].includes(k);
const mods = e => [e.ctrlKey && 'Ctrl', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && 'Win'].filter(Boolean);

function bind(key, label) {
  const b = el('button.bind', { ariaLabel: `${label}: ${app.settings[key]}. Press to change` }, app.settings[key]);
  b.onclick = () => (listening?.key === key ? stopListening() : listenFor(key, b));
  const alone = !app.settings[key].includes('+') && !/^F\d+$/.test(app.settings[key]);
  const n = row(label, b, null);
  n.append(el('p', { className: trouble[key] ? 'bad' : '' }, trouble[key] ?? (alone ? `${app.settings[key]} won't type in other apps while Clippy is running. Add Ctrl, Alt or Shift to avoid that.` : '')));
  if (app.settings[key] !== app.defaults[key]) {
    n.append(el('button.link', { onclick: () => setKey(key, app.defaults[key]), style: 'justify-self:start' }, `Back to ${app.defaults[key]}`));
  }
  return n;
}
function listenFor(key, b) {
  stopListening();
  call('pause_keys', { paused: true });
  b.classList.add('listening');
  b.textContent = 'Press keys';
  const down = e => {
    e.preventDefault(); e.stopPropagation();
    if (e.key === 'Escape' && !mods(e).length) return stopListening();
    if (isMod(e.key)) { b.textContent = `${mods(e).join('+')}+`; return; }
    if (e.repeat) return;
    setKey(key, [...mods(e), keyName(e.code)].join('+'));
  };
  const up = e => {
    e.preventDefault(); e.stopPropagation();
    // Windows only reports Print Screen when it's let go.
    if (e.code === 'PrintScreen') return setKey(key, [...mods(e), 'PrintScreen'].join('+'));
    b.textContent = mods(e).length ? `${mods(e).join('+')}+` : 'Press keys';
  };
  const blur = () => stopListening();
  addEventListener('keydown', down, true); addEventListener('keyup', up, true); addEventListener('blur', blur);
  listening = { key, end() { removeEventListener('keydown', down, true); removeEventListener('keyup', up, true); removeEventListener('blur', blur); } };
}
function stopListening() {
  if (!listening) return;
  listening.end(); listening = null;
  call('pause_keys', { paused: false });
  drawKeys();
}
async function setKey(key, combo) {
  listening?.end(); listening = null;
  trouble = {};
  const names = { hotkey_clip: 'clip', hotkey_record: 'record', hotkey_desktop: 'desktop' };
  try {
    const good = await call('check_hotkey', { key: combo });
    const same = Object.keys(names).find(k => k !== key && app.settings[k] === good);
    if (same) throw `${good} is already your ${names[same]} shortcut.`;
    const bad = await change({ [key]: good });
    if (bad.length) throw bad[0];
  } catch (e) {
    trouble[key] = String(e);
    call('pause_keys', { paused: false });
  }
  drawKeys();
}
function drawKeys() { $('keys')?.replaceChildren(el('h3', {}, 'Shortcuts'), bind('hotkey_clip', 'Save a clip'), bind('hotkey_record', 'Start or stop recording'), bind('hotkey_desktop', 'Start or stop recording your desktop')); }

// ---- Storage
function drawStorage() {
  const s = app.settings, sect = $('storage-settings');
  const step = GB.findIndex(g => g >= s.storage_limit_gb);
  const r = el('input', { type: 'range', min: 0, max: GB.length - 1, step: 1, value: step < 0 ? GB.length - 1 : step, ariaLabel: 'Storage limit', style: 'grid-column:1/-1' });
  const n = el('input.num', { type: 'number', min: 1, max: 4000, value: s.storage_limit_gb, ariaLabel: 'Storage limit in GB' });
  r.oninput = () => { n.value = GB[r.value]; paint(r); };
  r.onchange = () => setLimit({ storage_limit_gb: GB[r.value] });
  n.onchange = () => setLimit({ storage_limit_gb: Math.max(1, Math.min(4000, Math.round(+n.value) || s.storage_limit_gb)) });
  paint(r);
  const limit = row('Most space Clippy can use', el('label.unit', {}, n, 'GB'));
  limit.append(r, el('p', {}, `Using ${size(app.used)} now.${app.free != null ? ` ${size(app.free)} free on this drive.` : ''}`));

  const seg = el('div.seg', { role: 'radiogroup', ariaLabel: 'When it is full' }, ...[['remove_oldest', 'Remove oldest'], ['stop', 'Stop saving']].map(([v, t]) =>
    el('button', { role: 'radio', ariaChecked: String(s.when_full === v), onclick: () => v !== s.when_full && setLimit({ when_full: v }) }, t)));
  const full = row('When it\'s full', seg, s.when_full === 'stop' ? 'Clippy tells you and saves nothing until there\'s room.' : 'The oldest clips go to the Recycle Bin. Starred clips always stay.');

  const change = el('button.link', { onclick: async () => {
    const dir = await call('pick_folder');
    if (dir) { await applyAnd({ clips_dir: dir }); note('New clips will be saved there'); }
  } }, 'Change');
  const folder = el('div.row', {}, el('span', {}, 'Clips folder'), el('div.unit', {}, el('button.link', { onclick: () => tryCall('open_folder') }, 'Open'), change), el('p.path', { title: s.clips_dir }, `\u200e${s.clips_dir}`));
  sect.replaceChildren(el('h3', {}, 'Storage'), limit, full, folder);
}
async function applyAnd(part) { await change(part); await refresh(); drawStorage(); }

/** Asks first if the new limit would remove clips right away. */
async function setLimit(part) {
  const next = { ...app.settings, ...part };
  const [count, bytes] = next.when_full === 'remove_oldest' ? await call('limit_effect', { gb: next.storage_limit_gb }) : [0, 0];
  if (!count) return applyAnd(part);
  const ask = el('div.ask', { role: 'alert' }, `This moves your ${count === 1 ? 'oldest clip' : `${count} oldest clips`} (${size(bytes)}) to the Recycle Bin.`,
    el('div', {}, el('button.btn', { onclick: () => applyAnd(part) }, count === 1 ? 'Move 1 clip' : `Move ${count} clips`), el('button.btn', { onclick: drawStorage }, 'Keep them')));
  $('storage-settings').querySelector('.ask')?.remove();
  $('storage-settings').children[1].after(ask);
}

// ---- Games
async function drawOpenApps() {
  const list = $('open-apps');
  if (!list) return;
  const { added_games: added, ignored_apps: ignored } = app.settings;
  const move = async (add, del) => { await change({ added_games: add ? [...added.filter(x => x !== add), add] : added.filter(x => x !== del), ignored_apps: ignored.filter(x => x !== add && x !== del) }); drawOpenApps(); };
  const ignore = async exe => { await change({ ignored_apps: [...ignored, exe], added_games: added.filter(x => x !== exe) }); drawOpenApps(); };
  const open = (await call('open_apps')).filter(([exe]) => !added.includes(exe) && !ignored.includes(exe) && exe !== app.state.exe);
  const link = (t, f) => el('button.link', { onclick: f }, t);
  const line = (name, sub, ...links) => el('li', {}, el('span', {}, name, ' ', el('small', {}, sub)), el('div', {}, ...links));
  list.replaceChildren(
    ...(app.state.exe ? [line(app.state.game, 'open now', link('Not a game', () => ignore(app.state.exe)))] : []),
    ...added.filter(e => e !== app.state.exe).map(e => line(e, 'always clipped', link('Remove', () => move(null, e)))),
    ...ignored.map(e => line(e, 'never clipped', link('Allow again', () => move(null, e)))),
    ...open.map(([exe, t]) => line(t.length > 34 ? exe : t, 'open now', link('It\'s a game', () => move(exe)))));
}

/** One switch turns every on-screen message off. */
function overlay() {
  const over = toggle('popup_over_game', 'Also on the game\'s screen', 'Off is best. Anything on top of a game can cost frames.');
  const show = toggle('popup', 'Show overlay', 'Small messages such as "Clip saved", on a screen your game isn\'t using. When this is off, nothing ever appears while you play.');
  const sync = () => { over.hidden = !show.querySelector('input').checked; };
  show.addEventListener('change', sync);
  sync();
  return el('section', { id: 'overlay' }, el('h3', {}, 'Overlay and sound'), show, over, toggle('sound', 'Play a soft sound when a clip saves', 'You hear it, your game clips don\'t.'));
}

function look() {
  const seg = el('div.seg', { role: 'radiogroup', ariaLabel: 'Theme' });
  const paintSeg = () => seg.replaceChildren(...[['system', 'Windows'], ['dark', 'Dark'], ['light', 'Light']].map(([v, t]) =>
    el('button', { role: 'radio', ariaChecked: String(app.settings.theme === v), onclick: async e => { await setTheme(v, e.currentTarget); paintSeg(); } }, t)));
  paintSeg();
  return row('Theme', seg);
}

function background() {
  const box = el('div', { id: 'background' });
  const status = el('span.meta', { role: 'status' });
  const use = async f => {
    box.querySelectorAll('button').forEach(b => { b.disabled = true; });
    const quiet = await listen('wall-progress', e => { status.textContent = `Getting it ready, ${Math.round(e.payload * 100)}%`; });
    try { if (await f() !== false) await refresh(); } catch (e) { note(e, true); }
    quiet();
    status.textContent = '';
    paintBox();
  };
  const show = () => place($('wall'), app.settings);
  const live = (row, key) => { row.querySelector('input').addEventListener('input', e => { app.settings[key] = +e.target.value; show(); const p = box.querySelector('.placer'); if (p) place(p, app.settings); }); return row; };
  const paintBox = () => {
    const has = !!app.wallpaper, s = app.settings;
    const link = (t, f) => el('button.link', { onclick: f }, t);
    const links = el('div.links', {}, status, link(has ? 'Change' : 'Choose', () => use(chooseWall)), has ? link('Remove', () => use(removeWall)) : null);
    const top = row('Background', links, !has ? 'A picture, GIF or video on your PC. Clippy keeps its own small copy.' : s.background_video ? 'It moves while you use this window and holds still while you play. Videos are silent and loop their first minute.' : null);
    if (!has) return box.replaceChildren(top);
    const save = () => change({ background_x: Math.round(s.background_x), background_y: Math.round(s.background_y) });
    const fit = pick('background_fit', 'Size', [['cover', 'Fill window'], ['contain', 'Show all']]);
    fit.addEventListener('click', () => setTimeout(paintBox, 50));
    const spot = row('Position', link('Centre it', async () => { await change({ background_x: 50, background_y: 50, background_zoom: 100 }); paintBox(); }), 'Drag the picture to choose which part shows.');
    const small = placer(show, save);
    if (small) { small.style.gridColumn = '1 / -1'; spot.append(small); }
    box.replaceChildren(top, live(slide('background_strength', 'How strongly it shows', 10, 50, 5, v => `${v}%`), 'background_strength'), fit,
      live(slide('background_zoom', 'Zoom', 100, 300, 5, v => `${v}%`), 'background_zoom'), spot);
  };
  paintBox();
  return box;
}

/** Says how Windows 10 differs, or when Windows 11 won't hide its yellow capture outline. */
async function drawOutline() {
  const how = await call('outline'), old = how === 'windows10';
  if (how === 'hidden') return;
  $('outline')?.replaceChildren(row(old ? 'Capture on Windows 10' : 'Yellow outline around games', old ? '' : el('button.link', { onclick: () => call('open_outline_settings') }, 'Open Windows settings'),
    old ? 'Clippy records the screen your game is on, so Windows draws no yellow outline. It pauses the picture when you alt-tab. Anything on top of the game, such as a notification, can show up in clips.' : 'Windows is set to always draw it. Allow desktop apps to turn off the screenshot border, then restart Clippy.'));
}

function draw() {
  const auto = el('input.switch', { type: 'checkbox', checked: app.autostart, ariaLabel: 'Open Clippy Studio when Windows starts' });
  auto.onchange = async () => { try { await call('set_autostart', { on: auto.checked }); app.autostart = auto.checked; } catch (e) { auto.checked = !auto.checked; note(e, true); } };
  body.replaceChildren(
    el('div.sheet-top', {}, el('h2', {}, 'Settings'), el('button.icon', { ariaLabel: 'Close settings', onclick: close, innerHTML: '<svg viewBox="0 0 24 24"><path d="m6 6 12 12M18 6 6 18"/></svg>' })),
    el('section', { id: 'keys' }),
    el('section', { id: 'storage-settings' }),
    el('section', {}, el('h3', {}, 'Clips'),
      slide('clip_seconds', 'Clip length', 10, 120, 5, v => v < 60 ? `${v} seconds` : `${Math.floor(v / 60)} min${v % 60 ? ` ${v % 60} s` : ''}`),
      pick('height', 'Picture', [[720, '720p'], [1080, '1080p'], [1440, '1440p'], [2160, '4K']]),
      pick('fps', 'Frames a second', [[30, '30'], [60, '60'], [120, '120']]),
      slide('bitrate_mbps', 'Quality', 4, 50, 1, v => `${v} Mbps`),
      el('p.meta', { id: 'memory' })),
    el('section', {}, el('h3', {}, 'Sound'),
      toggle('game_audio', 'Game'),
      toggle('mic', 'Your microphone'), el('div', { id: 'mics' }),
      toggle('friends', 'Friends on Discord', 'Let them know they\'re being recorded.')),
    el('section', { id: 'desktop-settings' }, el('h3', {}, 'Desktop recording'), el('div', { id: 'monitors' }),
      el('p.meta', {}, 'Records everything on that monitor and everything you hear, including chats, notifications and friends\' voices. It only runs when you start it.')),
    el('section', {}, el('h3', {}, 'Games'),
      toggle('auto_capture', 'Start by itself', 'Clippy gets ready when a game opens, or when the source you chose is there.'),
      el('ul.apps', { id: 'open-apps' })),
    overlay(),
    el('section', {}, el('h3', {}, 'Look'), look(), background(), toggle('animations', 'Animations'), el('div', { id: 'outline' })),
    el('section', {}, el('h3', {}, 'Windows'), row('Open Clippy Studio when Windows starts', auto, 'It starts quietly in the tray.'), el('p.meta', {}, `Clippy Studio ${app.version}. It never goes online.`)));
  drawKeys(); drawStorage(); memory(); drawMics(); drawMonitors(); drawOutline();
}

async function drawMonitors() {
  const list = await call('monitors');
  if (list.length < 2) return;
  const s = el('select', { ariaLabel: 'Which monitor' }, ...list.map(([id, name]) => el('option', { value: id }, name)));
  s.value = list.some(([id]) => id === app.settings.desktop_monitor) ? app.settings.desktop_monitor : list[0][0];
  // The main monitor is kept as "whichever is main", so changing it in Windows carries over.
  s.onchange = () => change({ desktop_monitor: s.value === list[0][0] ? '' : s.value });
  $('monitors')?.replaceChildren(row('Which monitor', s));
}

async function drawMics() {
  const [list, standard] = await call('microphones');
  const s = el('select', { ariaLabel: 'Which microphone' }, el('option', { value: '' }, `Windows default${standard ? ` (${standard})` : ''}`), ...list.map(([id, name]) => el('option', { value: id }, name)));
  s.value = list.some(([id]) => id === app.settings.mic_device) ? app.settings.mic_device : '';
  s.onchange = () => change({ mic_device: s.value });
  $('mics')?.replaceChildren(row('Which one', s, 'Pick your real mic if a virtual one, such as SteelSeries Sonar, is silent.'));
}
$('open-settings').onclick = () => openSettings();
$('storage').onclick = () => openSettings('storage-settings');
