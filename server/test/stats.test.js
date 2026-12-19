import { test } from 'node:test';
import assert from 'node:assert/strict';
import { encoderLabel, statsLine, statsParts, freezeNote, upstreamLine, uploadEstimate, STATS_FRESH_MS } from '../public/stats.js';

test('encoder labels come from the suffix', () => {
  assert.equal(encoderLabel('av1_nvenc'), 'NVENC');
  assert.equal(encoderLabel('h264_amf'), 'AMF');
  assert.equal(encoderLabel('hevc_qsv'), 'Quick Sync');
  assert.equal(encoderLabel('libopenh264'), 'OpenH264 (CPU)');
  assert.equal(encoderLabel('h264_vaapi'), 'h264_vaapi', 'anything else as sent');
});

test('the line shows fresh samples while live only', () => {
  const s = { message: { type: 'stats', encoder: 'av1_nvenc', fps: 59.84, dropped: 3 }, at: 1000 };
  assert.equal(statsLine(s, true, 1000, undefined), 'NVENC · 59.8 fps · 3 dropped');
  assert.equal(statsLine(s, true, 1000 + STATS_FRESH_MS - 1), 'NVENC · 59.8 fps · 3 dropped');
  assert.equal(statsLine(s, true, 1000 + STATS_FRESH_MS), null, 'three samples missed');
  assert.equal(statsLine(s, false, 1000), null, 'not live');
  assert.equal(statsLine(null, true, 1000), null, 'no sample since the stream (re)started');
  assert.equal(statsLine({ ...s, message: { ...s.message, fps: 0 } }, true, 1000), 'NVENC · 0.0 fps · 3 dropped', '0 fps is a real sample');
});

test('the line adds the target, speed and upload when they came', () => {
  const m = { type: 'stats', encoder: 'av1_nvenc', fps: 84.24, dropped: 212, speed: 0.93, sentKbps: 12100, sendWait: 0.03 };
  assert.equal(statsLine({ message: m, at: 0 }, true, 0, 90), 'NVENC · 84.2/90 fps · 212 dropped · speed 0.93× · upload 12.1 Mbit/s, blocked 3%');
  const noUpload = { ...m, sentKbps: undefined, sendWait: undefined };
  assert.equal(statsLine({ message: noUpload, at: 0 }, true, 0, 90), 'NVENC · 84.2/90 fps · 212 dropped · speed 0.93×', 'no upload part without one');
  const old = { type: 'stats', encoder: 'av1_nvenc', fps: 60, dropped: 0 };
  assert.equal(statsLine({ message: old, at: 0 }, true, 0, undefined), 'NVENC · 60.0 fps · 0 dropped', 'an app 0.4.5, target unknown');
});

test('the line adds the GPU encoder use and what others use of it', () => {
  const m = { type: 'stats', encoder: 'av1_nvenc', fps: 84.24, dropped: 212, speed: 0.93, sentKbps: 12100, sendWait: 0.03, encoderUse: 92, encoderOthers: 35 };
  assert.equal(statsLine({ message: m, at: 0 }, true, 0, 90), 'NVENC · 84.2/90 fps · 212 dropped · speed 0.93× · upload 12.1 Mbit/s, blocked 3% · encoder 92% (others 35%)');
  assert.ok(statsLine({ message: { ...m, encoderOthers: undefined, encoderUse: 60 }, at: 0 }, true, 0, 90).endsWith(' · encoder 60%'));
  assert.ok(!statsLine({ message: { ...m, encoderUse: undefined, encoderOthers: undefined }, at: 0 }, true, 0, 90).includes('encoder 9'), 'an app without it');
});

