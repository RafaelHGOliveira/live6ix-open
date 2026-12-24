import { test } from 'node:test';
import assert from 'node:assert/strict';
import { rememberedSound, chosenSound } from '../public/player-sound.js';

const s = (muted, volume) => ({ muted, volume });

test('rememberedSound: what was stored, or full volume when it makes no sense', () => {
  assert.deepEqual(rememberedSound(JSON.stringify(s(true, 0.3))), s(true, 0.3));
  for (const text of [null, '', 'x', 'null', '3', '{}', '{"muted":true}', '{"muted":"yes","volume":0.5}', '{"muted":false,"volume":0}', '{"muted":false,"volume":7}', '{"muted":false,"volume":null}']) {
    assert.deepEqual(rememberedSound(text), s(false, 1), String(text));
  }
});

test('chosenSound: the viewer\'s mute, unmute and volume', () => {
  assert.deepEqual(chosenSound(s(false, 1), s(false, 1), s(true, 1)), s(true, 1));
  assert.deepEqual(chosenSound(s(true, 0.4), s(true, 0.4), s(false, 0.4)), s(false, 0.4));
  assert.deepEqual(chosenSound(s(false, 1), s(false, 1), s(false, 0.4)), s(false, 0.4));
  assert.deepEqual(chosenSound(s(true, 1), s(true, 1), s(false, 0.4)), s(false, 0.4), 'a slider that unmutes');
});

test('chosenSound: what the page set itself is no choice', () => {
  assert.equal(chosenSound(s(false, 0.4), s(true, 0.4), s(true, 0.4)), null, 'muted by the page');
  assert.equal(chosenSound(s(false, 0.4), s(true, 0.4), s(false, 0.4)), null, 'the sound turned back on');
});

test('chosenSound: a picture the page muted still takes a new volume, without its mute', () => {
  assert.deepEqual(chosenSound(s(false, 0.4), s(true, 0.4), s(true, 0.7)), s(false, 0.7));
});

test('chosenSound: the slider at zero is a mute that keeps the volume, and leaving zero undoes it', () => {
  const down = chosenSound(s(false, 0.4), s(false, 0.4), s(false, 0));
  assert.deepEqual(down, s(true, 0.4));
  assert.deepEqual(chosenSound(down, s(false, 0), s(false, 0.2)), s(false, 0.2));
});
