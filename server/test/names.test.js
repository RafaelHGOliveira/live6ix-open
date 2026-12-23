import { test } from 'node:test';
import assert from 'node:assert/strict';
import { MAX_NAME, DEFAULT_NAME, cleanName, viewerName, blankName, clientLabel } from '../public/names.js';
import { fixture } from './helpers.js';

test('limits', () => {
  assert.equal(MAX_NAME, 40);
  assert.equal(DEFAULT_NAME, 'Viewer');
});

test('cleanName: control and format characters become spaces, then trim', () => {
  assert.equal(cleanName('Dalua'), 'Dalua');
  assert.equal(cleanName('Conceição'), 'Conceição', 'accents kept');
  assert.equal(cleanName('  Ana  '), 'Ana');
  assert.equal(cleanName('a\nb\tc'), 'a b c');
  assert.equal(cleanName('evil‮exe.txt'), 'evil exe.txt', 'right-to-left override (Cf)');
  assert.equal(cleanName('zero​width'), 'zero width', 'zero-width space (Cf)');
  assert.equal(cleanName('<img src=x onerror=alert(1)>'), '<img src=x onerror=alert(1)>', 'HTML is the page\'s job: kept as text');
});

test('cleanName: line and paragraph separators and blank-looking letters become spaces', () => {
  assert.equal(cleanName('A Everyone decodes AV1'), 'A Everyone decodes AV1', 'line separator (Zl)');
  assert.equal(cleanName('A B'), 'A B', 'paragraph separator (Zp)');
  assert.equal(cleanName('A B'), 'A B', 'no-break space (Zs)');
  assert.equal(cleanName('ㅤㅤ'), 'Viewer', 'Hangul filler');
  assert.equal(cleanName('⠀'), 'Viewer', 'blank Braille');
});

test('cleanName: the cases the App\'s own rule reads too (app-core/src/room/rules.rs clean_name)', () => {
  const { cases, spaces } = fixture('name-cases');
  for (const { typed, name } of cases) assert.equal(cleanName(typed), name);
  for (const c of spaces) {
    const code = `U+${c.codePointAt(0).toString(16)}`;
    assert.equal(cleanName(`a${c}b`), 'a b', code);
    assert.equal(cleanName(c), 'Viewer', code);
  }
});

test('viewerName: cleaned like the server, label when blank, cut to MAX_NAME', () => {
  assert.equal(viewerName('  Ana ', 'Firefox on Windows'), 'Ana');
  assert.equal(viewerName('​​', 'Firefox on Windows'), 'Firefox on Windows', 'zero-width only: the label, not Viewer');
  assert.equal(viewerName(null, 'Browser'), 'Browser');
  assert.equal(viewerName('x'.repeat(60), 'Browser'), 'x'.repeat(MAX_NAME));
  const emoji = `${'x'.repeat(MAX_NAME - 1)}\u{1F600}`; // the pair would straddle the limit
  assert.equal(viewerName(emoji, 'Browser'), 'x'.repeat(MAX_NAME - 1));
});

test('blankName: what would fall back to the label can\'t open Watch', () => {
  assert.equal(blankName('Ana'), false);
  assert.equal(blankName(''), true);
  assert.equal(blankName(null), true);
  assert.equal(blankName('   '), true);
  assert.equal(blankName('​​'), true, 'zero-width only');
  assert.equal(blankName('ㅤ'), true, 'Hangul filler');
});

test('cleanName: missing, blank or not a string becomes Viewer', () => {
  assert.equal(cleanName(undefined), 'Viewer');
  assert.equal(cleanName(''), 'Viewer');
  assert.equal(cleanName(' ​\n '), 'Viewer');
  assert.equal(cleanName(42), 'Viewer');
});

const UA = {
  chromeWindows: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36',
  edgeWindows: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36 Edg/141.0.0.0',
  firefoxWindows: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:143.0) Gecko/20100101 Firefox/143.0',
  safariMac: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15',
  chromeMac: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36',
  safariIphone: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.6 Mobile/15E148 Safari/604.1',
  chromeIphone: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/141.0.7390.41 Mobile/15E148 Safari/604.1',
  firefoxIphone: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) FxiOS/143.0 Mobile/15E148 Safari/605.1.15',
  chromeAndroid: 'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Mobile Safari/537.36',
};

test('clientLabel names browser and system from real user agents', () => {
  assert.equal(clientLabel(UA.chromeWindows), 'Chrome on Windows');
  assert.equal(clientLabel(UA.edgeWindows), 'Edge on Windows');
  assert.equal(clientLabel(UA.firefoxWindows), 'Firefox on Windows');
  assert.equal(clientLabel(UA.safariMac), 'Safari on macOS');
  assert.equal(clientLabel(UA.chromeMac), 'Chrome on macOS');
  assert.equal(clientLabel(UA.safariIphone), 'Safari on iPhone');
  assert.equal(clientLabel(UA.chromeIphone), 'Chrome on iPhone');
  assert.equal(clientLabel(UA.firefoxIphone), 'Firefox on iPhone');
  assert.equal(clientLabel(UA.chromeAndroid), 'Chrome on Android');
});

test('clientLabel: unknown is Browser, and every label fits the name limit', () => {
  assert.equal(clientLabel('curl/8.7.1'), 'Browser');
  assert.equal(clientLabel(''), 'Browser');
  assert.equal(clientLabel(undefined), 'Browser');
  for (const ua of Object.values(UA)) assert.ok(clientLabel(ua).length <= MAX_NAME);
});
