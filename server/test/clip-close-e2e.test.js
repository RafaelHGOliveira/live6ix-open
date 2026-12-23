// The part of app/tests/clip-close-e2e.mjs that needs no App: what it calls a broken Clip, from the MP4's boxes.
// The script itself runs the App, on Windows, by hand.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { fault, tracks } from '../../app/tests/clip-close-e2e.mjs';

const box = (type, ...content) => {
  const body = Buffer.concat(content);
  const head = Buffer.alloc(8);
  head.writeUInt32BE(8 + body.length, 0);
  head.write(type, 4, 'latin1');
  return Buffer.concat([head, body]);
};

// A track of `seconds` at 1000 units a second, with 32-bit times (version 0) or 64-bit ones (version 1).
function track(kind, seconds, version = 0) {
  const mdhd = Buffer.alloc(version ? 36 : 24);
  mdhd[0] = version;
  mdhd.writeUInt32BE(1000, version ? 20 : 12);
  if (version) mdhd.writeBigUInt64BE(BigInt(seconds * 1000), 24);
  else mdhd.writeUInt32BE(seconds * 1000, 16);
  return box('trak', box('tkhd', Buffer.alloc(84)), box('mdia', box('mdhd', mdhd), box('hdlr', Buffer.alloc(8), Buffer.from(kind, 'latin1'), Buffer.alloc(13))));
}

const clip = (...of) => Buffer.concat([box('ftyp', Buffer.from('isom')), box('mdat', Buffer.alloc(500)), box('moov', box('mvhd', Buffer.alloc(100)), ...of)]);

test('a whole Clip has no fault, and each way one can be broken is named', () => {
  const whole = clip(track('vide', 19), track('soun', 20, 1));
  assert.deepEqual(tracks(whole), { vide: 19, soun: 20 });
  assert.equal(fault(whole, 20), null, 'a little short: it starts at a keyframe');
  // FFmpeg finishes the file when the App dies feeding it: a sound MP4, only shorter.
  assert.match(fault(clip(track('vide', 13), track('soun', 13)), 20), /cut short of the 20\.0 s recorded: vide 13\.0 s, soun 13\.0 s/);
  assert.match(fault(clip(track('vide', 20), track('soun', 5)), 20), /recorded: soun 5\.0 s$/);
  assert.match(fault(clip(track('soun', 20)), 20), /no video/);
  assert.match(fault(clip(track('vide', 20)), 20), /no audio/);
  // Killed while it writes: no index, or a box that stops half way.
  assert.match(fault(whole.subarray(0, 12 + 508), 20), /no index/);
  assert.match(fault(whole.subarray(0, 300), 20), /mdat box isn't finished/);
  assert.match(fault(whole.subarray(0, 15), 20), /middle of a box/);
  assert.match(fault(Buffer.alloc(0), 20), /no index/);
});
