import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  MAX_EXCLUSIONS, sourceValue, parseSource, sourceAvailable, exclusionRows, bitrateField, parseBitrate,
  formConfig, startBlocker, sameConfig, advancedFromFields, advancedFields, ADVANCED_DEFAULTS, appSound, listedExclusions, replayEstimate, canSaveReplay, bothOff, lockedBox, lowerBitrateBlock, BOTH_OFF, validHotkey, hotkeyFromEvent, hotkeyLabel,
  micDeviceOptions, micDeviceView, micDeviceField,
} from '../public/form.js';
import { validateBitrate, MIN_KBPS, MAX_KBPS } from '../public/bitrate.js';
import { readFileSync } from 'node:fs';
import { fixture } from './helpers.js';

const inventory = fixture('inventory');
const config = fixture('configure').config; // window 0x000A12F4, the one in inventory.json

test('source round-trips through the select value', () => {
  for (const source of [{ type: 'monitor', index: 0 }, { type: 'monitor', index: 15 }, { type: 'window', id: '0x000A12F4' }, { type: 'game', id: 'lol' }]) {
    assert.deepEqual(parseSource(sourceValue(source)), source);
  }
  assert.equal(parseSource(''), null, 'the "pick a source" placeholder');
  assert.equal(parseSource('monitor:x'), null);
  assert.equal(parseSource('window:'), null);
  assert.equal(parseSource('game:'), null);
});

test('source availability against the inventory', () => {
  assert.equal(sourceAvailable({ type: 'monitor', index: 0 }, inventory), true);
  assert.equal(sourceAvailable({ type: 'monitor', index: 1 }, inventory), false);
  assert.equal(sourceAvailable({ type: 'window', id: '0x000A12F4' }, inventory), true);
  assert.equal(sourceAvailable({ type: 'window', id: '0x00000001' }, inventory), false);
  assert.equal(sourceAvailable({ type: 'monitor', index: 0 }, null), false);
  assert.equal(sourceAvailable({ type: 'game', id: 'lol' }, inventory), true);
  assert.equal(sourceAvailable({ type: 'game', id: 'other' }, inventory), false);
  const { games, ...older } = inventory;
  assert.equal(sourceAvailable({ type: 'game', id: 'lol' }, older), false, 'an older app lists no games');
});

test('saved exclusions of apps not running are kept, checked and marked', () => {
  const rows = exclusionRows(inventory.apps, ['spotify.exe', 'Steam.exe', 'steam.exe']);
  assert.deepEqual(rows, [
    { exe: 'Spotify.exe', name: 'Spotify', checked: true, running: true },
    { exe: 'Discord.exe', name: 'Discord', checked: false, running: true },
    { exe: 'Steam.exe', name: 'Steam', checked: true, running: false },
  ]);
  // What readForm collects from checked boxes keeps the absent app.
  const checked = rows.filter((r) => r.checked).map((r) => r.exe);
  assert.deepEqual(formConfig({ ...fields(), exclusions: checked }, config).exclusions, ['Spotify.exe', 'Steam.exe']);
});

// The table the core's OnAir::sound reads too (`on_air.rs`): each step as populate() runs it, the
// last result handed back as `previous`.
test('App sound: the line per Source and refresh, from the table shared with the core', () => {
  for (const { name, processLoopback, steps } of fixture('app-sound-cases').cases) {
    let previous = null;
    steps.forEach(({ source, windows, games = [], line }, i) => {
      previous = appSound(source, { ...inventory, processLoopback, games, windows: windows.map((w) => ({ title: '', ...w })) }, previous);
      assert.equal(previous?.line ?? null, line && `Only ${line}'s sound goes on air`, `${name}, step ${i + 1}`);
    });
  }
});

test('App sound with no inventory yet shows no line', () => {
  assert.equal(appSound(config.source, null), null);
});

