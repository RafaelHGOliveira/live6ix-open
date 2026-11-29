import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  TABLE, MIN_KBPS, MAX_KBPS, effectiveCodec, autoBitrate, validateBitrate, nextBitrate, refillsBitrate, nextFromTable,
} from '../public/bitrate.js';

test('the table has the 36 combinations from the spec', () => {
  assert.equal(TABLE[1440][60].h264, 16000);
  assert.equal(TABLE[720][60].av1, 4000);
  assert.equal(TABLE[1080][30].h265, 7000);
  assert.equal(TABLE[1080][120].av1, 11500);
  for (const r of [1440, 1080, 720]) for (const f of [120, 90, 60, 30]) for (const c of ['av1', 'h265', 'h264']) {
    assert.ok(validateBitrate(TABLE[r][f][c]), `${r}/${f}/${c}`);
  }
});

test('auto chooses AV1, then H.265, then H.264', () => {
  assert.equal(effectiveCodec('auto', ['av1', 'h265', 'h264']), 'av1');
  assert.equal(effectiveCodec('auto', ['h265', 'h264']), 'h265');
  assert.equal(effectiveCodec('auto', ['h264']), 'h264');
  assert.equal(effectiveCodec('auto', []), 'h264');
  assert.equal(effectiveCodec('h265', ['h265', 'h264']), 'h265');
});

test('automatic bitrate follows the table', () => {
  assert.equal(autoBitrate('h264', 1080, 60), 10000);
});

test('manual bitrate limits', () => {
  assert.equal(validateBitrate(MIN_KBPS), true);
  assert.equal(validateBitrate(MAX_KBPS), true);
  assert.equal(validateBitrate(999), false);
  assert.equal(validateBitrate(20001), false);
  assert.equal(validateBitrate(4500.5), false);
  assert.equal(validateBitrate('4000'), false);
});

const base = { codec: 'auto', resolution: 1080, fps: 60 };
const approved = ['av1', 'h264'];

test('manual is kept as long as codec, resolution, and fps don\'t change', () => {
  assert.equal(nextBitrate(base, { ...base }, 7300, approved), 7300);
});

test('changing resolution, fps, or codec goes back to automatic', () => {
  assert.equal(nextBitrate(base, { ...base, resolution: 720 }, 7300, approved), 4000);
  assert.equal(nextBitrate(base, { ...base, fps: 30 }, 7300, approved), 6500);
  assert.equal(nextBitrate(base, { ...base, codec: 'h264' }, 7300, approved), 10000);
});

test('changing auto to the same effective codec doesn\'t affect the manual', () => {
  assert.equal(nextBitrate(base, { ...base, codec: 'av1' }, 7300, approved), 7300);
});

test('refillsBitrate: a change of effective codec, resolution or fps', () => {
  assert.equal(refillsBitrate(base, { ...base }, approved), false);
  assert.equal(refillsBitrate(base, { ...base, codec: 'av1' }, approved), false, 'auto already is AV1');
  assert.equal(refillsBitrate(base, { ...base, codec: 'h264' }, approved), true);
  assert.equal(refillsBitrate(base, { ...base, fps: 30 }, approved), true);
});

test('nextFromTable: typed is the broadcaster\'s, even on a table value; a refill is the table\'s', () => {
  const fromTable = { ...base, bitrateFromTable: true };
  const typed = { ...base, bitrateFromTable: false };
  assert.equal(nextFromTable(fromTable, { ...base }, true, approved), false, 'typed 6, AV1 1080p60\'s own value');
  assert.equal(nextFromTable(typed, { ...base, resolution: 720 }, false, approved), true, 'resolution refilled it');
  assert.equal(nextFromTable(typed, { ...base, microphone: true }, false, approved), false, 'other fields keep it');
  assert.equal(nextFromTable(fromTable, { ...base, microphone: true }, false, approved), true);
  assert.equal(nextFromTable({ ...base }, { ...base }, false, approved), false, 'a config from before the field is typed');
});
test('nextBitrate: a bitrate from the table follows the table on any change, even when the audience moved auto', () => {
  const filled = { ...base, bitrateFromTable: true }; // 6000, filled while auto was AV1
  assert.equal(nextBitrate(filled, { ...base, codec: 'h264' }, 6000, ['h264']), 10000, 'an H.264 viewer joined, then H.264 by hand');
  assert.equal(nextBitrate(filled, { ...base, microphone: true }, 6000, ['h264']), 10000, 'auto is H.264 now');
  assert.equal(nextBitrate({ ...base, bitrateFromTable: false }, { ...base, codec: 'h264' }, 6000, ['h264']), 6000, 'typed stays');
});
