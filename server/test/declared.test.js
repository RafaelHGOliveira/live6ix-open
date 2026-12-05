import { test } from 'node:test';
import assert from 'node:assert/strict';
import { initialDeclaration, nextDeclaration, declaredCapabilities, codecFailure, undecodableText, connectFailureText } from '../public/declared.js';

const ALL = ['av1', 'h265', 'h264'];
const run = (supported, events) => declaredCapabilities(events.reduce(nextDeclaration, initialDeclaration(supported)));

test('starts as what getCapabilities says', () => {
  assert.deepEqual(run(ALL, []), { codecs: ALL, whepFailed: false, watching: false });
});

test('failed on H.265, then connected on H.264: H.265 leaves the list', () => {
  const events = [{ type: 'failed', codec: 'h265' }, { type: 'codec', codec: 'h264' }, { type: 'connected', codec: 'h264' }];
  assert.deepEqual(run(ALL, events), { codecs: ['av1', 'h264'], whepFailed: false, watching: true });
});

test('refused on H.265 and on H.264 without connecting: both leave at once', () => {
  const events = [{ type: 'failed', codec: 'h265' }, { type: 'codec', codec: 'h264' }, { type: 'failed', codec: 'h264' }];
  assert.deepEqual(run(ALL, events), { codecs: ['av1'], whepFailed: true, whepFailure: 'codec', watching: false });
});

test('refused AV1 leaves at once, so auto can switch the room down', () => {
  const events = [{ type: 'codec', codec: 'av1' }, { type: 'failed', codec: 'av1' }];
  assert.deepEqual(run(ALL, events), { codecs: ['h265', 'h264'], whepFailed: true, whepFailure: 'codec', watching: false });
});

test('a later connection on H.265 brings it back', () => {
  const events = [
    { type: 'failed', codec: 'h265' }, { type: 'codec', codec: 'h264' }, { type: 'connected', codec: 'h264' },
    { type: 'codec', codec: 'h265' }, { type: 'connected', codec: 'h265' },
  ];
  assert.deepEqual(run(ALL, events).codecs, ALL);
});

test('whepFailed belongs to the codec it happened on', () => {
  assert.equal(run(ALL, [{ type: 'failed', codec: 'av1' }]).whepFailed, true);
  assert.equal(run(ALL, [{ type: 'failed', codec: 'av1' }, { type: 'codec', codec: 'av1' }]).whepFailed, true, 'same codec again');
  assert.equal(run(ALL, [{ type: 'failed', codec: 'av1' }, { type: 'codec', codec: 'h264' }]).whepFailed, false, 'host switched');
  assert.equal(run(ALL, [{ type: 'failed', codec: 'av1' }, { type: 'connected', codec: 'av1' }]).whepFailed, false, 'retry connected');
});

test('slow: AV1 leaves for good, even after connecting on it again, so auto switches the room down', () => {
  const events = [{ type: 'codec', codec: 'av1' }, { type: 'connected', codec: 'av1' }, { type: 'slow', codec: 'av1' }];
  assert.deepEqual(run(ALL, events), { codecs: ['h265', 'h264'], whepFailed: false, watching: true });
  events.push({ type: 'lost' }, { type: 'codec', codec: 'av1' }, { type: 'connected', codec: 'av1' });
  assert.deepEqual(run(ALL, events).codecs, ['h265', 'h264']);
});

test('slow never takes H.264 out: it is the floor auto falls to', () => {
  assert.deepEqual(run(ALL, [{ type: 'connected', codec: 'h264' }, { type: 'slow', codec: 'h264' }]).codecs, ALL);
});

test('declares only what the browser supports', () => {
  assert.deepEqual(run(['h264'], [{ type: 'connected', codec: 'h264' }]), { codecs: ['h264'], whepFailed: false, watching: true });
});

test('repeated events change nothing more, and the input is never mutated', () => {
  const d = Object.freeze(initialDeclaration(ALL));
  const once = nextDeclaration(d, { type: 'failed', codec: 'h265' });
  const twice = nextDeclaration(once, { type: 'failed', codec: 'h265' });
  assert.deepEqual(declaredCapabilities(once), declaredCapabilities(twice));
  assert.deepEqual(declaredCapabilities(d), { codecs: ALL, whepFailed: false, watching: false });
});

