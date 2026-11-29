import { test } from 'node:test';
import assert from 'node:assert/strict';
import { MAX_ZOOM, NONE, clampView, pinch, pan } from '../public/zoom.js';

const W = 400, H = 225;
const p = (x, y) => ({ x, y });

test('clampView: scale between 1 and MAX_ZOOM, picture always covering the box', () => {
  assert.deepEqual(clampView({ s: 0.5, x: 30, y: -10 }, W, H), NONE);
  assert.deepEqual(clampView({ s: 9, x: 0, y: 0 }, W, H), { s: MAX_ZOOM, x: 0, y: 0 });
  assert.deepEqual(clampView({ s: 2, x: 50, y: 50 }, W, H), { s: 2, x: 0, y: 0 }, 'no gap on the left or top');
  assert.deepEqual(clampView({ s: 2, x: -999, y: -999 }, W, H), { s: 2, x: -W, y: -H }, 'no gap on the right or bottom');
  assert.deepEqual(clampView({ s: 2, x: -100, y: -50 }, W, H), { s: 2, x: -100, y: -50 });
});

test('pinch: the picture point under the first midpoint stays under the fingers', () => {
  // Fingers 100 px apart around (200, 100), spread to 200 px: 2x, that point stays put.
  const v = pinch(NONE, p(150, 100), p(250, 100), p(100, 100), p(300, 100), W, H);
  assert.deepEqual(v, { s: 2, x: -200, y: -100 });
  assert.equal((200 - v.x) / v.s, 200, 'picture point under the fingers');
  assert.equal((100 - v.y) / v.s, 100);
});

test('pinch: moving both fingers pans, past MAX_ZOOM stops growing, pinching in ends at 1x', () => {
  const start = { s: 2, x: -200, y: -100 };
  const a0 = p(150, 100), b0 = p(250, 100);
  assert.deepEqual(pinch(start, a0, b0, p(170, 90), p(270, 90), W, H), { s: 2, x: -180, y: -110 });
  assert.equal(pinch(start, a0, b0, p(0, 100), p(400, 100), W, H).s, MAX_ZOOM);
  assert.deepEqual(pinch(start, a0, b0, p(195, 100), p(205, 100), W, H), NONE);
});

test('pan: one finger drags the zoomed picture, never past its edges', () => {
  const start = { s: 2, x: -200, y: -100 };
  assert.deepEqual(pan(start, 30, -20, W, H), { s: 2, x: -170, y: -120 });
  assert.deepEqual(pan(start, 500, 500, W, H), { s: 2, x: 0, y: 0 });
  assert.deepEqual(pan(NONE, 30, 30, W, H), NONE, 'at 1x there is nothing to drag');
});