test('the Exclusions list sends its checked rows only while it applies; otherwise the saved list goes out', () => {
  const saved = { ...config, exclusions: ['Spotify.exe', 'Steam.exe'] };
  const checked = ['Discord.exe'];
  const app = appSound({ type: 'window', id: '0x000A12F4' }, inventory);
  assert.deepEqual(listedExclusions(inventory, null, checked), checked, 'a monitor Source: the list applies');
  assert.equal(listedExclusions(inventory, app, checked), null, 'App sound: the list is disabled');
  assert.equal(listedExclusions({ ...inventory, processLoopback: false }, null, checked), null, 'no process loopback: no list on screen');
  assert.equal(listedExclusions(null, null, checked), null, 'no inventory yet');
  assert.deepEqual(formConfig({ ...fields(), exclusions: listedExclusions(inventory, app, checked) }, saved).exclusions, ['Spotify.exe', 'Steam.exe']);
});

test('exclusions are capped at the protocol limit', () => {
  const many = Array.from({ length: MAX_EXCLUSIONS + 5 }, (_, i) => `a${i}.exe`);
  assert.equal(formConfig({ ...fields(), exclusions: many }, config).exclusions.length, MAX_EXCLUSIONS);
});

test('bitrate round-trips between kbit/s and the Mbit/s field', () => {
  for (let kbps = MIN_KBPS; kbps <= MAX_KBPS; kbps += 500) assert.equal(parseBitrate(bitrateField(kbps)), kbps);
  assert.equal(bitrateField(8500), '8.5');
  assert.equal(parseBitrate('2.25'), 2250);
  assert.equal(validateBitrate(parseBitrate('')), false);
  assert.equal(validateBitrate(parseBitrate('abc')), false);
});

function fields(extra = {}) {
  return {
    source: sourceValue(config.source), codec: config.codec, resolution: String(config.resolution), fps: String(config.fps),
    bitrate: bitrateField(config.bitrateKbps), lowerBitrate: config.lowerBitrate, microphone: config.microphone, exclusions: config.exclusions,
    advanced: advancedFields(config.advanced), replay: config.replay, replayMinutes: String(config.replayMinutes), replayHotkey: config.replayHotkey, ...extra,
  };
}

test('replayEstimate: from the Ceiling, as the spec counts it', () => {
  assert.equal(replayEstimate(16000, 5), '600 MB');
  assert.equal(replayEstimate(16000, 10), '1.2 GB');
  assert.equal(replayEstimate(8000, 1), '60 MB');
});

test('replay: from its fields, part of sameConfig, missing as off and 5 minutes', () => {
  assert.equal(sameConfig({ ...config, replay: false }, config), false, 'a toggle is a change to send');
  assert.equal(sameConfig({ ...config, replayMinutes: 4 }, config), false);
  const c = formConfig(fields({ replay: false, replayMinutes: '5' }), config);
  assert.ok(!('replay' in c) && !('replayMinutes' in c), 'defaults are not written');
  assert.ok(sameConfig(c, { ...config, replay: false, replayMinutes: 5 }));
});

test('Transmit and Replay: both off blocks Start, and any other combination does not', () => {
  const inventory = fixture('inventory');
  const base = fixture('state-replay').config;
  const config = { ...base, source: { type: 'monitor', index: 0 } };
  assert.equal(startBlocker({ ...config, transmit: false, replay: false }, inventory), BOTH_OFF);
  assert.equal(startBlocker({ ...config, transmit: false, replay: true }, inventory), null);
  assert.equal(startBlocker({ ...config, transmit: true, replay: false }, inventory), null);
  assert.equal(bothOff({ replay: false }), false, 'missing Transmit is on');
});

test('Transmit: only off is written, and a toggle is a change to send', () => {
  const current = { source: { type: 'monitor', index: 0 }, exclusions: [] };
  const fields = { source: 'monitor:0', codec: 'auto', resolution: '1080', fps: '60', bitrate: '7', microphone: false };
  assert.equal('transmit' in formConfig({ ...fields, transmit: true }, current), false);
  const off = formConfig({ ...fields, transmit: false, replay: true }, current);
  assert.equal(off.transmit, false);
  assert.equal(sameConfig(off, { ...off, transmit: true }), false);
  const { transmit, ...on } = off;
  assert.ok(sameConfig(on, { ...on, transmit: true }), 'missing is on');
});

