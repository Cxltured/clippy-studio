const { invoke, convertFileSrc } = window.__TAURI__.core;
export const { listen } = window.__TAURI__.event;
export const win = window.__TAURI__.window.getCurrentWindow();
export const call = invoke;
export const src = convertFileSrc;
export const $ = id => document.getElementById(id);
/** Shared state: the latest snapshot from the recorder. */
export const app = { state: {}, settings: {}, defaults: {}, clips: [], deleted: [], used: 0, free: null };

/** True when the player has turned animations off. */
export const calm = () => !app.settings.animations;

/** el('button.btn', {onclick}, 'Text', child) */
export function el(spec, props = {}, ...kids) {
  const [tag, ...cls] = spec.split('.');
  const n = document.createElement(tag || 'div');
  if (cls.length) n.className = cls.join(' ');
  for (const [k, v] of Object.entries(props)) k in n ? (n[k] = v) : n.setAttribute(k, v);
  n.append(...kids.filter(k => k != null));
  return n;
}

/** `act` is an optional [label, what to do] button. */
export function note(text, bad = false, act = null) {
  const n = el('div.note' + (bad ? '.bad' : ''), {}, String(text));
  if (act) n.append(el('button', { onclick: () => { n.remove(); act[1](); } }, act[0]));
  const box = $('notes');
  // An open dialog covers everything else, so messages go inside it.
  (document.querySelector('dialog[open]:last-of-type') ?? document.body).append(box);
  box.append(n);
  setTimeout(() => { n.classList.add('out'); setTimeout(() => n.remove(), 220); }, act ? 9000 : bad ? 6000 : 3200);
}

/** Runs a command and shows what went wrong, if anything. Returns undefined on failure. */
export const tryCall = (cmd, args) => invoke(cmd, args).catch(e => { note(e, true); });

export function size(bytes) {
  const gb = bytes / 1e9;
  return gb >= 100 ? `${Math.round(gb)} GB` : gb >= 1 ? `${gb.toFixed(1)} GB` : bytes >= 1e6 ? `${Math.round(bytes / 1e6)} MB` : bytes ? 'under 1 MB' : '0 GB';
}

export function clock(s, tenths = false) {
  const t = tenths ? Math.floor(s * 10 + 1e-6) / 10 : Math.round(s);
  const h = Math.floor(t / 3600), m = Math.floor(t / 60) % 60, r = t % 60;
  const ss = tenths ? r.toFixed(1).padStart(4, '0') : String(Math.floor(r)).padStart(2, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${ss}` : `${m}:${ss}`;
}

export function ago(ms) {
  const s = (Date.now() - ms) / 1000;
  if (s < 60) return 'Just now';
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  const d = new Date(ms), today = new Date().setHours(0, 0, 0, 0);
  const time = d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
  if (ms >= today) return `Today, ${time}`;
  if (ms >= today - 864e5) return `Yesterday, ${time}`;
  return d.toLocaleDateString([], { day: 'numeric', month: 'short', year: d.getFullYear() === new Date().getFullYear() ? undefined : 'numeric' });
}

export const title = path => path.split('\\').pop().replace(/\.mp4$/i, '');

/** Keeps a slider's filled part in step with its value. */
export function paint(r) {
  r.style.setProperty('--p', `${(r.value - r.min) / (r.max - r.min) * 100}%`);
}
