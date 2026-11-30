// The viewer's playback report (spec 2026-10-11-live-diagnostics 4.2): two getStats snapshots of
// one WHEP connection, two seconds apart, become one `playback` message, the App's Auto-lower
// signal (issue #29). Pure, for test/playback.test.js; page.js takes the snapshots and sends the reports.

export const PLAYBACK_EVERY_MS = 2000;
// `tooSlow` judges windows of at least this long (the snapshots' own timestamps), as before the
// reports came every 2 s: a short burst of drops is no reason to change the room's codec.
export const SLOW_WINDOW_MS = 10_000;

const num = (v) => (typeof v === 'number' && Number.isFinite(v) ? v : undefined);

// report: an RTCStatsReport (any Map of stats objects). The video receiver's counters and the
// selected candidate pair's round trip; what the browser doesn't give stays undefined.
export function readStats(report) {
  let video = null;
  let selected = null;
  const pairs = new Map();
  for (const s of report.values()) {
    if (s.type === 'inbound-rtp' && s.kind === 'video') video = s;
    else if (s.type === 'transport' && s.selectedCandidatePairId) selected = s.selectedCandidatePairId;
    else if (s.type === 'candidate-pair') pairs.set(s.id, s);
  }
  const pair = (selected && pairs.get(selected)) ?? [...pairs.values()].find((p) => p.nominated && p.state === 'succeeded');
  return {
    at: num(video?.timestamp),
    fps: num(video?.framesPerSecond),
    freezes: num(video?.freezeCount),
    freezeSec: num(video?.totalFreezesDuration),
    lost: num(video?.packetsLost),
    packets: num(video?.packetsReceived),
    jitter: num(video?.jitter),
    rtt: num(pair?.currentRoundTripTime),
    received: num(video?.framesReceived),
    dropped: num(video?.framesDropped),
    decoded: num(video?.framesDecoded),
    decodeSec: num(video?.totalDecodeTime),
    bufferSec: num(video?.jitterBufferDelay),
    emitted: num(video?.jitterBufferEmittedCount),
    bufferTargetSec: num(video?.jitterBufferTargetDelay),
    bufferMinSec: num(video?.jitterBufferMinimumDelay),
  };
}

// What the viewer sees under the picture: the video receiver's size, rate and byte counter.
export const QUALITY_EVERY_MS = 2000;
export function readQuality(report) {
  for (const s of report.values()) {
    if (s.type === 'inbound-rtp' && s.kind === 'video') {
      return { at: num(s.timestamp), bytes: num(s.bytesReceived), w: num(s.frameWidth), h: num(s.frameHeight), fps: num(s.framesPerSecond) };
    }
  }
  return null;
}

// prev, cur: two readQuality snapshots of one connection. Whatever the browser doesn't give is left out.
export function qualityView(prev, cur) {
  if (!cur) return null;
  const v = {};
  if (cur.h) v.res = `${cur.h}p`;
  if (cur.fps) v.fps = String(Math.round(cur.fps));
  const sec = prev && cur.at > prev.at ? (cur.at - prev.at) / 1000 : 0;
  if (sec && cur.bytes >= prev.bytes) {
    const kbps = ((cur.bytes - prev.bytes) * 8) / sec / 1000;
    v.rate = kbps >= 1000 ? `${(kbps / 1000).toFixed(1)} Mbps` : `${Math.round(kbps)} kbps`;
  }
  return Object.keys(v).length ? v : null;
}

// A counter that went backwards belongs to another receiver: no delta.
const delta = (a, b) => (a === undefined || b === undefined || b < a ? undefined : b - a);
const cap = (v, max) => (v === undefined ? undefined : Math.min(v, max));
const ms = (sec) => (sec === undefined ? undefined : Math.round(sec * 1000));
// A mean per frame over the interval, in ms: none without a frame in it.
const perFrame = (secs, frames) => (secs === undefined || !frames ? undefined : Math.round((secs / frames) * 10_000) / 10);

// prev: this connection's last snapshot, null for its first (which only anchors).
export function playbackReport(prev, cur) {
  if (!prev) return null;
  const m = {
    type: 'playback',
    fps: cap(cur.fps, 1000),
    freezes: cap(delta(prev.freezes, cur.freezes), 10_000),
    freezeMs: cap(ms(delta(prev.freezeSec, cur.freezeSec)), 600_000),
    lost: cap(delta(prev.lost, cur.lost), 10_000_000),
    packets: cap(delta(prev.packets, cur.packets), 10_000_000),
    jitterMs: cap(ms(cur.jitter), 100_000),
    rttMs: cap(ms(cur.rtt), 100_000),
    dropped: cap(delta(prev.dropped, cur.dropped), 100_000),
    frames: cap(delta(prev.received, cur.received), 100_000),
    decodeMs: cap(perFrame(delta(prev.decodeSec, cur.decodeSec), delta(prev.decoded, cur.decoded)), 10_000),
    bufferMs: cap(perFrame(delta(prev.bufferSec, cur.bufferSec), delta(prev.emitted, cur.emitted)), 100_000),
    // Chrome's own target and minimum for the same buffer, per emitted frame over the same interval.
    bufferTargetMs: cap(perFrame(delta(prev.bufferTargetSec, cur.bufferTargetSec), delta(prev.emitted, cur.emitted)), 100_000),
    bufferMinMs: cap(perFrame(delta(prev.bufferMinSec, cur.bufferMinSec), delta(prev.emitted, cur.emitted)), 100_000),
  };
  for (const k of Object.keys(m)) if (m[k] === undefined) delete m[k];
  return m;
}

// Whether this machine can't keep up with the codec (spec 2026-10-08-auto-codec-by-audience 5): over
// the window between two snapshots a frame took longer to decode than frames arrive apart, and the
// browser dropped 5 % or more of what arrived. Both, so a stall upstream (drops, fast decoder) or a
// slow decoder that still keeps up says nothing. The window is the stats' own timestamps (ms): a
// background tab's timer can fire a minute apart instead of 10 s.
export function tooSlow(prev, cur) {
  const ms = delta(prev.at, cur.at);
  const received = delta(prev.received, cur.received);
  const decoded = delta(prev.decoded, cur.decoded);
  const decodeSec = delta(prev.decodeSec, cur.decodeSec);
  const dropped = delta(prev.dropped, cur.dropped);
  if (!ms || !received || !decoded || decodeSec === undefined || dropped === undefined) return false;
  return decodeSec / decoded > ms / 1000 / received && dropped >= received * 0.05;
}