test('lowerBitrateBlock: why Auto-lower is off, and Replay only only with Replay on', () => {
  const restarts = { reconfigures: false };
  const REPLAY_ONLY = 'Nothing is uploaded in Replay only: the bitrate stays.';
  const P2P = 'No relay in P2P: nothing to measure.';
  const RESTARTS = 'This encoder restarts to change the bitrate.';
  assert.equal(lowerBitrateBlock({ transmit: false, replay: true, transport: 'direct' }, restarts), REPLAY_ONLY);
  assert.equal(lowerBitrateBlock({ transmit: false, transport: 'direct' }, restarts), P2P, 'both off is not Replay only');
  assert.equal(lowerBitrateBlock({ transmit: false }, restarts), RESTARTS);
  assert.equal(lowerBitrateBlock({ transmit: false }, { reconfigures: true }), '');
  assert.equal(lowerBitrateBlock({ transport: 'direct', replay: true }, { reconfigures: true }), P2P);
  assert.equal(lowerBitrateBlock({ replay: true }, restarts), RESTARTS);
  assert.equal(lowerBitrateBlock(null, undefined), '', 'no config or encoder yet');
});

test('lockedBox: on air, the one box left on stays on', () => {
  const air = { state: 'streaming' };
  assert.equal(lockedBox({}, air), 'transmit', 'Transmit only');
  assert.equal(lockedBox({ replay: true }, air), null, 'both: either may go');
  assert.equal(lockedBox({ replay: true, transmit: false }, { state: 'replay' }), 'replay', 'Replay only');
  assert.equal(lockedBox({}, { state: 'stopped' }), null, 'stopped: Start says it');
  assert.equal(lockedBox({}, { state: 'error' }), null);
  assert.equal(lockedBox({}, null), null);
});

test('the hotkey: the table the app reads too says what a combination is', () => {
  const cases = JSON.parse(readFileSync(new URL('../../docs/protocol/hotkey-cases.json', import.meta.url), 'utf8'));
  for (const { combo, event } of cases.valid) {
    assert.equal(validHotkey(combo), true, combo);
    assert.equal(hotkeyFromEvent(event), combo);
  }
  for (const text of cases.invalid) assert.equal(validHotkey(text), false, text);
  for (const event of cases.notCombos) assert.equal(hotkeyFromEvent(event), null, event.code);
});

test('the hotkey: part of sameConfig, the default not written, shown in the OS\'s words', () => {
  const c = formConfig(fields({ replayHotkey: 'Ctrl+Alt+R' }), config);
  assert.ok(!('replayHotkey' in c));
  assert.equal(formConfig(fields({ replayHotkey: 'Alt+F9' }), config).replayHotkey, 'Alt+F9');
  assert.equal(sameConfig({ ...config, replayHotkey: 'Alt+F9' }, config), false);
  const { replayHotkey, ...older } = config;
  assert.equal(sameConfig({ ...older, replayHotkey: 'Ctrl+Alt+R' }, older), true, 'missing is the default');
  assert.equal(hotkeyLabel('Ctrl+Alt+R', false), 'Ctrl+Alt+R');
  assert.equal(hotkeyLabel('Ctrl+Alt+R', true), '⌃⌥R');
  assert.equal(hotkeyLabel('Shift+Meta+F9', false), 'Shift+Win+F9');
  assert.equal(hotkeyLabel('Shift+Meta+F9', true), '⇧⌘F9');
});

test('canSaveReplay: Replay on the running config, a stream, a connected app', () => {
  const on = { state: 'streaming', config: { replay: true } };
  assert.equal(canSaveReplay(on, true), true);
  assert.equal(canSaveReplay(on, false), false);
  assert.equal(canSaveReplay({ ...on, state: 'stopped' }, true), false, 'Pause discarded it');
  assert.equal(canSaveReplay({ ...on, state: 'error' }, true), true, 'an error keeps the buffer');
  assert.equal(canSaveReplay({ state: 'streaming', config: {} }, true), false);
  assert.equal(canSaveReplay(null, true), false);
});

