import { test } from 'node:test';
import assert from 'node:assert/strict';
import { gateView } from '../public/gate.js';

test('gateView: a username is the logged-in card, whatever login says', () => {
  assert.deepEqual(gateView({ login: false, username: 'tavinho' }), { mode: 'user', username: 'tavinho', discord: false });
  assert.deepEqual(gateView({ login: true, username: 'tavinho' }), { mode: 'user', username: 'tavinho', discord: true });
});

test('gateView: no username is the guest form, Discord only when offered; a failure or junk is a plain guest', () => {
  assert.deepEqual(gateView({ login: true, username: null }), { mode: 'guest', username: null, discord: true });
  assert.deepEqual(gateView({ login: false, username: null }), { mode: 'guest', username: null, discord: false });
  for (const bad of [null, undefined, {}, 'x', { username: '' }, { username: 5, login: 'yes' }]) {
    assert.deepEqual(gateView(bad), { mode: 'guest', username: null, discord: false }, JSON.stringify(bad));
  }
});
