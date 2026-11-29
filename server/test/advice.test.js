import { test } from 'node:test';
import assert from 'node:assert/strict';
import { adviceLines, codecLabel, allowedCodecs } from '../public/advice.js';
import { CODECS, CODEC_NAMES } from '../public/codecs.js';

const text = (line) => line.map((p) => (typeof p === 'string' ? p : p.name)).join('');
const texts = (...a) => adviceLines(...a).map(text);
const advice = (extra) => ({ cannotDecode: [], failed: [], bestCommon: null, blocked: [], ...extra });

test('every codec has a name', () => {
  for (const c of CODECS) assert.ok(CODEC_NAMES[c]);
});

test('nothing to say', () => {
  assert.deepEqual(adviceLines(null, 'h264', true), []);
  assert.deepEqual(adviceLines(advice({}), null, false), [], 'no codec yet (no inventory)');
  assert.deepEqual(texts(advice({ bestCommon: 'av1' }), 'av1', true), [], 'already on the best');
});

test('a better codec works for everyone', () => {
  assert.deepEqual(texts(advice({ bestCommon: 'av1' }), 'h264', true), ['Everyone decodes AV1, more efficient than H.264.']);
});

test('held back by: names as separate parts', () => {
  const lines = adviceLines(advice({ bestCommon: 'h264', blocked: [{ codec: 'av1', names: ['Dalua', 'Firefox on Windows'] }] }), 'h264', true);
  assert.deepEqual(lines, [['AV1 held back by: ', { name: 'Dalua' }, ', ', { name: 'Firefox on Windows' }, '.']]);
});

test('streaming: the current codec\'s blocked entry is skipped, cannotDecode names them', () => {
  const a = advice({ cannotDecode: ['Dalua'], bestCommon: 'h265', blocked: [{ codec: 'av1', names: ['Dalua'] }] });
  assert.deepEqual(texts(a, 'av1', true), ['Dalua cannot decode AV1. H.265 works for everyone.']);
});

test('before Start: the current codec\'s blocked entry warns who won\'t watch', () => {
  const a = advice({ bestCommon: 'h264', blocked: [{ codec: 'av1', names: ['Dalua'] }] });
  assert.deepEqual(texts(a, 'av1', false), ['Dalua won\'t be able to watch in AV1. H.264 works for everyone.']);
});

test('no common codec never claims H.264 works for everyone', () => {
  const a = advice({ cannotDecode: ['X'], blocked: [{ codec: 'av1', names: ['X'] }, { codec: 'h265', names: ['X'] }, { codec: 'h264', names: ['X'] }] });
  const lines = texts(a, 'h264', true);
  assert.ok(lines.includes('X cannot decode H.264. No codec works for everyone.'));
  assert.ok(!lines.some((l) => l.includes('H.264 works')));
});

test('failed viewers', () => {
  assert.deepEqual(texts(advice({ failed: ['Pedro'], bestCommon: 'h264' }), 'h264', true), ['Pedro couldn\'t connect.']);
});

test('a name that looks like HTML or a sentence stays a name part', () => {
  const lines = adviceLines(advice({ failed: ['<img src=x onerror=alert(1)>', 'Everyone decodes AV1.'], bestCommon: 'h264' }), 'h264', true);
  assert.deepEqual(lines[0].filter((p) => typeof p !== 'string'), [{ name: '<img src=x onerror=alert(1)>' }, { name: 'Everyone decodes AV1.' }]);
});

test('codecLabel: the select option says how many viewers lose a codec', () => {
  const a = advice({ bestCommon: 'h264', blocked: [{ codec: 'av1', names: ['Dalua', 'Ana'] }, { codec: 'h265', names: ['Dalua'] }] });
  assert.equal(codecLabel('AV1', a, 'av1'), 'AV1 (2 can\'t watch)');
  assert.equal(codecLabel('H.265', a, 'h265'), 'H.265 (1 can\'t watch)');
  assert.equal(codecLabel('H.264', a, 'h264'), 'H.264', 'not in blocked: nobody loses it');
  assert.equal(codecLabel('Auto (AV1)', a, 'av1'), 'Auto (AV1) (2 can\'t watch)', 'Auto follows the codec it resolves to');
  assert.equal(codecLabel('AV1', null, 'av1'), 'AV1', 'no count yet');
});

