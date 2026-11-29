import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  MAX_CHAT, CHAT_HISTORY, CHAT_KEEP, CHAT_BURST, CHAT_WINDOW_MS, CHAT_PAGE_WINDOW_MS, CHAT_TONE_GAP_MS, TOAST_MS, TOASTS, NAME_COLORS,
  cleanChat, rateLimiter, unreadLabel, titleWith, nameColor,
} from '../public/chat.js';

test('limits', () => {
  assert.deepEqual([MAX_CHAT, CHAT_HISTORY, CHAT_KEEP, CHAT_BURST, CHAT_WINDOW_MS, CHAT_PAGE_WINDOW_MS, CHAT_TONE_GAP_MS, TOAST_MS, TOASTS, NAME_COLORS],
    [300, 100, 200, 5, 5000, 6000, 3000, 5000, 3, 8]);
  assert.ok(CHAT_PAGE_WINDOW_MS > CHAT_WINDOW_MS, 'the page is stricter than the server (network delay)');
});

test('cleanChat: one line, control and format characters become spaces, trimmed; blank is empty', () => {
  assert.equal(cleanChat('que jogada'), 'que jogada');
  assert.equal(cleanChat('  oi\nvc\tviu  '), 'oi vc viu');
  assert.equal(cleanChat('a\u202Eb'), 'a b', 'right-to-left override (Cf)');
  assert.equal(cleanChat('a\u2067b\u2069c'), 'a b c', 'bidi isolates (Cf)');
  assert.equal(cleanChat('a\u2028b'), 'a b', 'line separator (Zl)');
  assert.equal(cleanChat('\u200B\u3164 '), '', 'zero-width space and Hangul filler only');
  assert.equal(cleanChat('<b>x</b>'), '<b>x</b>', 'HTML stays text: the page renders with textContent');
  assert.equal(cleanChat('Conceição 🎮'), 'Conceição 🎮');
  assert.equal(cleanChat(42), '');
  assert.equal(cleanChat(undefined), '');
});

test('cleanChat: emoji sequences stay whole; joiners, tags and marks alone are blank', () => {
  const family = '\u{1F468}\u200D\u{1F469}\u200D\u{1F467}'; // ZWJ sequence
  const rainbow = '\u{1F3F3}\uFE0F\u200D\u{1F308}'; // variation selector + ZWJ
  const scotland = '\u{1F3F4}\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}'; // tag characters
  for (const e of [family, rainbow, scotland]) assert.equal(cleanChat(`gg ${e}`), `gg ${e}`, JSON.stringify(e));
  assert.equal(cleanChat('e\u0301'), 'e\u0301', 'a combining mark on a letter stays');
  assert.equal(cleanChat('\u200D\u200C\uFE0F\u0301 \u{E0067}'), '', 'nothing visible left');
});

test('rateLimiter: 5 in any 5 s, sliding; a refused send is not counted', () => {
  const r = rateLimiter();
  for (let i = 0; i < 5; i++) assert.ok(r.allow(1000 + i * 100), `send ${i + 1}`);
  assert.equal(r.allow(1500), false, 'the sixth inside the window');
  assert.equal(r.freeAt(), 6000, 'the first send leaves the window at 1000 + 5000');
  assert.equal(r.allow(5999), false);
  assert.ok(r.allow(6000), 'the first one left');
  assert.equal(r.allow(6050), false, 'the second (1100) is still in');
  assert.ok(r.allow(6100));
  assert.equal(rateLimiter(2, 100).allow(0), true, 'burst and window are parameters');
});

test('unreadLabel and titleWith', () => {
  assert.deepEqual([0, 1, 9, 10, 250].map(unreadLabel), ['', '1', '9', '9+', '9+']);
  assert.equal(titleWith(0, 'Live6ix'), 'Live6ix');
  assert.equal(titleWith(3, 'Live6ix'), '(3) Live6ix');
  assert.equal(titleWith(12, 'Live6ix'), '(9+) Live6ix');
});

test('nameColor: the same name always gets the same color, inside the palette, spread over it', () => {
  assert.equal(nameColor('Dalua'), nameColor('Dalua'));
  const colors = ['Ana', 'Bia', 'Dalua', 'Rafael', 'tavinho', 'Viewer', 'Conceição', '🎮'].map(nameColor);
  for (const c of colors) assert.ok(Number.isInteger(c) && c >= 0 && c < NAME_COLORS, String(c));
  assert.ok(new Set(colors).size >= 4, `spread: ${colors}`);
});
