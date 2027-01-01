import { $, ago, app, call, clock, el, note, size, src, title, tryCall } from './api.js';
import { refresh } from './main.js';
import { openPlayer } from './player.js';

let filter = null;
const GONE = '#deleted'; // the filter that shows what's in the Recycle Bin
let asking = false;
const tiles = new Map(); // path -> tile, kept so pictures aren't fetched twice

const seen = new IntersectionObserver(list => {
  for (const e of list) if (e.isIntersecting) { seen.unobserve(e.target); picture(e.target); }
}, { root: document.querySelector('.page'), rootMargin: '300px' });

async function picture(tile, tries = 0) {
  try {
    const buf = await call('thumb', { path: tile.clip.bin ?? tile.clip.path });
    const [w, h] = new Uint32Array(buf.slice(0, 8));
    const c = tile.querySelector('canvas');
    c.width = w; c.height = h;
    c.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(buf, 8), w, h), 0, 0);
    c.classList.add('on');
  } catch {
    // Windows may still be reading a brand new file.
    if (tries < 3 && tile.isConnected) setTimeout(() => picture(tile, tries + 1), 700 * (tries + 1));
  }
}

function hoverPreview(tile) {
  let wait, v, frame;
  const stop = () => {
    clearTimeout(wait); cancelAnimationFrame(frame);
    tile.querySelector('.run').style.transform = '';
    if (v) { v.pause(); v.removeAttribute('src'); v.load(); v.remove(); v = null; }
  };
  tile.addEventListener('pointerenter', () => {
    wait = setTimeout(() => {
      v = el('video', { muted: true, loop: true, src: src(tile.clip.path) });
      v.onplaying = () => v?.classList.add('on');
      tile.querySelector('canvas').after(v);
      v.play().catch(() => {});
      const run = () => { if (v?.duration) tile.querySelector('.run').style.transform = `scaleX(${v.currentTime / v.duration})`; frame = requestAnimationFrame(run); };
      run();
    }, 220);
  });
  tile.addEventListener('pointerleave', stop);
  tile.stopPreview = stop;
}

const starIcon = '<svg viewBox="0 0 24 24"><path d="m12 3 2.7 5.8 6.3.8-4.6 4.3 1.2 6.2L12 17l-5.600 3.100 1.200-6.200L3 9.600l6.300-.8z"/></svg>';

function makeTile(clip) {
  const t = el('button.tile', {}, el('div.pic', {}, el('canvas'), el('div.run'), el('div.flag'), el('span.len')), el('strong'), el('small'));
  t.clip = clip;
  t.onclick = () => { t.stopPreview(); openPlayer(t.clip, t); };
  hoverPreview(t);
  seen.observe(t);
  return t;
}

function fill(t, clip) {
  t.clip = clip;
  t.querySelector('.len').textContent = clock(clip.seconds);
  t.querySelector('strong').textContent = clip.game;
  t.querySelector('small').textContent = `${ago(clip.created)}, ${size(clip.size)}`;
  t.title = title(clip.path);
  const flags = [];
  if (clip.recording) flags.push(el('span', {}, el('i.dot'), 'Recording'));
  if (clip.starred) flags.push(el('span', { innerHTML: starIcon, title: 'Starred' }));
  t.querySelector('.flag').replaceChildren(...flags);
}

/** Brings a clip back from the Recycle Bin. */
export async function restore(bin) {
  const path = await tryCall('restore', { bin });
  await refresh();
  if (path) note('Clip restored');
}

function goneTile(d) {
  const t = el('div.tile.gone', {}, el('div.pic', {}, el('canvas'), el('span.len', {}, clock(d.seconds)),
    el('button.btn.primary', { ariaLabel: `Restore ${title(d.path)}`, onclick: e => { e.currentTarget.disabled = true; restore(d.bin); } }, 'Restore')), el('strong', {}, d.game), el('small', {}, `Deleted ${ago(d.deleted).replace(/^(Just|Today|Yesterday)/, w => w.toLowerCase())}, ${size(d.size)}`));
  t.clip = d;
  t.title = title(d.path);
  seen.observe(t);
  return t;
}

/** Says what the Recycle Bin holds, and clears it after asking. */
function drawBin(gone) {
  const many = gone.length === 1 ? 'this clip' : `these ${gone.length} clips`, bytes = size(gone.reduce((n, d) => n + d.size, 0));
  const show = on => { asking = on; drawBin(gone); };
  $('bin').replaceChildren(...(asking
    ? [el('span', { role: 'alert' }, `Delete ${many} (${bytes}) for good? This can't be undone.`),
      el('button.btn', { onclick: async () => { asking = false; await tryCall('clear_deleted'); await refresh(); } }, 'Delete for good'), el('button.btn', { onclick: () => show(false) }, 'Keep them')]
    : [el('span', {}, `In your Recycle Bin, still using ${bytes}. Windows may clear old ones by itself.`), el('button.btn', { onclick: () => show(true) }, 'Clear')]));
}

export function drawLibrary() {
  const { clips, deleted, used, settings } = app;
  const games = [...new Set(clips.map(c => c.game))].sort();
  if (filter === GONE ? !deleted.length : filter && filter !== '*' && !games.includes(filter)) filter = null;
  if (filter !== GONE) asking = false;
  const choice = (label, value) => el('button', { ariaPressed: String(filter === value), onclick: () => { filter = value; drawLibrary(); } }, label);
  const some = clips.some(c => c.starred);
  if (!some && filter === '*') filter = null;
  $('filters').replaceChildren(...(games.length > 1 || some || deleted.length ? [choice('All', null), ...(some ? [choice('Starred', '*')] : []), ...(games.length > 1 ? games.map(g => choice(g, g)) : []), ...(deleted.length ? [choice(`Deleted (${deleted.length})`, GONE)] : [])] : []));

  const bin = filter === GONE;
  $('bin').hidden = !bin;
  if (bin) drawBin(deleted);
  const shown = clips.filter(c => !filter || (filter === '*' ? c.starred : c.game === filter));
  const live = new Set(clips.map(c => c.path));
  for (const p of tiles.keys()) if (!live.has(p)) tiles.delete(p);
  $('grid').replaceChildren(...(bin ? deleted.map(goneTile) : shown.map(c => {
    if (!tiles.has(c.path)) tiles.set(c.path, makeTile(c));
    const t = tiles.get(c.path);
    fill(t, c);
    return t;
  })));
  $('empty').hidden = bin || clips.length > 0;
  $('empty-text').textContent = `${app.state.source ? `With ${app.state.source} ready,` : 'Open a game, then'} press ${settings.hotkey_clip} to save the last ${settings.clip_seconds} seconds.`;

  const share = used / (settings.storage_limit_gb * 1e9);
  $('storage-text').textContent = `${size(used)} of ${settings.storage_limit_gb} GB`;
  $('storage-fill').style.transform = `scaleX(${Math.min(share, 1)})`;
  $('storage-fill').classList.toggle('full', share > .95);
}

export const tileFor = path => tiles.get(path);
