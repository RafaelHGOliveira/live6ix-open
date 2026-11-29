import { test } from 'node:test';
import assert from 'node:assert/strict';
import { thumbView, sameSource, THUMB_FRESH_MS } from '../public/thumbnail.js';

const monitor = { type: 'monitor', index: 0 };
const window_ = { type: 'window', id: '0x000A12F4' };
const image = (source, at = 1000) => ({ message: { type: 'thumbnail', source, jpeg: 'AAAA' }, at });
const stopped = { type: 'state', state: 'stopped', connected: true };

test('sources match by type and index or id', () => {
  assert.ok(sameSource(monitor, { type: 'monitor', index: 0 }));
  assert.ok(!sameSource(monitor, { type: 'monitor', index: 1 }));
  assert.ok(sameSource(window_, { type: 'window', id: '0x000A12F4' }));
  assert.ok(!sameSource(window_, { type: 'window', id: '0x000A12F5' }));
  assert.ok(!sameSource(monitor, window_));
  assert.ok(!sameSource(null, monitor));
});

test('a fresh image of the form source shows while stopped or errored', () => {
  assert.deepEqual(thumbView(image(monitor), stopped, monitor, 1000), { jpeg: 'AAAA' });
  assert.deepEqual(thumbView(image(monitor), { ...stopped, state: 'error' }, monitor, 1000 + THUMB_FRESH_MS - 1), { jpeg: 'AAAA' });
  assert.equal(thumbView(image(monitor), stopped, monitor, 1000 + THUMB_FRESH_MS), null, 'three images missed');
});

test('never for another source, while restarting or live, or with the app away', () => {
  assert.equal(thumbView(image(monitor), stopped, window_, 1000), null, 'the previous source, still in flight');
  assert.equal(thumbView(image(monitor), { ...stopped, state: 'restarting' }, monitor, 1000), null, 'right after Start');
  assert.equal(thumbView(image(monitor), { ...stopped, state: 'streaming' }, monitor, 1000), null);
  assert.equal(thumbView(image(monitor), { ...stopped, connected: false }, monitor, 1000), null);
  assert.equal(thumbView(null, stopped, monitor, 1000), null);
  assert.equal(thumbView(image(monitor), null, monitor, 1000), null, 'no state yet');
  assert.equal(thumbView(image(monitor), stopped, null, 1000), null, 'no form yet');
});

test('a minimized window shows the note', () => {
  const m = { message: { type: 'thumbnail', source: window_, minimized: true }, at: 1000 };
  assert.deepEqual(thumbView(m, stopped, window_, 1500), { minimized: true });
});
