// Leaves a background colour out of a picture, for the Sources screen. The same sums as see() in overlay.hlsl, so what you
// see here is what gets recorded.
const rgb = hex => [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16));
export const hex = c => '#' + c.map(v => Math.round(v).toString(16).padStart(2, '0')).join('');

/** A copy of `raw` (ImageData) without the background that layer `l` leaves out. */
export function cutOut(raw, l) {
  const out = new ImageData(new Uint8ClampedArray(raw.data), raw.width, raw.height), px = out.data;
  const [kr, kg, kb] = rgb(l.cut), reach = l.cut_reach / 200 * 255, soft = Math.max(l.cut_soft / 200, .01) * 255;
  // Only greens and blues are used as screens, and only there are shadows part of the background.
  const red = .5 * kr - .4542 * kg - .0458 * kb, colourful = red < 0 ? Math.hypot(-.1146 * kr - .3854 * kg + .5 * kb, red) / 255 : 0;
  const luma = 1 - .9 * Math.min(colourful / .15, 1);
  for (let i = 0; i < px.length; i += 4) {
    const r = px[i] - kr, g = px[i + 1] - kg, b = px[i + 2] - kb;
    const y = (.2126 * r + .7152 * g + .0722 * b) * luma, u = -.1146 * r - .3854 * g + .5 * b, v = .5 * r - .4542 * g - .0458 * b;
    const a = (Math.sqrt(y * y + u * u + v * v) - reach) / soft;
    if (a >= 1) continue;
    if (a <= 0) { px[i + 3] = 0; continue; }
    // An edge is part background. Taking that part out leaves no rim of the old colour.
    px[i] = kr + r / a; px[i + 1] = kg + g / a; px[i + 2] = kb + b / a;
    px[i + 3] *= a;
  }
  return out;
}

/** The colour most of a picture's outer edge has, or null if there isn't one. */
export function edgeColour({ data, width: w, height: h }) {
  const seen = new Map();
  let all = 0;
  const look = (x, y) => {
    const i = (y * w + x) * 4;
    all++;
    if (data[i + 3] < 128) return;
    const c = [data[i], data[i + 1], data[i + 2]], k = c.map(v => v >> 5).join();
    const s = seen.get(k) ?? [0, 0, 0, 0];
    c.forEach((v, n) => s[n] += v);
    s[3]++;
    seen.set(k, s);
  };
  for (let x = 0; x < w; x++) { look(x, 0); look(x, h - 1); }
  for (let y = 1; y < h - 1; y++) { look(0, y); look(w - 1, y); }
  const [r, g, b, n] = [...seen.values()].sort((a, b) => b[3] - a[3])[0] ?? [0, 0, 0, 0];
  return n > all * .3 ? hex([r / n, g / n, b / n]) : null;
}
