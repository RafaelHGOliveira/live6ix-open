// The host page's still before the live (spec 2026-10-09-host-thumbnail 6). Pure, for
// test/thumbnail.test.js.

import { sourceValue } from './form.js';

// Three missed images (the app sends one a second).
export const THUMB_FRESH_MS = 3000;

export const sameSource = (a, b) => !!a && !!b && sourceValue(a) === sourceValue(b);

// thumb: the last `thumbnail` with its arrival time ({ message, at }), or null; state: the last
// host `state`; source: the form's. What the stage shows: { jpeg }, { minimized: true } or null.
export function thumbView(thumb, state, source, now) {
  if (!thumb || !state?.connected || !['stopped', 'error'].includes(state.state)) return null;
  if (now - thumb.at >= THUMB_FRESH_MS || !sameSource(thumb.message.source, source)) return null;
  return thumb.message.minimized ? { minimized: true } : { jpeg: thumb.message.jpeg };
}
