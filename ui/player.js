import { $, ago, app, call, calm, clock, el, note, paint, size, src, title, tryCall } from './api.js';
import { restore } from './library.js';
import { refresh } from './main.js';

const v = $('video'), box = $('player');
let clip, tile, len = 0, from = 0, to = 0, plans = [], busy = false, planTimer;
const MIN = 0.5; // shortest trim, in seconds

/** Morphs the clicked tile into the player and back, where the system allows motion. */
async function morph(change, start, end) {
  if (!document.startViewTransition || calm()) return change();
  if (start) start.style.viewTransitionName = 'clip';
  const t = document.startViewTransition(() => {
    if (start) start.style.viewTransitionName = '';
    change();
    if (end) end.style.viewTransitionName = 'clip';
  });
  await t.finished.catch(() => {});
  if (end) end.style.viewTransitionName = '';
}

export function openPlayer(c, t) {
  clip = c; tile = t; len = c.seconds; from = 0; to = len; plans = [];
  v.src = src(c.path);
  v.volume = Number(localStorage.volume ?? 0.8);
  $('volume').value = v.volume; paint($('volume'));
  $('clip-name').value = title(c.path);
  drawMeta(); drawSizes(); drawRuler(); drawCut(); resetShare(); askPlan(0);
  return morph(() => { box.showModal(); box.focus(); }, t?.querySelector('.pic'), document.querySelector('.stage')).then(() => v.play().catch(() => {}));
}

export function closePlayer() {
  if (!box.open) return;
  if (busy) call('cancel_export');
  v.pause();
  return morph(() => box.close(), document.querySelector('.stage'), tile?.isConnected ? tile.querySelector('.pic') : null)
    .then(() => { if (!box.open) { v.removeAttribute('src'); v.load(); } });
}

function drawMeta() {
  $('clip-meta').textContent = `${clip.game}, ${ago(clip.created).toLowerCase()}, ${size(clip.size)}`;
  $('star').textContent = clip.starred ? 'Starred, never auto-deleted' : 'Star to keep forever';
  $('star').ariaPressed = String(clip.starred);
}

// ---- Trim ruler
function drawRuler() {
  const gaps = [1, 5, 10, 30, 60, 300, 600], small = gaps.find(g => len / g <= 90) ?? 1800, big = small === 1 ? (len > 45 ? 10 : 5) : small * 5;
  const out = [];
  for (let s = 0; s <= len; s += small) {
    const left = `${s / len * 100}%`;
    out.push(el('i' + (s % big ? '' : '.five'), { style: `left:${left}` }));
    if (s % big === 0 && s && s < len * .97) out.push(el('b', { style: `left:${left};bottom:-18px` }, clock(s)));
  }
  $('ruler-ticks').replaceChildren(...out);
}

function drawCut() {
  const pc = s => `${s / len * 100}%`;
  $('h-start').style.left = $('ruler-keep').style.left = pc(from);
  $('h-end').style.left = pc(to);
  $('ruler-keep').style.width = pc(to - from);
  for (const [h, s] of [[$('h-start'), from], [$('h-end'), to]]) { h.ariaValueNow = s.toFixed(1); h.ariaValueText = clock(s, true); h.ariaValueMin = 0; h.ariaValueMax = len; }
  const whole = from < .05 && to > len - .05;
  $('cut-len').textContent = whole ? '' : `Trimmed to ${(to - from).toFixed(1)} s`;
  $('save-trim').disabled = whole || busy;
}

function setCut(which, s, seek = true) {
  if (which === 'start') from = Math.max(0, Math.min(s, to - MIN)); else to = Math.min(len, Math.max(s, from + MIN));
  if (seek) v.currentTime = which === 'start' ? from : Math.max(from, to - .05);
  drawCut(); resetShare(); askPlan(200);
}

