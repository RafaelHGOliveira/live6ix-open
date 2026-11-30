import { test } from 'node:test';
import assert from 'node:assert/strict';
import { whepPath, ICE_SERVERS, keepsWhep, validId } from '../public/whep.js';

test('the WHEP endpoint and ICE servers', () => {
  assert.equal(whepPath('abcdefghij'), '/abcdefghij/direct');
  assert.deepEqual(ICE_SERVERS, [{ urls: 'stun:stun.cloudflare.com:3478' }]);
});

test('a connected WHEP survives the app reconnecting', () => {
  assert.equal(keepsWhep('streaming'), true);
  assert.equal(keepsWhep('reconnecting'), true);
  for (const s of ['restarting', 'waiting', 'stopped']) assert.equal(keepsWhep(s), false, s);
});

test('a page takes the Host page id and the Link secret, nothing else', () => {
  assert.equal(validId('abcdefghij'), true, 'the Host page');
  assert.equal(validId('abcdefghijklmnopqrstuvwxyz'), true, 'a Viewer link');
  for (const id of ['', 'abcdefghi', 'abcdefghijk', 'ABCDEFGHIJ', 'abcdefghi1', 'abcdefghijklmnopqrstuvwxy', 'abcdefghijklmnopqrstuvwxyz2', 'static/page.js']) assert.equal(validId(id), false, id);
});