test('Auto-lower holding the bitrate down: a yellow part after the upload, nothing when equal', () => {
  const m = { type: 'stats', encoder: 'av1_nvenc', fps: 90, dropped: 0, sentKbps: 6000, sendWait: 0.3, bitrateKbps: 6000, encoderUse: 50 };
  assert.equal(statsLine({ message: m, at: 0 }, true, 0, 90, 8000), 'NVENC · 90.0/90 fps · 0 dropped · upload 6.0 Mbit/s, blocked 30% · bitrate 6.0 of 8.0 Mbit/s (auto) · encoder 50%');
  const part = statsParts({ message: m, at: 0 }, true, 0, 90, 8000).find((p) => p.text.startsWith('bitrate'));
  assert.equal(part.level, 'warn');
  assert.ok(!statsLine({ message: { ...m, bitrateKbps: 8000 }, at: 0 }, true, 0, 90, 8000).includes('bitrate'), 'on the Ceiling');
  assert.ok(!statsLine({ message: { ...m, bitrateKbps: undefined }, at: 0 }, true, 0, 90, 8000).includes('bitrate'), 'an app without the field');
  assert.ok(!statsLine({ message: m, at: 0 }, true, 0, 90, undefined).includes('bitrate'), 'no config known');
});

test('the upload in use: the bitrate on air × 1.46 × the Viewers watching (issue #29)', () => {
  assert.equal(uploadEstimate(8000, 3), 'upload in use ~35.0 Mbit/s (3 viewers)');
  assert.equal(uploadEstimate(6000, 1), 'upload in use ~8.8 Mbit/s (1 viewer)');
  assert.equal(uploadEstimate(8000, 0), null, 'nobody watching');
  assert.equal(uploadEstimate(undefined, 2), null, 'no bitrate known');
  const m = { type: 'stats', encoder: 'av1_nvenc', fps: 90, dropped: 0, bitrateKbps: 6000 };
  assert.equal(statsLine({ message: m, at: 0 }, true, 0, 90, 8000, 2), 'NVENC · 90.0/90 fps · 0 dropped · bitrate 6.0 of 8.0 Mbit/s (auto) · upload in use ~17.5 Mbit/s (2 viewers)', 'while lowered, from the bitrate on air');
  assert.equal(statsLine({ message: { ...m, bitrateKbps: undefined }, at: 0 }, true, 0, 90, 8000, 2), 'NVENC · 90.0/90 fps · 0 dropped · upload in use ~23.4 Mbit/s (2 viewers)', 'an app without the field: the Ceiling');
  assert.equal(statsParts({ message: m, at: 0 }, true, 0, 90, 8000, 2).at(-1).level, null, 'no color of its own');
  assert.ok(!statsLine({ message: m, at: 0 }, true, 0, 90, 8000, 0).includes('upload in use'), 'nobody watching');
});

test('the freeze note', () => {
  assert.equal(freezeNote({ watching: true, freezes: 2, freezeMs: 1400 }), 'froze 2× (1.4 s) in the last minute');
  assert.equal(freezeNote({ watching: true, freezes: 0, freezeMs: 0 }), null);
  assert.equal(freezeNote({ watching: false, freezes: 2, freezeMs: 1400 }), null, 'only while watching');
  assert.equal(freezeNote({ watching: true }), null, 'Firefox: no counters');
});