function drag(el, move) {
  el.addEventListener('pointerdown', e => {
    if (busy || e.button) return;
    e.preventDefault(); e.stopPropagation();
    el.setPointerCapture(e.pointerId);
    const r = $('ruler').getBoundingClientRect(), at = e => Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * len;
    const was = !v.paused; v.pause();
    move(at(e));
    el.onpointermove = e => move(at(e));
    el.onpointerup = el.onpointercancel = () => { el.onpointermove = el.onpointerup = el.onpointercancel = null; if (was) v.play().catch(() => {}); };
  });
}
drag($('h-start'), s => setCut('start', s));
drag($('h-end'), s => setCut('end', s));
drag($('ruler'), s => { v.currentTime = s; });
for (const [id, which] of [['h-start', 'start'], ['h-end', 'end']]) {
  $(id).onkeydown = e => {
    const d = { ArrowLeft: -.1, ArrowRight: .1 }[e.key];
    if (!d || busy) return;
    e.preventDefault(); e.stopPropagation();
    setCut(which, (which === 'start' ? from : to) + d * (e.shiftKey ? 10 : 1));
  };
}

// ---- Playback stays inside the trim
const toggle = () => { if (!v.paused) return v.pause(); if (v.currentTime >= to - .05 || v.currentTime < from) v.currentTime = from; v.play().catch(() => {}); };
v.onplay = v.onpause = () => {
  box.classList.toggle('playing', !v.paused);
  $('play').ariaLabel = v.paused ? 'Play' : 'Pause';
  $('play-icon').setAttribute('d', v.paused ? 'M8 5v14l11-7z' : 'M7 5h4v14H7zM13 5h4v14h-4z');
  if (!v.paused) requestAnimationFrame(follow);
};
v.onseeked = () => follow();
v.onloadedmetadata = () => {
  if (!Number.isFinite(v.duration) || Math.abs(v.duration - len) < .02) return;
  const whole = to >= len; len = v.duration; if (whole) to = len;
  drawRuler(); drawCut();
};
v.onerror = () => { if (v.getAttribute('src')) note('This clip won\'t play. The file may be damaged or gone.', true); };
function follow() {
  $('needle').style.left = `${Math.min(v.currentTime / len, 1) * 100}%`;
  $('time').textContent = `${clock(v.currentTime, true)} / ${clock(len, true)}`;
  if (v.paused || !box.open) return;
  if (v.currentTime >= to) v.currentTime = from;
  requestAnimationFrame(follow);
}
v.onclick = $('play').onclick = $('big-play').onclick = toggle;
$('volume').oninput = e => { v.volume = localStorage.volume = e.target.value; paint(e.target); };

// ---- Discord
const TIERS = [[20, 'Free'], [50, 'Nitro Basic'], [500, 'Nitro']];
function drawSizes() {
  const now = app.settings.discord_limit_mb;
  $('sizes').replaceChildren(...TIERS.map(([mb, who]) => el('button', { role: 'radio', ariaChecked: String(mb === now), onclick: async () => {
    if (busy) return;
    app.settings.discord_limit_mb = mb;
    drawSizes(); resetShare(); drawPlan();
    await tryCall('apply_settings', { settings: app.settings });
  } }, `${mb} MB`, el('small', {}, who))));
}
function askPlan(wait) {
  clearTimeout(planTimer);
  planTimer = setTimeout(async () => { plans = await tryCall('plan', { path: clip.path, seconds: to - from }) ?? []; drawPlan(); }, wait);
}
function drawPlan() {
  const mb = app.settings.discord_limit_mb, p = plans.find(p => p[0] === mb)?.[1];
  if (!p) return;
  const whole = from < .05 && to > len - .05;
  const fits = whole && clip.size <= mb * 1e6;
  $('size-note').textContent = p.Err ? p.Err : fits ? 'Already small enough, so it goes at full quality.' : `Shrinks to fit at ${p.Ok}.`;
  $('share').disabled = !!p.Err;
}
function resetShare() {
  $('share').classList.remove('done');
  $('share-label').textContent = 'Copy for Discord';
}
export function progress(p) { if (busy) document.querySelector('.load').style.transform = `scaleX(${p})`; }

