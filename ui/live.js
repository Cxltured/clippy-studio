// The strip at the top: a ruler of the last seconds that fills while a game is open.
import { $, app, call, calm, clock, el } from './api.js';

let timer, ruledFor;

function rule(secs) {
  if (ruledFor === secs) return;
  ruledFor = secs;
  const ticks = [], labels = [], step = secs > 60 ? 20 : secs > 30 ? 10 : 5;
  for (let s = 0; s <= secs; s++) {
    const left = `${(1 - s / secs) * 100}%`;
    if (s && s < secs) ticks.push(el('i' + (s % 5 ? '' : '.five'), { style: `left:${left}` }));
    if (s % step === 0 || s === secs) {
      if (s !== secs && secs - s < step / 2) continue;
      labels.unshift(el('span', { style: `left:${left}` }, s ? `${s} s ago` : 'now'));
    }
  }
  $('tape-ticks').replaceChildren(...ticks);
  $('tape-labels').replaceChildren(...labels);
}

function tick() {
  // Minimised: nothing to draw.
  if (document.hidden) return;
  const { state, settings } = app, secs = settings.clip_seconds;
  document.body.classList.toggle('blink', !!state.recording_since && Math.floor(Date.now() / 1000) % 2 === 0);
  const have = state.since ? Math.min((Date.now() - state.since) / 1000, secs) : 0;
  const fill = $('tape-fill');
  if (state.recording_since) {
    $('live-sub').textContent = `Recording for ${clock((Date.now() - state.recording_since) / 1000)}`;
  } else if (state.game && !state.since) {
    $('live-sub').textContent = 'Waiting for its first picture';
  } else if (state.game) {
    $('live-sub').textContent = have < secs ? `${Math.floor(have)} of ${secs} seconds ready` : `The last ${secs} seconds are ready to clip`;
  }
  fill.style.transform = `translateX(${(1 - have / secs) * 100}%)`;
}

export function drawLive() {
  const { state, settings } = app;
  rule(settings.clip_seconds);
  document.body.classList.toggle('is-recording', !!state.recording_since);
  document.body.classList.toggle('is-desktop', !!state.desktop);
  $('live-title').textContent = state.desktop ? 'Recording your desktop' : state.game ?? (settings.auto_capture ? `Waiting for ${state.source ?? 'a game'}` : 'Clipping is paused');
  if (!state.game) $('live-sub').textContent = !settings.auto_capture ? 'Turn on "Start by itself" in settings to clip again.' : state.source ? 'Clippy starts by itself once it\'s connected or open.' : 'Open a game and Clippy starts by itself.';
  $('save').disabled = !state.game;
  $('record').disabled = !state.game || state.desktop;
  $('save-key').textContent = settings.hotkey_clip;
  $('record-key').textContent = settings.hotkey_record;
  $('record-label').textContent = state.recording_since && !state.desktop ? 'Stop' : 'Record';
  $('desktop-key').textContent = settings.hotkey_desktop;
  $('desktop-label').textContent = state.desktop ? 'Stop' : 'Record desktop';
  $('warnings').replaceChildren(...(state.warnings ?? []).map(w => el('li', {}, w)));
  clearInterval(timer);
  tick();
  if (state.game) timer = setInterval(tick, 500);
}

/** The saved piece leaves the strip and lands on the new clip. */
export function cutTo(tile) {
  if (calm() || !tile) return;
  const from = $('tape').getBoundingClientRect(), to = tile.querySelector('.pic').getBoundingClientRect();
  const piece = el('div.cutting');
  document.body.append(piece);
  const box = r => ({ left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px` });
  piece.animate([
    { ...box({ left: from.left, top: from.top, width: from.width, height: 42 }), opacity: .9 },
    { ...box({ left: from.left, top: from.top + 14, width: from.width, height: 42 }), opacity: .9, offset: .25, easing: 'cubic-bezier(.6,0,.2,1)' },
    { ...box(to), opacity: .9, offset: .8 },
    { ...box(to), opacity: 0 },
  ], { duration: 780, easing: 'ease-out' }).finished.finally(() => piece.remove());
}

for (const [id, action] of [['save', 'clip'], ['record', 'record'], ['desktop', 'desktop']]) $(id).onclick = () => call('press', { action });