test('codecFailure: only a refused offer or an answer the browser rejects is the codec', () => {
  assert.equal(codecFailure(Object.assign(new Error('WHEP 400'), { status: 400 })), true, 'codecs not supported by client');
  assert.equal(codecFailure(Object.assign(new DOMException('bad answer', 'OperationError'), { answer: true })), true, 'setRemoteDescription refused');
  assert.equal(codecFailure(new DOMException('too many', 'UnknownError')), false, 'RTCPeerConnection or createOffer: this browser, not the codec');
  assert.equal(codecFailure(Object.assign(new Error('WHEP 404'), { status: 404 })), false, 'path not ready');
  assert.equal(codecFailure(Object.assign(new Error('WHEP 503'), { status: 503 })), false, 'server');
  assert.equal(codecFailure(new TypeError('Failed to fetch')), false, 'network');
});

test('unreachable: whepFailed, but the codec stays declared even after another connects', () => {
  const events = [{ type: 'unreachable', codec: 'av1' }];
  assert.deepEqual(run(ALL, events), { codecs: ALL, whepFailed: true, whepFailure: 'network', watching: false });
  events.push({ type: 'codec', codec: 'h264' }, { type: 'connected', codec: 'h264' });
  assert.deepEqual(run(ALL, events), { codecs: ALL, whepFailed: false, watching: true });
});

test('stopped: a new session on the same codec starts without whepFailed', () => {
  const events = [{ type: 'failed', codec: 'av1' }, { type: 'stopped' }, { type: 'codec', codec: 'av1' }];
  assert.equal(run(ALL, events).whepFailed, false);
});

test('watching: on while WHEP is connected, off when it is lost or the stream stops', () => {
  const watching = (events) => run(ALL, events).watching;
  const connected = { type: 'connected', codec: 'av1' };
  assert.equal(watching([]), false);
  assert.equal(watching([{ type: 'codec', codec: 'av1' }, connected]), true);
  assert.equal(watching([connected, { type: 'lost' }]), false, 'failed after connecting, or stopWhep');
  assert.equal(watching([connected, { type: 'stopped' }]), false, 'the stream stopped');
  assert.equal(watching([connected, { type: 'lost' }, connected]), true, 'reconnected');
  assert.equal(watching([connected, { type: 'lost' }, { type: 'lost' }]), false, 'lost twice is still off');
});

test('the last failure says its kind: a refused offer is the codec, anything else the network', () => {
  assert.equal(run(ALL, [{ type: 'failed', codec: 'h264' }]).whepFailure, 'codec');
  assert.equal(run(ALL, [{ type: 'unreachable', codec: 'h264' }]).whepFailure, 'network');
  assert.equal(run(ALL, [{ type: 'failed', codec: 'h264' }, { type: 'unreachable', codec: 'h264' }]).whepFailure, 'network', 'the last one');
  assert.equal(run(ALL, [{ type: 'unreachable', codec: 'h264' }, { type: 'connected', codec: 'h264' }]).whepFailure, undefined, 'connected clears it');
  assert.equal(run(ALL, [{ type: 'unreachable', codec: 'h264' }, { type: 'stopped' }]).whepFailure, undefined);
  assert.equal(run(ALL, [{ type: 'unanswered', codec: 'h264' }]).whepFailure, 'path', 'a request never answered (issue #34)');
  assert.equal(run(ALL, [{ type: 'unreachable', codec: 'h264' }, { type: 'unanswered', codec: 'h264' }]).whepFailure, 'network', 'it does not replace the network');
  assert.equal(run(ALL, [{ type: 'unanswered', codec: 'h264' }, { type: 'unreachable', codec: 'h264' }]).whepFailure, 'network');
});

test('a browser that cannot decode AV1 or H.265 is told to ask for H.264', () => {
  assert.equal(undecodableText('av1'), 'Your browser cannot decode AV1. Ask the broadcaster to switch to H.264.');
  assert.equal(undecodableText('h265'), 'Your browser cannot decode H.265. Ask the broadcaster to switch to H.264.');
});

test('a browser that cannot decode H.264 is not told to switch to it', () => {
  assert.equal(undecodableText('h264'), 'Your browser cannot play this stream. Try another browser.');
});

test('a refused offer says the codec; path and network failures keep "Could not connect"', () => {
  assert.equal(connectFailureText({ status: 400 }), 'Your browser could not play the stream\'s codec. Trying again…');
  assert.equal(connectFailureText({ answer: true }), 'Your browser could not play the stream\'s codec. Trying again…');
  assert.equal(connectFailureText({ status: 404 }), 'Could not connect. Trying again…');
  assert.equal(connectFailureText({ status: 502 }), 'Could not connect. Trying again…');
  assert.equal(connectFailureText(new TypeError('fetch failed')), 'Could not connect. Trying again…');
  assert.equal(connectFailureText(new Error('createOffer')), 'Could not connect. Trying again…');
});
