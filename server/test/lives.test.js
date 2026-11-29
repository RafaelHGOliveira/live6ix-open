import { test } from 'node:test';
import assert from 'node:assert/strict';
import { SIDE, COLS, ROWS, tabRow, nextLive, chatSeen, chatState, sideLayout, clampSplit, splitAt } from '../public/lives.js';

test('sideLayout: the saved choice wins; otherwise a landscape window gets columns and a portrait one rows', () => {
  assert.equal(sideLayout(ROWS, false), ROWS);
  assert.equal(sideLayout(COLS, true), COLS);
  assert.equal(sideLayout(null, false), COLS);
  assert.equal(sideLayout(null, true), ROWS);
  assert.equal(sideLayout('junk', true), ROWS);
});

test('clampSplit: between 20% and 80%, half for anything that is not a number', () => {
  assert.equal(clampSplit(0.6), 0.6);
  assert.equal(clampSplit(0.05), 0.2);
  assert.equal(clampSplit(0.95), 0.8);
  assert.equal(clampSplit(NaN), 0.5);
  assert.equal(clampSplit(Number('x')), 0.5);
});

test('splitAt: the pointer over the stages, the splitter\'s own width taken out', () => {
  assert.equal(splitAt(506, 0, 1012, 12), 0.5); // the splitter's middle at the box's middle
  assert.equal(splitAt(100 + 6 + 400, 100, 1012, 12), 0.4);
  assert.equal(splitAt(0, 100, 1012, 12), 0.2);
  assert.equal(splitAt(5000, 100, 1012, 12), 0.8);
});

test('tabRow: no tabs for 0 or 1 live', () => {
  assert.deepEqual(tabRow([], 'a'), []);
  assert.deepEqual(tabRow([{ id: 'a', name: 'Rafael' }], 'a'), []);
});

test('tabRow: one tab per live, then Side by side last, with the open flag', () => {
  const lives = [{ id: 'a', name: 'Rafael' }, { id: 'b', name: 'Ana' }];
  assert.deepEqual(tabRow(lives, 'b'), [
    { id: 'a', name: 'Rafael', open: false },
    { id: 'b', name: 'Ana', open: true },
    { id: SIDE, name: 'Side by side', open: false },
  ]);
  assert.equal(tabRow(lives, SIDE).at(-1).open, true);
  assert.equal(SIDE, 'side');
});

test('tabRow: a repeated name gets a number', () => {
  const lives = [{ id: 'a', name: 'Rafael' }, { id: 'b', name: 'Rafael' }, { id: 'c', name: 'Rafael' }];
  assert.deepEqual(tabRow(lives, 'a').slice(0, 3).map((t) => t.name), ['Rafael', 'Rafael 2', 'Rafael 3']);
});

test('nextLive: the oldest one that is not the ended one', () => {
  const lives = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
  assert.equal(nextLive(lives, 'a'), 'b');
  assert.equal(nextLive(lives, 'c'), 'a');
  assert.equal(nextLive([{ id: 'a' }], 'a'), null);
  assert.equal(nextLive([], 'a'), null);
});

test('chatSeen: fresh once; reset clears and marks the history', () => {
  const s = chatSeen();
  assert.equal(s.fresh({ id: 1 }), true);
  assert.equal(s.fresh({ id: 1 }), false);
  s.reset([{ id: 5 }, { id: 6 }]);
  assert.equal(s.fresh({ id: 1 }), true, 'cleared');
  assert.equal(s.fresh({ id: 5 }), false, 'history marked');
  assert.equal(s.fresh({ id: 7 }), true);
});

test('chatState: open while any socket is open; final only when every one is final', () => {
  assert.deepEqual(chatState([{ open: false, final: true }, { open: true, final: false }]), { online: true, final: false });
  assert.deepEqual(chatState([{ open: false, final: true }, { open: false, final: false }]), { online: false, final: false });
  assert.deepEqual(chatState([{ open: false, final: true }, { open: false, final: true }]), { online: false, final: true });
  assert.deepEqual(chatState([]), { online: false, final: false });
});
