import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readStats, readQuality, qualityView, playbackReport, tooSlow } from '../public/playback.js';

const chrome = (o) => new Map([
  ['IT01V', { type: 'inbound-rtp', kind: 'video', timestamp: o.at, framesPerSecond: o.fps, freezeCount: o.freezes, totalFreezesDuration: o.freezeSec, packetsLost: o.lost, packetsReceived: o.packets, jitter: o.jitter,
    framesReceived: o.received, framesDropped: o.dropped, framesDecoded: o.decoded, totalDecodeTime: o.decodeSec, jitterBufferDelay: o.bufferSec, jitterBufferEmittedCount: o.emitted,
    jitterBufferTargetDelay: o.targetSec, jitterBufferMinimumDelay: o.minSec }],
  ['IT01A', { type: 'inbound-rtp', kind: 'audio', packetsLost: 999, jitter: 9 }],
  ['T01', { type: 'transport', selectedCandidatePairId: 'CP1' }],
  ['CP0', { type: 'candidate-pair', id: 'CP0', nominated: true, state: 'succeeded', currentRoundTripTime: 0.9 }],
  ['CP1', { type: 'candidate-pair', id: 'CP1', nominated: true, state: 'succeeded', currentRoundTripTime: 0.18 }],
]);

test('the video receiver and the selected pair, never the audio', () => {
  assert.deepEqual(readStats(chrome({ at: 5000.5, fps: 88.5, freezes: 3, freezeSec: 2.5, lost: 120, packets: 9000, jitter: 0.012, received: 904, dropped: 4, decoded: 900, decodeSec: 3.6, bufferSec: 45, emitted: 900, targetSec: 50, minSec: 40 })),
    { at: 5000.5, fps: 88.5, freezes: 3, freezeSec: 2.5, lost: 120, packets: 9000, jitter: 0.012, rtt: 0.18, received: 904, dropped: 4, decoded: 900, decodeSec: 3.6, bufferSec: 45, emitted: 900, bufferTargetSec: 50, bufferMinSec: 40 });
});

// A 10 s window (unless `ms` says otherwise) at 90 fps: 900 frames arrive, 11.1 ms apart.
const window10s = (o) => [
  readStats(chrome({ at: 1000, received: 1000, dropped: 0, decoded: 1000, decodeSec: 1 })),
  readStats(chrome({ at: 1000 + (o.ms ?? 10_000), received: 1000 + o.received, dropped: o.dropped, decoded: 1000 + o.decoded, decodeSec: 1 + o.decodeSec })),
];

test('tooSlow: decoding takes longer than the frames arrive apart and drops 5 % or more (Al4zn, AV1 1440p90, 2026-10-12)', () => {
  assert.equal(tooSlow(...window10s({ received: 900, dropped: 100, decoded: 640, decodeSec: 640 * 0.065 })), true);
});

test('tooSlow: not for drops with a fast decoder (a stall upstream), nor a slow decoder that keeps up', () => {
  assert.equal(tooSlow(...window10s({ received: 900, dropped: 300, decoded: 600, decodeSec: 600 * 0.0004 })), false, 'hardware decoder, frames dropped after a freeze');
  assert.equal(tooSlow(...window10s({ received: 900, dropped: 10, decoded: 890, decodeSec: 890 * 0.015 })), false, 'slow decode, 1 % dropped');
  assert.equal(tooSlow(...window10s({ received: 600, dropped: 40, decoded: 560, decodeSec: 560 * 0.012 })), false, '60 fps: 12 ms is under 16.7 ms');
});

test('tooSlow: the frame interval comes from the snapshots\' timestamps, not the nominal 10 s', () => {
  // A background tab's interval stretched to 60 s: 5400 frames at 90 fps are still 11.1 ms apart.
  assert.equal(tooSlow(...window10s({ ms: 60_000, received: 5400, dropped: 540, decoded: 4860, decodeSec: 4860 * 0.003 })), false);
  assert.equal(tooSlow(...window10s({ ms: 60_000, received: 5400, dropped: 540, decoded: 4860, decodeSec: 4860 * 0.065 })), true);
});

test('tooSlow: no frames, a missing counter or a new receiver say nothing', () => {
  assert.equal(tooSlow(...window10s({ received: 0, dropped: 0, decoded: 0, decodeSec: 0 })), false);
  const ff = (lost) => readStats(new Map([['v', { type: 'inbound-rtp', kind: 'video', framesPerSecond: 60, packetsLost: lost }]]));
  assert.equal(tooSlow(ff(0), ff(5)), false, 'Firefox without the counters');
  const [a, b] = window10s({ received: 900, dropped: 100, decoded: 640, decodeSec: 42 });
  assert.equal(tooSlow(b, a), false, 'counters went backwards');
});

test('the first snapshot of a connection only anchors; then the last window', () => {
  const a = readStats(chrome({ fps: 90, freezes: 1, freezeSec: 1.1, lost: 0, jitter: 0.01 }));
  const b = readStats(chrome({ fps: 88.5, freezes: 3, freezeSec: 2.5, lost: 120, jitter: 0.012 }));
  assert.equal(playbackReport(null, a), null);
  assert.deepEqual(playbackReport(a, b), { type: 'playback', fps: 88.5, freezes: 2, freezeMs: 1400, lost: 120, jitterMs: 12, rttMs: 180 });
});

