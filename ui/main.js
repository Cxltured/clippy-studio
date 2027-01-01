import { $, app, call, calm, listen, win } from './api.js';
import { cutTo, drawLive } from './live.js';
import { drawLibrary, tileFor } from './library.js';
import { playerOpen, progress, replaceClip } from './player.js';
import './settings.js';
import './sources.js';
import { drawWall } from './wall.js';

export function redraw() { document.documentElement.classList.toggle('calm', calm()); drawLive(); drawLibrary(); drawWall(); }

export async function refresh() {
  Object.assign(app, await call('snapshot'));
  redraw();
  replaceClip(app.clips);
}

listen('state', e => { app.state = e.payload; drawLive(); });
listen('library', refresh);
listen('progress', e => progress(e.payload));
listen('saved', async e => { await refresh(); if (!playerOpen()) cutTo(tileFor(e.payload)); });
// Files may have been moved or deleted in Explorer meanwhile.
addEventListener('focus', refresh);

$('win-min').onclick = () => win.minimize();
$('win-max').onclick = () => win.toggleMaximize();
$('win-close').onclick = () => win.close();

/** Switches theme with a wipe that grows from `from`. */
export async function setTheme(theme, from) {
  const change = async () => {
    const media = matchMedia('(prefers-color-scheme: light)'), was = media.matches;
    const flipped = new Promise(r => { media.addEventListener('change', r, { once: true }); setTimeout(r, 250); });
    app.settings = (await call('apply_settings', { settings: { ...app.settings, theme } }))[0];
    if (theme === 'system' || (theme === 'light') !== was) await flipped;
  };
  if (calm()) return change();
  const r = from.getBoundingClientRect(), root = document.documentElement;
  root.style.setProperty('--wx', `${r.x + r.width / 2}px`); root.style.setProperty('--wy', `${r.y + r.height / 2}px`);
  root.classList.add('wiping');
  await document.startViewTransition(change).finished.catch(() => {});
  root.classList.remove('wiping');
}
$('theme').onclick = e => setTheme(matchMedia('(prefers-color-scheme: light)').matches ? 'dark' : 'light', e.currentTarget);
addEventListener('contextmenu', e => { if (!e.target.matches('input')) e.preventDefault(); });

refresh().finally(() => requestAnimationFrame(() => requestAnimationFrame(() => { call('ready'); })));
