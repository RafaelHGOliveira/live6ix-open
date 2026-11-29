import { test } from 'node:test';
import assert from 'node:assert/strict';
import { whepPath, iceServers, keepsWhep, directNote, NO_DIRECT } from '../public/transport.js';

test('the WHEP endpoint and ICE servers follow the transport', () => {
  assert.equal(whepPath('abcdefghij', 'direct'), '/abcdefghij/direct');
  assert.equal(whepPath('abcdefghij', 'server'), '/abcdefghij/whep');
  assert.equal(whepPath('abcdefghij', undefined), '/abcdefghij/whep', 'an older server sends no transport');
  assert.deepEqual(iceServers('direct'), [{ urls: 'stun:stun.cloudflare.com:3478' }]);
  assert.deepEqual(iceServers('server'), []);
});

test('a connected WHEP survives the app reconnecting only in Direct mode', () => {
  assert.equal(keepsWhep('streaming', 'server'), true);
  assert.equal(keepsWhep('streaming', 'direct'), true);
  assert.equal(keepsWhep('reconnecting', 'direct'), true);
  assert.equal(keepsWhep('reconnecting', 'server'), false);
  for (const s of ['restarting', 'waiting']) assert.equal(keepsWhep(s, 'direct'), false, s);
});

test('the upload note rounds bitrate × 1.5', () => {
  assert.equal(directNote(10_000), 'Media goes from this PC to each viewer: each one uses about 15 Mbit/s of your upload and sees your IP address. Viewers behind some networks can\'t connect; switch to Server for them.');
  assert.match(directNote(7_500), /about 11 Mbit\/s/);
  assert.equal(NO_DIRECT, 'This app version can\'t stream directly.');
});