test('form fields round-trip to the same config', () => {
  assert.ok(sameConfig(formConfig(fields(), config), config));
  assert.equal(sameConfig(formConfig(fields({ fps: '30' }), config), config), false);
  assert.equal(sameConfig(config, null), false);
  // Key order doesn't matter (the app's echo comes in its own order).
  const reordered = { replayHotkey: config.replayHotkey, replayMinutes: config.replayMinutes, replay: config.replay, exclusions: config.exclusions, microphoneDevice: config.microphoneDevice, microphone: config.microphone, lowerBitrate: config.lowerBitrate, bitrateKbps: config.bitrateKbps, fps: config.fps, resolution: config.resolution, codec: config.codec, source: config.source, advanced: { ...config.advanced } };
  assert.ok(sameConfig(reordered, config));
});

test("an empty microphoneDevice is the same config as a missing one", () => {
  const { microphoneDevice: _, ...without } = config;
  assert.ok(sameConfig({ ...config, microphoneDevice: '' }, without));
});

test('placeholder source keeps the current one in the config', () => {
  assert.deepEqual(formConfig(fields({ source: '' }), config).source, config.source);
});

test('Start is blocked while the configured source is missing', () => {
  assert.equal(startBlocker(config, inventory), null);
  const closed = { ...config, source: { type: 'window', id: '0x00000001' } };
  assert.match(startBlocker(closed, inventory), /window is no longer open/);
  assert.match(startBlocker({ ...config, source: { type: 'monitor', index: 3 } }, inventory), /screen is not connected/);
  assert.match(startBlocker({ ...config, source: { type: 'game', id: 'other' } }, inventory), /game is not open/);
  assert.ok(startBlocker(config, null), 'no lists yet');
  // Picking a listed source unblocks.
  const picked = formConfig(fields({ source: 'monitor:0' }), closed);
  assert.equal(startBlocker(picked, inventory), null);
});

test('transport: from the form, direct or server, and part of sameConfig', () => {
  assert.equal(formConfig({ ...fields(), transport: 'direct' }, config).transport, 'direct');
  assert.equal(formConfig({ ...fields(), transport: 'nonsense' }, config).transport, 'server');
  const c = formConfig(fields(), config);
  assert.equal(sameConfig(c, { ...c, transport: 'direct' }), false);
  assert.equal(sameConfig({ ...c, transport: 'server' }, (({ transport, ...rest }) => rest)(c)), true, 'missing = server');
});

test('sameConfig sees bitrateFromTable, missing as false', () => {
  const old = { ...config };
  delete old.bitrateFromTable;
  assert.equal(config.bitrateFromTable, false, 'the fixture is typed');
  assert.equal(sameConfig({ ...config, bitrateFromTable: true }, config), false, 'the page adopts the app\'s state.config');
  assert.ok(sameConfig(old, config), 'a config from before the field');
});

test('lowerBitrate: from the checkbox, part of sameConfig, missing as on', () => {
  assert.equal(config.lowerBitrate, false, 'the fixture has it off');
  assert.equal(formConfig(fields({ lowerBitrate: true }), config).lowerBitrate, true);
  assert.equal(formConfig(fields({ lowerBitrate: false }), config).lowerBitrate, false);
  assert.equal(sameConfig({ ...config, lowerBitrate: true }, config), false, 'a toggle is a change to send');
  const old = { ...config, lowerBitrate: true };
  delete old.lowerBitrate;
  assert.ok(sameConfig(old, { ...config, lowerBitrate: true }), 'an app or saved config from before the field is on');
});

test('the Advanced section: defaults are no advanced at all', () => {
  assert.equal(advancedFromFields(advancedFields(undefined)), undefined);
  assert.deepEqual(advancedFields(undefined), { preset: 'p4', tune: 'll', spatialAq: false, multipass: 'off', keyframeSec: '2' });
  assert.deepEqual(advancedFromFields({ ...advancedFields(undefined), keyframeSec: '4' }), { ...ADVANCED_DEFAULTS, keyframeSec: 4 });
  assert.deepEqual(advancedFromFields(advancedFields(config.advanced)), config.advanced, 'the fixture round-trips');
});