test('before Start: a codec worse than the best common one still warns who loses it', () => {
  const a = advice({ bestCommon: 'av1', blocked: [{ codec: 'h265', names: ['Firefox on Windows'] }] });
  assert.deepEqual(texts(a, 'h265', false), [
    'Everyone decodes AV1, more efficient than H.265.',
    'Firefox on Windows won\'t be able to watch in H.265. AV1 works for everyone.',
  ]);
});

test('held back by lists only codecs better than the best common one', () => {
  const a = advice({ bestCommon: 'av1', blocked: [{ codec: 'h265', names: ['Firefox on Windows'] }] });
  assert.deepEqual(texts(a, 'av1', true), [], 'H.265 is not better than AV1: nothing is held back');
});

test('not streaming: a count from before Stop or a restart doesn\'t name the old codec\'s viewers', () => {
  const a = advice({ cannotDecode: ['Dalua'], failed: ['Pedro'], bestCommon: 'h264', blocked: [{ codec: 'av1', names: ['Dalua'] }] });
  assert.deepEqual(texts(a, 'h264', false), ['AV1 held back by: Dalua.'], 'form now on H.264: no cannotDecode or failed line');
  assert.deepEqual(texts(a, 'av1', false), ['Dalua won\'t be able to watch in AV1. H.264 works for everyone.'], 'named once, not twice');
});

test('held back never lists a codec worse than the current one', () => {
  const a = advice({ bestCommon: 'h264', blocked: [{ codec: 'h265', names: ['Firefox on Windows'] }] });
  assert.deepEqual(texts(a, 'av1', false), [], 'host picked AV1 by hand: H.265 holds nothing back');
  const none = advice({ blocked: ['av1', 'h265', 'h264'].map((codec) => ({ codec, names: ['X'] })) });
  assert.deepEqual(texts(none, 'av1', true), [], 'no common codec, on AV1: H.265 and H.264 are not held back');
});

test('Direct: unreachable viewers are told to switch to Server; Server mode keeps one sentence for both', () => {
  const a = advice({ failed: ['Bia'], unreachable: ['Ana'], bestCommon: 'h264' });
  assert.deepEqual(texts(a, 'h264', true, null, 'direct'), ['Bia couldn\'t connect.', 'Ana couldn\'t connect directly. Switch to Server so they can watch.']);
  assert.deepEqual(texts(a, 'h264', true), ['Bia, Ana couldn\'t connect.']);
  assert.deepEqual(texts(a, 'h264', false, null, 'direct'), [], 'only while streaming');
});

test('auto: what it picks from leaves out what some viewer lacks', () => {
  assert.deepEqual(allowedCodecs(['av1', 'h264'], null), ['av1', 'h264'], 'no count yet');
  assert.deepEqual(allowedCodecs(['av1', 'h265', 'h264'], advice({ blocked: [{ codec: 'av1', names: ['Dalua'] }] })), ['h265', 'h264']);
});

test('auto on air below what everyone decodes: it switches back by itself', () => {
  const a = advice({ bestCommon: 'av1' });
  assert.deepEqual(texts(a, 'h264', true, 'av1'), ['Everyone decodes AV1 again: Auto switches back within a minute.']);
  assert.deepEqual(texts(a, 'h264', true, null), ['Everyone decodes AV1, more efficient than H.264.'], 'chosen by hand');
  const h265 = advice({ bestCommon: 'h265', blocked: [{ codec: 'av1', names: ['Dalua'] }] });
  assert.deepEqual(texts(h265, 'h264', true, 'h265')[0], 'Everyone decodes H.265 again: Auto switches back within a minute.', 'auto goes up to H.265');
});
