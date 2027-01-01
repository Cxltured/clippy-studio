// The player's own background: a still picture, or a small silent loop made from a GIF or video.
import { $, app, call, calm, el, src } from './api.js';

const LONGEST = 2560;
const wall = $('wall');
let shown = null;

/** Shows, swaps or fades out the background. */
export async function drawWall() {
  const path = app.wallpaper ?? null;
  place(wall, app.settings);
  if (path === shown) return run();
  shown = path;
  if (path) {
    const moving = app.settings.background_video;
    const node = moving ? el('video', { muted: true, loop: true, playsInline: true, disableRemotePlayback: true, preload: 'auto' }) : new Image();
    const ready = moving ? new Promise((ok, no) => { node.onloadeddata = ok; node.onerror = no; }) : null;
    node.src = src(path);
    try { await (ready ?? node.decode()); } catch { return; }
    if (shown !== path) return;
    empty();
    wall.append(node);
    run();
  }
  document.documentElement.classList.toggle('has-wall', !!path);
  // Lets go of the picture's memory once it has faded away.
  if (!path) setTimeout(() => { if (!shown) empty(); }, 600);
}

function empty() {
  const v = wall.querySelector('video');
  if (v) { v.pause(); v.removeAttribute('src'); v.load(); }
  wall.replaceChildren();
}

/** Plays only while someone is using this window. In a game, or watching a clip, it holds still and costs nothing. */
function run() {
  const v = wall.querySelector('video');
  if (!v) return;
  const go = !document.hidden && document.hasFocus() && !calm() && !$('player').open;
  if (go) v.play().catch(() => {}); else v.pause();
}
addEventListener('focus', run);
addEventListener('blur', run);
document.addEventListener('visibilitychange', run);
new MutationObserver(run).observe($('player'), { attributeFilter: ['open'] });

/** Puts the look into CSS, so the graphics card does the resizing and the window can be any shape. */
export function place(box, s) {
  const set = (k, v) => box.style.setProperty(k, v);
  set('--wall', s.background_strength / 100);
  set('--fit', s.background_fit);
  set('--zoom', s.background_zoom / 100);
  set('--px', `${s.background_x}%`);
  set('--py', `${s.background_y}%`);
}

/** Lets someone pick a file and use it. Resolves to false if they changed their mind. */
export async function chooseWall() {
  const kind = await call('pick_background');
  if (!kind) return false;
  if (kind === 'moving') await call('make_moving_background');
  else await still(new Blob([await call('picked_picture')]));
  return true;
}

export const removeWall = () => call('set_background', new Uint8Array());

/** Shrinks the picture first, so a huge photo costs no more memory than a small one. */
async function still(file) {
  let bmp;
  try { bmp = await createImageBitmap(file); } catch { throw 'Clippy can\'t open that picture. Try a JPG, PNG or WebP.'; }
  const k = Math.min(1, LONGEST / Math.max(bmp.width, bmp.height));
  const c = el('canvas', { width: Math.max(1, Math.round(bmp.width * k)), height: Math.max(1, Math.round(bmp.height * k)) });
  const g = c.getContext('2d');
  g.imageSmoothingQuality = 'high';
  g.fillRect(0, 0, c.width, c.height);
  g.drawImage(bmp, 0, 0, c.width, c.height);
  bmp.close();
  const jpeg = await new Promise(r => c.toBlob(r, 'image/jpeg', .86));
  c.width = 0;
  if (!jpeg) throw 'That picture couldn\'t be read.';
  await call('set_background', new Uint8Array(await jpeg.arrayBuffer()));
}

/** A small copy of the background, shaped like the window. Dragging it chooses which part shows. */
export function placer(onMove, onDone) {
  const from = wall.firstElementChild;
  if (!from) return null;
  const w = from.videoWidth || from.naturalWidth, h = from.videoHeight || from.naturalHeight;
  const c = el('canvas', { width: Math.min(480, w), height: Math.max(1, Math.round(Math.min(480, w) * h / w)) });
  c.getContext('2d').drawImage(from, 0, 0, c.width, c.height);
  const box = el('div.placer', { tabIndex: 0, role: 'group', ariaLabel: 'Background position. Drag, or use the arrow keys' }, c);
  box.style.aspectRatio = `${innerWidth} / ${innerHeight}`;
  const s = app.settings, hold = n => Math.max(0, Math.min(100, n));
  place(box, s);
  const move = (x, y) => { s.background_x = hold(x); s.background_y = hold(y); place(box, s); onMove(); };
  box.onpointerdown = e => {
    box.setPointerCapture(e.pointerId);
    const r = box.getBoundingClientRect(), z = s.background_zoom / 100;
    const k = Math[s.background_fit === 'cover' ? 'max' : 'min'](r.width / w, r.height / h) * z;
    // How far the picture can slide each way. Nothing to spare means it can't move that way.
    const [sx, sy] = [r.width - w * k, r.height - h * k], [x, y] = [s.background_x, s.background_y];
    const at = (start, by, spare) => Math.abs(spare) < 1 ? start : start + by / spare * 100;
    box.onpointermove = m => move(at(x, m.clientX - e.clientX, sx), at(y, m.clientY - e.clientY, sy));
  };
  const end = () => { if (!box.onpointermove) return; box.onpointermove = null; onDone(); };
  box.onpointerup = end;
  box.onpointercancel = end;
  box.onkeydown = e => {
    const d = { ArrowLeft: [-5, 0], ArrowRight: [5, 0], ArrowUp: [0, -5], ArrowDown: [0, 5] }[e.key];
    if (!d) return;
    e.preventDefault();
    move(s.background_x + d[0], s.background_y + d[1]);
    onDone();
  };
  return box;
}
