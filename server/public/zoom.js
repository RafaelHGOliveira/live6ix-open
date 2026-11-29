// Pinch zoom on the viewer's picture. A view is { s, x, y }: the <video> drawn at scale s from its
// top-left corner, moved by x, y (CSS `translate(x, y) scale(s)` with origin 0 0), in a w x h box.
// Points are { x, y } in the box's coordinates.
export const MAX_ZOOM = 4;
export const NONE = Object.freeze({ s: 1, x: 0, y: 0 });

const between = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const distance = (a, b) => Math.hypot(a.x - b.x, a.y - b.y);
const middle = (a, b) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });

// The picture never leaves a gap inside its box.
export function clampView({ s, x, y }, w, h) {
  s = between(s, 1, MAX_ZOOM);
  return { s, x: between(x, w * (1 - s), 0), y: between(y, h * (1 - s), 0) };
}

// Two fingers that were at a0, b0 when the gesture started on `start` are now at a, b: the
// picture point under their first midpoint stays under the current one.
export function pinch(start, a0, b0, a, b, w, h) {
  const s = between(start.s * distance(a, b) / distance(a0, b0), 1, MAX_ZOOM);
  const m0 = middle(a0, b0), m = middle(a, b);
  const px = (m0.x - start.x) / start.s, py = (m0.y - start.y) / start.s;
  return clampView({ s, x: m.x - px * s, y: m.y - py * s }, w, h);
}

// One finger moved by dx, dy since the drag started on `start`.
export function pan(start, dx, dy, w, h) {
  return clampView({ s: start.s, x: start.x + dx, y: start.y + dy }, w, h);
}