async function work(button, label, busyText, job) {
  busy = true; v.pause(); drawCut();
  button.classList.add('busy'); label.textContent = busyText;
  $('share-cancel').hidden = false;
  try { return await job(); }
  catch (e) { if (e !== 'Cancelled.' && box.open) note(e, true); }
  finally { busy = false; button.classList.remove('busy'); progress(0); document.querySelector('.load').style.transform = ''; $('share-cancel').hidden = true; resetShare(); $('save-trim').textContent = 'Save trim as a new clip'; drawCut(); }
}
$('share').onclick = async () => {
  if (busy) return;
  const bytes = await work($('share'), $('share-label'), 'Shrinking', () => call('share', { path: clip.path, start: from, end: to, limitMb: app.settings.discord_limit_mb }));
  if (!bytes) return;
  $('share').classList.add('done');
  $('share-label').textContent = 'Copied';
  $('size-note').textContent = `${(bytes / 1e6).toFixed(1)} MB. Paste it into Discord with Ctrl+V.`;
};
$('share-cancel').onclick = () => call('cancel_export');
$('save-trim').onclick = async () => {
  if (busy) return;
  const path = await work($('save-trim'), $('save-trim'), 'Saving trim', () => call('save_trim', { path: clip.path, start: from, end: to }));
  if (path) note('Trim saved as a new clip');
};

// ---- The rest
$('star').onclick = async () => { clip.starred = !clip.starred; drawMeta(); await tryCall('star', { path: clip.path, on: clip.starred }); refresh(); };
$('reveal').onclick = () => tryCall('reveal', { path: clip.path });
$('delete').onclick = async () => {
  if (busy) return;
  const path = clip.path;
  v.pause(); v.removeAttribute('src'); v.load(); // let go of the file first
  tile?.stopPreview();
  await new Promise(r => setTimeout(r, 120));
  let bin;
  try { bin = await call('delete', { path }); } catch (e) { v.src = src(path); return note(e, true); }
  tile = null;
  await refresh(); await closePlayer();
  if (bin) note('Moved to the Recycle Bin', false, ['Undo', () => restore(bin)]);
  else note('Deleted. It didn\'t fit in the Recycle Bin.');
};
const name = $('clip-name');
name.onkeydown = e => { e.stopPropagation(); if (e.key === 'Enter') name.blur(); if (e.key === 'Escape') { e.preventDefault(); name.value = title(clip.path); name.blur(); } };
name.onblur = async () => {
  if (name.value.trim() === title(clip.path)) return;
  const at = v.currentTime, was = !v.paused;
  v.pause(); v.removeAttribute('src'); v.load();
  await new Promise(r => setTimeout(r, 120));
  const p = await tryCall('rename', { path: clip.path, name: name.value });
  if (p) clip.path = p;
  name.value = title(clip.path);
  v.src = src(clip.path); v.currentTime = at; if (was) v.play().catch(() => {});
  await refresh();
};
$('player-close').onclick = closePlayer;
box.addEventListener('cancel', e => { e.preventDefault(); closePlayer(); });
box.addEventListener('keydown', e => {
  if (e.target.matches('input')) return;
  const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
  if (e.key === ' ' && !e.target.matches('button')) { e.preventDefault(); toggle(); }
  else if (step) { e.preventDefault(); v.currentTime = Math.max(0, Math.min(len, v.currentTime + step)); }
  else if (e.key === 'i' && !busy) setCut('start', v.currentTime, false);
  else if (e.key === 'o' && !busy) setCut('end', v.currentTime, false);
});
export const playerOpen = () => box.open;
export function replaceClip(clips) { if (box.open) { const c = clips.find(c => c.path === clip.path); if (c) { clip = c; drawMeta(); } } }