test('levels: yellow and red by the spec limits, the text unchanged', () => {
  const at = (m, target = 90) => statsParts({ message: { type: 'stats', encoder: 'av1_nvenc', fps: 90, dropped: 0, ...m }, at: 0 }, true, 0, target);
  const level = (parts, start) => parts.find((p) => `${p.lead}${p.text}${p.tail}`.startsWith(start))?.level ?? null;
  assert.equal(level(at({ fps: 80.9 }), '80.9/90'), 'warn', 'below 90 %');
  assert.equal(level(at({ fps: 71.9 }), '71.9/90'), 'bad', 'below 80 %');
  assert.equal(level(at({ fps: 72 }), '72.0/90'), 'warn', '80 % is not below');
  assert.equal(level(at({ fps: 81 }), '81.0/90'), null, '90 % is not below');
  assert.equal(level(at({ fps: 50 }, null), '50.0'), null, 'no target: no judgement');
  assert.equal(level(at({ speed: 0.97 }), 'speed'), 'warn');
  assert.equal(level(at({ speed: 0.89 }), 'speed'), 'bad');
  assert.equal(level(at({ sentKbps: 9000, sendWait: 0.1 }), 'upload'), 'warn');
  assert.equal(level(at({ sentKbps: 9000, sendWait: 0.25 }), 'upload'), 'bad');
  assert.equal(level(at({ sentKbps: 9000, sendWait: 0.09 }), 'upload'), null);
  assert.equal(level(at({ encoderUse: 75, encoderOthers: 60 }), 'encoder'), 'warn', 'others has no color of its own');
  assert.equal(level(at({ encoderUse: 90 }), 'encoder'), 'bad');
  assert.equal(level(at({ dropped: 500 }), '500 dropped'), null, 'a run total: no color');
  const enc = at({ encoderUse: 92, encoderOthers: 35 }).at(-1);
  assert.deepEqual([enc.lead, enc.text, enc.tail, enc.level], ['', 'encoder 92%', ' (others 35%)', 'bad'], 'only the judged number is colored');
  const up = at({ sentKbps: 12100, sendWait: 0.3 }).find((p) => p.lead.startsWith('upload'));
  assert.deepEqual([up.lead, up.text, up.level], ['upload 12.1 Mbit/s, ', 'blocked 30%', 'bad'], 'the rate stays plain');
  assert.equal(level(at({ sentKbps: 9000, sendWait: 0.096 }), 'upload'), 'warn', 'judged as shown: blocked 10%');
  assert.equal(level(at({ encoderUse: 89.6 }), 'encoder'), 'bad', 'judged as shown: encoder 90%');
  assert.equal(level(at({ speed: 0.979 }), 'speed'), null, 'judged as shown: speed 0.98×');
  assert.equal(statsLine({ message: { type: 'stats', encoder: 'av1_nvenc', fps: 80, dropped: 0 }, at: 0 }, true, 0, 90), 'NVENC · 80.0/90 fps · 0 dropped', 'the line text is the same');
});

test('freeze notes name the cause and what helps (freeze-causes spec 5)', () => {
  const v = (cause, freezes = 14, freezeMs = 17100) => ({ watching: true, freezes, freezeMs, cause });
  assert.equal(freezeNote(v({ kind: 'pc', decodeMs: 74.1 })), "froze 14× (17.1 s): their PC can't keep up (decode 74 ms). 1080p or H.264 is lighter for it.");
  assert.equal(freezeNote(v({ kind: 'network', lost: 11 }, 3, 2000)), 'froze 3× (2.0 s): their network (11 packets lost). A lower bitrate may help.');
  assert.equal(freezeNote(v({ kind: 'network', lost: 1 }, 3, 2000)), 'froze 3× (2.0 s): their network (1 packet lost). A lower bitrate may help.');
  assert.equal(freezeNote(v(undefined, 3, 2000)), 'froze 3× (2.0 s) in the last minute');
  assert.equal(freezeNote(v({ kind: 'pc', decodeMs: 74.1 }), { kind: 'upload', blocked: 30 }), 'froze 14× (17.1 s) in the last minute', 'the host side to blame: no viewer cause');
  assert.equal(freezeNote(v({ kind: 'later', x: 1 }, 3, 2000)), 'froze 3× (2.0 s) in the last minute', 'a kind from a newer server');
  assert.equal(freezeNote(v({ kind: 'pc', decodeMs: 74.1 }), { kind: 'later' }), 'froze 14× (17.1 s) in the last minute', 'an upstream kind from a newer server still defers the cause');
});

test('the upstream line (freeze-causes spec 5)', () => {
  assert.equal(upstreamLine({ kind: 'upload', blocked: 30 }, true), 'Viewers froze: your upload (blocked 30%). Try a lower bitrate.');
  assert.equal(upstreamLine({ kind: 'encoder', fps: 22.8, target: 90 }, true), 'Viewers froze: your PC sent 22.8/90 fps. Try a lower fps or resolution.');
  assert.equal(upstreamLine(null, true), null);
  assert.equal(upstreamLine(undefined, true), null, 'an older live-control');
  assert.equal(upstreamLine({ kind: 'upload', blocked: 30 }, false), null, 'not live');
  assert.equal(upstreamLine({ kind: 'later' }, true), null, 'a kind from a newer server');
});