test('sameConfig sees the Advanced section, and a default one equals none', () => {
  const { advanced, ...plain } = config;
  assert.ok(!sameConfig(plain, config));
  assert.ok(sameConfig(plain, { ...plain, advanced: undefined }));
  assert.ok(sameConfig(formConfig(fields({ advanced: advancedFields(undefined) }), config), plain), 'reset sends no advanced');
});

test('micDeviceOptions: Windows default, the list, and a chosen one that is gone (spec 2026-10-13-microphone-choice 5)', () => {
  const mics = inventory.microphones;
  const listed = [{ value: '', label: 'Windows default' }, { value: mics[0].id, label: mics[0].name }];
  assert.deepEqual(micDeviceOptions(mics, undefined), listed);
  assert.deepEqual(micDeviceOptions(mics, null), listed);
  assert.deepEqual(micDeviceOptions(mics, mics[0].id), listed, 'a listed one adds nothing');
  assert.deepEqual(micDeviceOptions(mics, 'gone'), [...listed, { value: 'gone', label: 'Chosen microphone (disconnected)' }]);
  assert.deepEqual(micDeviceOptions([], null), [{ value: '', label: 'Windows default' }]);
});

test('micDeviceView and micDeviceField: what the page draws and sends (spec 2026-10-13-microphone-choice 5)', () => {
  const mics = inventory.microphones;
  const on = { ...config, microphone: true };
  assert.equal(micDeviceView(inventory, { ...config, microphone: false }).hidden, true, 'out of the stream: hidden');
  assert.equal(micDeviceView({ ...inventory, microphones: undefined }, on).hidden, true, 'no list (an older app, the Mac)');
  const shown = micDeviceView(inventory, on);
  assert.equal(shown.hidden, false);
  assert.equal(shown.value, config.microphoneDevice);
  assert.deepEqual(shown.options, micDeviceOptions(mics, config.microphoneDevice));
  const { microphoneDevice: _, ...windowsDefault } = on;
  assert.equal(micDeviceView(inventory, windowsDefault).value, '', 'Windows default');
  const gone = micDeviceView(inventory, { ...on, microphoneDevice: 'gone' });
  assert.equal(gone.value, 'gone', 'a disconnected one stays selected');
  assert.equal(gone.options.at(-1).label, 'Chosen microphone (disconnected)');

  assert.equal(micDeviceField(inventory, mics[0].id), mics[0].id);
  assert.equal(micDeviceField(inventory, ''), null, 'Windows default');
  assert.equal(micDeviceField({ ...inventory, microphones: undefined }, ''), undefined, 'no list: keep the saved one');
  assert.equal(micDeviceField(null, ''), undefined, 'no inventory yet');
});

test('formConfig: the microphone device', () => {
  assert.equal(formConfig(fields(), config).microphoneDevice, config.microphoneDevice, 'no select (an older app, the Mac): kept');
  for (const microphone of [true, false]) {
    assert.equal(formConfig(fields({ microphone }), config).microphoneDevice, config.microphoneDevice, `microphone ${microphone}: still remembered`);
  }
  assert.equal('microphoneDevice' in formConfig(fields({ microphoneDevice: null }), config), false, 'Windows default goes out as missing');
  assert.equal('microphoneDevice' in formConfig(fields({ microphoneDevice: '' }), config), false);
  assert.equal(formConfig(fields({ microphoneDevice: 'usb' }), config).microphoneDevice, 'usb');
  assert.equal(sameConfig(formConfig(fields({ microphoneDevice: 'usb' }), config), config), false, 'a new device is a change');
  const { microphoneDevice: _, ...windowsDefault } = config;
  assert.ok(sameConfig({ ...windowsDefault, microphoneDevice: null }, windowsDefault), 'null and missing are both Windows default');
});