test('frames the browser dropped, and the mean decode time and jitter buffer delay per frame of the last 10 s', () => {
  const a = readStats(chrome({ fps: 90, lost: 0, jitter: 0.01, dropped: 4, decoded: 1000, decodeSec: 4, bufferSec: 50, emitted: 1000 }));
  const b = readStats(chrome({ fps: 90, lost: 0, jitter: 0.01, dropped: 34, decoded: 1880, decodeSec: 14.56, bufferSec: 94, emitted: 1880 }));
  assert.deepEqual(playbackReport(a, b), { type: 'playback', fps: 90, lost: 0, jitterMs: 10, rttMs: 180, dropped: 30, decodeMs: 12, bufferMs: 50 });
});

test('the packets and frames received in the window, for the App\'s loss and drop shares (issue #29)', () => {
  const at = (o) => readStats(new Map([['v', { type: 'inbound-rtp', kind: 'video', framesPerSecond: 90, packetsLost: o.lost, packetsReceived: o.packets, framesReceived: o.frames, jitter: 0.01 }]]));
  assert.deepEqual(playbackReport(at({ lost: 2, packets: 1000, frames: 500 }), at({ lost: 6, packets: 2496, frames: 677 })), { type: 'playback', fps: 90, lost: 4, packets: 1496, frames: 177, jitterMs: 10 });
  assert.deepEqual(playbackReport(at({ packets: 2000, frames: 700 }), at({ packets: 10, frames: 5 })), { type: 'playback', fps: 90, jitterMs: 10 }, 'a new receiver: no delta');
});

test('Chrome\'s own jitter buffer target and minimum, per emitted frame like bufferMs; Firefox leaves them out', () => {
  const a = readStats(chrome({ fps: 90, lost: 0, jitter: 0.01, bufferSec: 50, targetSec: 55, minSec: 40, emitted: 1000 }));
  const b = readStats(chrome({ fps: 90, lost: 0, jitter: 0.01, bufferSec: 94, targetSec: 143, minSec: 128, emitted: 1880 }));
  assert.deepEqual(playbackReport(a, b), { type: 'playback', fps: 90, lost: 0, jitterMs: 10, rttMs: 180, bufferMs: 50, bufferTargetMs: 100, bufferMinMs: 100 });
  const c = readStats(chrome({ fps: 90, lost: 0, jitter: 0.01, bufferSec: 50, emitted: 1000 }));
  const d = readStats(chrome({ fps: 90, lost: 0, jitter: 0.01, bufferSec: 94, emitted: 1880 }));
  assert.deepEqual(playbackReport(c, d), { type: 'playback', fps: 90, lost: 0, jitterMs: 10, rttMs: 180, bufferMs: 50 });
});

test('no frame decoded in the 10 s: no per-frame means', () => {
  const a = readStats(chrome({ fps: 0, lost: 0, jitter: 0, dropped: 0, decoded: 500, decodeSec: 2, bufferSec: 25, emitted: 500 }));
  assert.deepEqual(playbackReport(a, a), { type: 'playback', fps: 0, lost: 0, jitterMs: 0, rttMs: 180, dropped: 0 });
});

test('Firefox (no freeze counters) leaves those fields out', () => {
  const ff = (lost) => new Map([['v', { type: 'inbound-rtp', kind: 'video', framesPerSecond: 60, packetsLost: lost, jitter: 0.003 }]]);
  assert.deepEqual(playbackReport(readStats(ff(0)), readStats(ff(5))), { type: 'playback', fps: 60, lost: 5, jitterMs: 3 });
});

test('a counter that went backwards (a new receiver) gives no delta; values are capped', () => {
  const a = readStats(chrome({ fps: 2000, freezes: 5, freezeSec: 9, lost: 50, jitter: 200 }));
  const b = readStats(chrome({ fps: 2000, freezes: 1, freezeSec: 1, lost: 10, jitter: 200 }));
  assert.deepEqual(playbackReport(a, b), { type: 'playback', fps: 1000, jitterMs: 100_000, rttMs: 180 });
});

test('qualityView: height, frame rate and the bitrate between two snapshots', () => {
  const snap = (at, bytes, o = {}) => readQuality(new Map([['v', { type: 'inbound-rtp', kind: 'video', timestamp: at, bytesReceived: bytes, frameWidth: 1920, frameHeight: 1080, framesPerSecond: 59.6, ...o }]]));
  assert.deepEqual(qualityView(snap(1000, 0), snap(3000, 1_500_000)), { res: '1080p', fps: '60', rate: '6.0 Mbps' });
  assert.deepEqual(qualityView(snap(1000, 0), snap(3000, 100_000)), { res: '1080p', fps: '60', rate: '400 kbps' });
  assert.deepEqual(qualityView(null, snap(1000, 0)), { res: '1080p', fps: '60' }, 'the first snapshot has no rate yet');
  assert.deepEqual(qualityView(snap(1000, 500), snap(3000, 100)), { res: '1080p', fps: '60' }, 'a counter that went backwards');
  assert.equal(qualityView(null, readQuality(new Map([['v', { type: 'inbound-rtp', kind: 'video' }]]))), null, 'Firefox without the counters');
  assert.equal(readQuality(new Map()), null);
});
