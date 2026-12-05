import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { whepPath, ICE_SERVERS, keepsWhep, validId, followConnection, UNREACHABLE_TEXT, CONNECT_TIMEOUT_MS } from '../public/whep.js';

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

// Issue #34: a connection that fails, or isn't connected 15 s after the WHEP answer, is a network
// that can't be reached directly. A fake RTCPeerConnection: its connectionState and the event.
const peer = () => {
  const pc = new EventTarget();
  pc.connectionState = 'new';
  pc.to = (state) => { pc.connectionState = state; pc.dispatchEvent(new Event('connectionstatechange')); };
  return pc;
};
const follow = (pc) => {
  const seen = [];
  const stop = followConnection(pc, { connected: () => seen.push('connected'), unreachable: () => seen.push('unreachable'), lost: () => seen.push('lost') });
  return { seen, stop };
};

test('the message a Viewer sees when the stream can\'t reach their network', () => {
  assert.equal(UNREACHABLE_TEXT, 'This stream can\'t reach your network directly. Try another network: Wi-Fi instead of mobile data, or the reverse.');
  assert.equal(CONNECT_TIMEOUT_MS, 15000);
});

test('a connection that reaches failed before connecting is unreachable', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const pc = peer();
  const { seen } = follow(pc);
  pc.to('checking');
  pc.to('failed');
  t.mock.timers.tick(CONNECT_TIMEOUT_MS);
  assert.deepEqual(seen, ['unreachable'], 'once, and the timer is gone');
});

test('a connection still not connected 15 s after the answer is unreachable', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const pc = peer();
  const { seen } = follow(pc);
  pc.to('checking');
  t.mock.timers.tick(CONNECT_TIMEOUT_MS - 1);
  assert.deepEqual(seen, [], 'not before the 15 s');
  t.mock.timers.tick(1);
  assert.deepEqual(seen, ['unreachable']);
  pc.to('failed');
  assert.deepEqual(seen, ['unreachable'], 'told once');
});

test('a connection that connects in time watches, and a failure after that is a lost connection', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const pc = peer();
  const { seen } = follow(pc);
  t.mock.timers.tick(CONNECT_TIMEOUT_MS - 1);
  pc.to('connected');
  t.mock.timers.tick(CONNECT_TIMEOUT_MS);
  pc.to('failed');
  assert.deepEqual(seen, ['connected', 'lost'], 'never unreachable once it played');
});

test('a connection that connects after the 15 s still watches; stop() ends the following', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const late = peer();
  const { seen } = follow(late);
  t.mock.timers.tick(CONNECT_TIMEOUT_MS);
  late.to('connected');
  assert.deepEqual(seen, ['unreachable', 'connected']);
  const stopped = peer();
  const other = follow(stopped);
  other.stop();
  t.mock.timers.tick(CONNECT_TIMEOUT_MS);
  stopped.to('failed');
  assert.deepEqual(other.seen, []);
});

test('the Viewer page follows its WHEP connection with it and shows the message until the video plays', () => {
  const page = readFileSync(new URL('../public/page.js', import.meta.url), 'utf8');
  assert.match(page, /followConnection\(current\.pc, \{/);
  const unreachable = page.slice(page.indexOf('unreachable: () => {'), page.indexOf('lost: () => {'));
  assert.ok(unreachable.includes("report({ type: 'unreachable', codec })") && unreachable.includes('retry(UNREACHABLE_TEXT)'), 'the handler reports and shows the message');
  assert.match(page, /show\(cantReach \? UNREACHABLE_TEXT : 'Connecting…'\)/, 'a retry keeps the message');
  const failed = page.slice(page.indexOf('if (error) {'), page.indexOf('whep = current;'));
  assert.ok(failed.includes("report({ type: codecFailure(error) ? 'failed' : 'unanswered', codec });") && !failed.includes("'unreachable'"), 'a request that never got an answer is unanswered, not unreachable');
  assert.ok(!page.includes("retry('Could not connect. Trying again…');\n"), 'the old ICE failure line is gone');
});
