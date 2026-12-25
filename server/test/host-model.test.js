import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createHostModel, replayStatus, videoStatus, audioStatus, errorView, previewAwayMs } from '../public/host-model.js';
import { encodeOnView } from '../public/form.js';
import { GRACE_MS } from '../public/presence.js';

const fixture = (name) => JSON.parse(readFileSync(new URL(`../../docs/protocol/${name}.json`, import.meta.url), 'utf8'));
const ON = { now: 0 };
const at = (now) => ({ now });
const v = (id, name, watching) => ({ id, name, watching });
const viewers = (...list) => ({ type: 'viewers', viewers: list });

// What the host page gets over its socket: live-control adds connected to the App's state.
const state = (over = {}) => ({ ...fixture('state'), connected: true, ...over });
const stopped = (over = {}) => state({ state: 'stopped', codec: null, warnings: [], ...over });
const onAir = () => {
  const h = createHostModel();
  h.receive(state(), ON);
  return h;
};
const INVENTORY = fixture('inventory');
// The fields formConfig reads back from the form, as the page's readForm hands them over.
const FORM = { source: { type: 'monitor', index: 0 }, codec: 'auto', resolution: 1080, fps: 60, bitrateKbps: 7000, lowerBitrate: true, microphone: false, exclusions: [] };
const withForm = () => {
  const h = createHostModel();
  h.receive(INVENTORY, ON);
  return h;
};

test('a type it does not own is null', () => {
  const h = createHostModel();
  assert.equal(h.receive({ type: 'preview', token: 't' }, ON), null);
  assert.equal(h.receive({ type: 'chat' }, ON), null);
});

test('room: the first list is the baseline; a join that lasts the grace rings, logs and makes news', () => {
  const h = onAir();
  assert.deepEqual(h.receive(viewers(v('a', 'Dalua', true)), ON), { chime: null, news: null, draw: ['room'] });
  h.receive(viewers(v('a', 'Dalua', true), v('b', 'Rui', true)), at(1000));
  assert.deepEqual(h.tick(at(1000 + GRACE_MS - 1)), { chime: null, news: null, draw: [] });
  assert.deepEqual(h.tick(at(1000 + GRACE_MS)), { chime: 'joined', news: 'Rui started watching', draw: ['room'] });
  assert.deepEqual(h.log, [{ name: 'Rui', action: 'started watching', at: 1000 }]);
  assert.deepEqual(h.room.map((x) => x.id), ['a', 'b']);
});

test('kicked: logged and news at once; that tab leaving later is no news', () => {
  const h = onAir();
  h.receive(viewers(v('a', 'Dalua', true), v('b', 'Rui', true)), ON);
  assert.deepEqual(h.receive({ type: 'kicked', ids: ['b'], name: 'Rui', ban: true }, at(500)), { chime: null, news: 'Rui was banned', draw: ['room'] });
  h.receive(viewers(v('a', 'Dalua', true)), at(1000));
  assert.deepEqual(h.tick(at(1000 + GRACE_MS)), { chime: null, news: null, draw: [] });
  assert.deepEqual(h.log, [{ name: 'Rui', action: 'was banned', at: 500 }]);
});

test('a reload keeps the log and Paused (Resume); the next list is a fresh baseline', () => {
  const h = onAir();
  h.receive(viewers(v('a', 'Dalua', true)), ON);
  h.receive(viewers(v('a', 'Dalua', true), v('b', 'Rui', true)), at(1000));
  h.tick(at(1000 + GRACE_MS));
  h.receive(stopped(), at(20_000));
  const again = createHostModel();
  again.restore(JSON.parse(JSON.stringify(h.saved()))); // through sessionStorage
  assert.deepEqual(again.log, [{ name: 'Rui', action: 'started watching', at: 1000 }]);
  assert.equal(again.streamed, true);
  assert.equal(again.startLabel(), 'Resume');
  assert.equal(again.replay, null);
  again.receive(viewers(v('a', 'Dalua', false), v('b', 'Rui', false)), at(30_000));
  assert.deepEqual(again.tick(at(30_000 + GRACE_MS)), { chime: null, news: null, draw: [] }, 'who was there before the reload is no news');
  assert.equal(again.log.length, 1);
});

test('a reload off air: whoever watched still comes back with the stream as no news', () => {
  const h = onAir();
  h.receive(viewers(v('a', 'Dalua', true)), ON);
  h.receive(stopped(), at(500));
  h.receive(viewers(v('a', 'Dalua', false)), at(1000));
  const again = createHostModel();
  again.restore(JSON.parse(JSON.stringify(h.saved())));
  again.receive(stopped(), at(10_000));
  again.receive(viewers(v('a', 'Dalua', false)), at(10_000));
  again.receive(state(), at(19_000));
  again.receive(viewers(v('a', 'Dalua', true)), at(20_000));
  assert.deepEqual(again.tick(at(20_000 + GRACE_MS)), { chime: null, news: null, draw: [] });
  assert.deepEqual(again.log, []);
});

test('a reload right after a kick: the kicked tab leaving later is still no news', () => {
  const h = onAir();
  h.receive(viewers(v('a', 'Dalua', true), v('b', 'Rui', true)), ON);
  h.receive({ type: 'kicked', ids: ['b'], name: 'Rui', ban: false }, at(500));
  const again = createHostModel();
  again.restore(JSON.parse(JSON.stringify(h.saved())));
  again.receive(state(), at(1000));
  again.receive(viewers(v('a', 'Dalua', true), v('b', 'Rui', true)), at(1000)); // its socket lingers
  again.receive(viewers(v('a', 'Dalua', true)), at(5000));
  assert.deepEqual(again.tick(at(5000 + GRACE_MS)), { chime: null, news: null, draw: [] });
  assert.deepEqual(again.log, [{ name: 'Rui', action: 'was kicked', at: 500 }]);
});

test('replay_result: the last line is drawn and kept across a reload', () => {
  const h = createHostModel();
  assert.deepEqual(h.receive({ type: 'replay_result', ok: false, message: 'No room on the disk.' }, ON), { chime: null, news: null, draw: ['replayResult'] });
  const again = createHostModel();
  again.restore(JSON.parse(JSON.stringify(h.saved())));
  assert.deepEqual(again.replay, { message: 'No room on the disk.', ok: false });
});

test('restore: nothing or a bad shape leaves a fresh page', () => {
  for (const saved of [null, undefined, 'x', {}, { log: 'x', streamed: 'yes', replay: { message: 1 }, back: 'a' }, { log: [null, { name: 1, action: 'left', at: 0 }] }]) {
    const h = createHostModel();
    h.restore(saved);
    assert.deepEqual([h.log, h.streamed, h.replay, h.saved().back, h.saved().removed], [[], false, null, [], []]);
  }
});

test('going off air: whoever watched comes back with the stream, no news', () => {
  const h = onAir();
  h.receive(viewers(v('a', 'Dalua', true)), ON);
  h.receive(stopped(), at(500));
  h.receive(viewers(v('a', 'Dalua', false)), at(1000));
  assert.equal(h.tick(at(1000 + GRACE_MS)).news, null, 'off air: watching changes are no news');
  h.receive(state(), at(19_000));
  h.receive(viewers(v('a', 'Dalua', true)), at(20_000));
  assert.deepEqual(h.tick(at(20_000 + GRACE_MS)), { chime: null, news: null, draw: [] });
});

test('live: streaming with the app connected, until the page ends', () => {
  const h = createHostModel();
  assert.equal(h.live, false);
  h.receive(state(), ON);
  assert.equal(h.live, true);
  h.receive(state({ connected: false }), ON);
  assert.equal(h.live, false, 'the app lost connection');
  h.receive(state(), ON);
  h.receive({ type: 'ended', reason: 'grace_expired' }, ON);
  assert.deepEqual([h.live, h.ended], [false, true]);
});

test('state: only a config that differs draws the form, and it clears the refusal', () => {
  const h = withForm();
  h.receive(fixture('rejected'), ON);
  const r = h.receive(state(), ON);
  assert.deepEqual(r.draw, ['form', 'encoder', 'status', 'start', 'warnings', 'replay', 'previewToggle', 'groups', 'preview', 'stats', 'thumb']);
  assert.equal(h.config.resolution, 1440);
  assert.equal(h.rejected, null);
  assert.deepEqual(h.warnings, fixture('state').warnings);
  assert.deepEqual(h.receive(state(), ON).draw, ['encoder', 'status', 'start', 'warnings', 'replay', 'previewToggle', 'groups', 'preview', 'stats', 'thumb']);
});

test('state before the lists: the config is taken, the form and encoder notes wait', () => {
  const h = createHostModel();
  assert.deepEqual(h.receive(state(), ON).draw, ['form', 'status', 'start', 'warnings', 'replay', 'previewToggle', 'groups', 'preview', 'stats', 'thumb']);
  assert.equal(h.config.resolution, 1440);
  assert.deepEqual(h.receive(stopped({ config: undefined }), ON).draw, ['status', 'start', 'warnings', 'replay', 'previewToggle', 'groups', 'preview', 'stats', 'thumb']);
  assert.equal(h.streamed, true, 'it was seen on air: Paused, not Ready');
});

test('inventory: the first gives the default config, from the table for what Auto picks', () => {
  const h = createHostModel();
  assert.equal(h.config, null);
  assert.deepEqual(h.receive(INVENTORY, ON).draw, ['form', 'warnings']);
  assert.deepEqual(h.config, { source: { type: 'monitor', index: 0 }, codec: 'auto', resolution: 1080, fps: 60, bitrateKbps: 7000, bitrateFromTable: true, lowerBitrate: true, microphone: false, exclusions: [] });
});

test('inventory: Auto follows the audience in the default config', () => {
  const h = createHostModel();
  h.receive(fixture('count-host'), ON);
  h.receive(INVENTORY, ON);
  assert.equal(h.config.bitrateKbps, 10000, 'AV1 and H.265 blocked: H.264 at 1080p60');
});

test('inventory: a codec it no longer lists goes back to Auto with the table bitrate', () => {
  const h = withForm();
  h.edit({ ...FORM, codec: 'av1', bitrateKbps: 5000 }, true);
  assert.deepEqual([h.config.codec, h.config.bitrateKbps, h.config.bitrateFromTable], ['av1', 5000, false]);
  h.receive({ ...INVENTORY, encoders: [{ codec: 'h265', encoder: 'hevc_nvenc' }] }, ON);
  assert.deepEqual([h.config.codec, h.config.bitrateKbps, h.config.bitrateFromTable], ['auto', 8000, true]);
});

test('state: a config with a codec the lists do not offer goes back to Auto with the table bitrate', () => {
  const h = createHostModel();
  h.receive({ ...INVENTORY, encoders: [{ codec: 'h265', encoder: 'hevc_nvenc' }] }, ON);
  h.receive(state({ config: { ...FORM, codec: 'av1', bitrateKbps: 5000 } }), ON);
  assert.deepEqual([h.config.codec, h.config.bitrateKbps, h.config.bitrateFromTable], ['auto', 8000, true]);
});

test('rejected: going back to the app\'s config settles it too', () => {
  const h = createHostModel();
  h.receive(state({ config: { ...FORM, codec: 'av1', bitrateKbps: 5000 } }), ON);
  h.receive({ ...INVENTORY, encoders: [{ codec: 'h265', encoder: 'hevc_nvenc' }] }, ON);
  h.edit({ ...FORM, codec: 'h265', bitrateKbps: 6000 }, true);
  h.receive(fixture('rejected'), ON);
  assert.deepEqual([h.config.codec, h.config.bitrateKbps, h.config.bitrateFromTable], ['auto', 8000, true]);
});

test('rejected: the line shows and the form goes back to what the app has', () => {
  const h = withForm();
  h.receive(state(), ON);
  h.edit({ ...FORM, bitrateKbps: 5000 }, true);
  assert.equal(h.config.bitrateKbps, 5000);
  assert.deepEqual(h.receive(fixture('rejected'), ON).draw, ['formAgain', 'warnings']);
  assert.equal(h.config.bitrateKbps, 10000);
  assert.equal(h.rejected, fixture('rejected').message);
});

test('rejected with no state yet keeps the form', () => {
  const h = withForm();
  h.edit({ ...FORM, bitrateKbps: 5000 }, true);
  h.receive(fixture('rejected'), ON);
  assert.equal(h.config.bitrateKbps, 5000);
});

test('edit: a change refills a bitrate from the table; a typed one is the broadcaster\'s and stays', () => {
  const h = withForm();
  assert.deepEqual(h.edit({ ...FORM, resolution: 720 }, false).configure.bitrateKbps, 4000);
  assert.equal(h.config.bitrateFromTable, true);
  h.edit({ ...FORM, resolution: 720, bitrateKbps: 5000 }, true);
  assert.deepEqual([h.config.bitrateKbps, h.config.bitrateFromTable], [5000, false]);
  h.edit({ ...FORM, resolution: 720, bitrateKbps: 5000, microphone: true }, false);
  assert.deepEqual([h.config.bitrateKbps, h.config.bitrateFromTable], [5000, false], 'unrelated field');
  h.edit({ ...FORM, resolution: 1080, bitrateKbps: 5000 }, false);
  assert.deepEqual([h.config.bitrateKbps, h.config.bitrateFromTable], [7000, true], 'resolution overrides it');
});

test('edit: a bitrate out of range is refused and the config stays', () => {
  const h = withForm();
  const before = h.config;
  assert.deepEqual(h.edit({ ...FORM, bitrateKbps: 17000 }, true), { refused: 'bitrate', note: 'Only 1 to 16 Mbit/s: kept the previous value.' });
  assert.equal(h.config, before);
});

test('edit: a keyframe interval out of range is refused before the bitrate is looked at', () => {
  const h = withForm();
  const before = h.config;
  const advanced = { preset: 'p4', tune: 'll', spatialAq: false, multipass: 'off', keyframeSec: 11 };
  assert.deepEqual(h.edit({ ...FORM, bitrateKbps: 17000, advanced }, true), { refused: 'keyframe', note: 'Only 1 to 10 s: kept the previous value.' });
  assert.equal(h.config, before);
});

test('edit: what goes to the app is the form as it was, even when the lists dropped its codec', () => {
  const h = withForm();
  h.receive({ ...INVENTORY, encoders: [{ codec: 'h264', encoder: 'h264_nvenc' }] }, ON);
  const r = h.edit({ ...FORM, codec: 'av1' }, false);
  assert.equal(r.refused, null);
  assert.equal(r.configure.codec, 'av1');
  assert.equal(h.config.codec, 'auto');
});

test('Effective codec: the form\'s follows the audience before Start; on air it is the App\'s', () => {
  const h = withForm();
  assert.deepEqual([h.currentCodec(), h.autoCodec()], ['av1', 'av1']);
  h.receive(fixture('count-host'), ON);
  assert.deepEqual([h.currentCodec(), h.autoCodec()], ['h264', 'h264'], 'AV1 and H.265 blocked');
  h.receive(state({ codec: 'av1' }), ON);
  assert.equal(h.currentCodec(), 'av1', 'the App decides on air, whatever the page would pick');
  h.receive(stopped(), ON);
  assert.equal(h.currentCodec(), 'h264', 'off air the form again');
});

test('Replay only: Auto and the advice ignore who has the page open, and the codec is the App\'s', () => {
  const h = withForm();
  const blocked = { type: 'count', blocked: [{ codec: 'av1', names: ['a'] }], cannotDecode: [{ codec: 'av1', names: ['a'] }] };
  h.receive(blocked, ON);
  assert.notEqual(h.autoCodec(), 'av1', 'with a Live, Auto follows them');
  h.receive(stopped({ state: 'replay', codec: 'av1', config: { ...FORM, replay: true, transmit: false } }), ON);
  assert.equal(h.autoCodec(), 'av1');
  assert.equal(h.currentCodec(), 'av1');
  assert.deepEqual(h.warningLines(), []);
  assert.equal(h.live, false, 'not on air');
});

// The table the core reads too (`encode_on_follows_the_table_shared_with_the_page`, app-core/src/on_air.rs).
test('Encode on: the codecs offered, the codec, encoder and bitrate predicted follow the table shared with the core', () => {
  for (const { name, encoders, encodeOn, codec, cannotDecode = [], offers, onAir } of fixture('encode-on-cases').cases) {
    const h = createHostModel();
    h.receive({ ...INVENTORY, encoders }, ON);
    h.receive({ type: 'count', blocked: cannotDecode.map((c) => ({ codec: c, names: ['Ana'] })) }, ON);
    h.receive(stopped({ config: { ...FORM, codec, ...(encodeOn ? { encodeOn } : {}), bitrateFromTable: true } }), ON);
    assert.deepEqual(h.codecOptions().map((o) => o.codec), offers, name);
    assert.deepEqual({ codec: h.currentCodec(), encoder: h.encoder()?.encoder, kbps: h.edit(h.config, false).configure.bitrateKbps }, onAir, name);
    assert.equal(h.config.codec, codec, `${name}: the choice is kept`);
    assert.ok(h.codecOptions().some((o) => o.value === codec), `${name}: an option stands for it`);
  }
});

test('Encode on: the CPU keeps the codec chosen for the GPU, and a Bitrate from table follows both ways', () => {
  for (const [codec, kbps] of [['av1', 7000], ['h265', 8000], ['auto', 7000]]) {
    const h = withForm();
    h.edit({ ...FORM, codec }, false);
    assert.equal(h.config.bitrateKbps, kbps);
    const cpu = h.edit({ ...h.config, encodeOn: 'cpu' }, false).configure;
    assert.deepEqual([cpu.codec, cpu.encodeOn, cpu.bitrateKbps, cpu.bitrateFromTable], [codec, 'cpu', 10000, true]);
    // The one option says H.264 and stands for the choice, so the form reads the choice back.
    assert.deepEqual(h.codecOptions(), [{ value: codec, codec: 'h264' }]);
    const { encodeOn, ...gpu } = h.config;
    const back = h.edit({ ...gpu, codec: h.codecOptions()[0].value }, false).configure;
    assert.deepEqual([back.codec, back.bitrateKbps, back.bitrateFromTable], [codec, kbps, true]);
  }
});

test('Encode on: a typed bitrate stays when the side changes, both ways', () => {
  const h = withForm();
  h.edit({ ...FORM, codec: 'av1', bitrateKbps: 6000 }, true);
  h.edit({ ...h.config, encodeOn: 'cpu' }, false);
  assert.deepEqual([h.config.bitrateKbps, h.config.bitrateFromTable], [6000, false]);
  const { encodeOn, ...gpu } = h.config;
  h.edit(gpu, false);
  assert.deepEqual([h.config.codec, h.config.bitrateKbps, h.config.bitrateFromTable], ['av1', 6000, false]);
});

test('Encode on: a state that only changes the side redraws the form', () => {
  const h = withForm();
  h.receive(stopped({ config: FORM }), ON);
  assert.ok(h.receive(stopped({ config: { ...FORM, encodeOn: 'cpu' } }), ON).draw.includes('form'));
  assert.equal(h.config.encodeOn, 'cpu');
});

test('Encode on: on air the encoder is the one of the state\'s config, not of a form the App hasn\'t taken yet', () => {
  const h = withForm();
  h.receive(state({ codec: 'av1', config: FORM }), ON);
  h.edit({ ...FORM, encodeOn: 'cpu' }, false);
  assert.equal(h.encoder().encoder, 'av1_nvenc');
  h.receive(state({ codec: 'h264', config: { ...FORM, encodeOn: 'cpu' } }), ON);
  assert.equal(h.encoder().encoder, 'libopenh264', 'not h264_nvenc, listed first');
});

test('Encode on: with the CPU encoding nobody is named as holding a better codec back, even by a count from before the switch', () => {
  const h = withForm();
  h.receive({ ...fixture('count-host'), cannotDecode: [], bestCommon: 'av1', blocked: [{ codec: 'h265', names: ['Ana'] }] }, ON);
  h.receive(state({ codec: 'h264', warnings: [], config: { ...FORM, encodeOn: 'cpu' } }), ON);
  assert.deepEqual(h.warningLines(), []);
  h.receive({ ...fixture('count-host'), cannotDecode: ['Rui'], bestCommon: null, blocked: [{ codec: 'h264', names: ['Rui'] }] }, ON);
  assert.deepEqual(h.warningLines(), [[{ name: 'Rui' }, ' cannot decode H.264. No codec works for everyone.']], 'who can\'t watch is still named');
});

test('Encode on: back on the GPU, Auto and its table bitrate leave out what a Viewer lacks at once, from the count sent while the CPU encoded', () => {
  const h = withForm();
  h.receive(state({ codec: 'h264', warnings: [], config: { ...FORM, encodeOn: 'cpu', bitrateKbps: 10000, bitrateFromTable: true } }), ON);
  h.receive({ ...fixture('count-host'), cannotDecode: [], bestCommon: 'h264', blocked: [{ codec: 'av1', names: ['Dalua'] }] }, ON);
  assert.deepEqual(h.warningLines(), [], 'the CPU couldn\'t make AV1 anyway');
  const { encodeOn, ...gpu } = h.config;
  assert.equal(h.edit(gpu, false).configure.bitrateKbps, 8000, 'H.265\'s, not AV1\'s');
  assert.equal(h.autoCodec(), 'h265');
});

test('Encode on: the CPU\'s limits show while the CPU is in use, chosen or the only side approved', () => {
  const h = withForm();
  assert.equal(h.onCpu, false, 'the GPU by default');
  h.edit({ ...FORM, encodeOn: 'cpu' }, false);
  assert.equal(h.onCpu, true);
  h.receive({ ...INVENTORY, encoders: INVENTORY.encoders.filter((e) => !e.cpu) }, ON);
  assert.equal(h.onCpu, false, 'the CPU\'s encoder not approved: the GPU encodes');
  h.edit(FORM, false);
  h.receive({ ...INVENTORY, encoders: INVENTORY.encoders.filter((e) => e.cpu) }, ON);
  assert.equal(h.onCpu, true, 'no GPU encoder approved');
});

const NVENC_FAILED = 'FFmpeg failed: [h264_nvenc @ 0x1] OpenEncodeSessionEx failed: out of memory (10)\n[vost#0:0/h264_nvenc @ 0x2] Error while opening encoder';
const OPENH264_FAILED = 'FFmpeg failed: [libopenh264 @ 0x1] Initialize failed\n[vost#0:0/libopenh264 @ 0x2] Error while opening encoder';
const UNNAMED_FAILED = 'FFmpeg failed: Could not open encoder before EOF';
const NO_CPU = { ...INVENTORY, encoders: INVENTORY.encoders.filter((e) => !e.cpu) };
// The core's CPU_WARNING: in the error state the App's warnings are still the failed attempt's.
const CPU_WARNINGS = ['Encoding on the CPU (libopenh264): expect high CPU use.'];

test('Encode on: a GPU encoder that could not start suggests the CPU, only with a CPU encoder approved', () => {
  const WAY_OUT = 'Pick another codec, encode on the CPU, or close what else uses the GPU encoder.';
  const NO_WAY_OUT = 'Pick another codec, or close what else uses the GPU encoder.';
  const said = (message, inventory, encodeOn, warnings = []) => {
    const h = online(createHostModel());
    h.receive(inventory, ON);
    h.receive(stopped({ state: 'error', message, warnings, config: { ...FORM, ...(encodeOn ? { encodeOn } : {}) } }), ON);
    assert.equal(h.config.encodeOn, encodeOn, 'the side stays as chosen');
    return h.status().text;
  };
  assert.equal(said(NVENC_FAILED, INVENTORY), `Error: The video encoder (h264_nvenc) could not start. ${WAY_OUT}`);
  assert.equal(said(UNNAMED_FAILED, INVENTORY), `Error: The video encoder could not start. ${WAY_OUT}`, 'no name in the log and no CPU warning: the GPU');
  assert.equal(said(NVENC_FAILED, NO_CPU), `Error: The video encoder (h264_nvenc) could not start. ${NO_WAY_OUT}`);
  assert.equal(said(UNNAMED_FAILED, NO_CPU, 'cpu'), `Error: The video encoder could not start. ${NO_WAY_OUT}`, 'the CPU chosen, not approved: the GPU\'s failed');
  assert.equal(said(OPENH264_FAILED, INVENTORY, 'cpu', CPU_WARNINGS), 'Error: The video encoder (libopenh264) could not start. See the FFmpeg log below.');
  assert.equal(said(UNNAMED_FAILED, INVENTORY, 'cpu', CPU_WARNINGS), 'Error: The video encoder could not start. See the FFmpeg log below.');
  assert.equal(said('FFmpeg failed: [vost#0:0/libopenh264 @ 0x2] Error while opening encoder', INVENTORY), 'Error: The video encoder (libopenh264) could not start. See the FFmpeg log below.', 'named by its output stream alone');
  assert.equal(said('FFmpeg failed: [vost#0:0/av1_nvenc @ 0x2] Error while opening encoder', INVENTORY), `Error: The video encoder (av1_nvenc) could not start. ${WAY_OUT}`);
});

test('Encode on: the other side picked after an encoder failed leaves the error\'s text as it was, both ways', () => {
  const cpu = { ...FORM, encodeOn: 'cpu' };
  for (const [failed, picked, warnings] of [[FORM, cpu, []], [cpu, FORM, CPU_WARNINGS]]) {
    const h = online(withForm());
    const error = (config) => state({ state: 'error', codec: null, message: UNNAMED_FAILED, warnings, config });
    h.receive(error(failed), ON);
    const { text } = h.status();
    assert.equal(text.includes('encode on the CPU'), failed === FORM, text);
    h.edit(picked, false);
    assert.equal(h.status().text, text, 'picked on the page');
    h.receive(error(picked), ON); // the App took the config; no Start yet
    assert.equal(h.config.encodeOn, picked.encodeOn);
    assert.equal(h.status().text, text, 'taken by the App');
  }
});

test('Encode on: a codec kept that the GPU can\'t make reads as Auto, in the Video heading and in the advice', () => {
  const encoders = [{ codec: 'av1', encoder: 'av1_nvenc' }, { codec: 'h264', encoder: 'libopenh264', cpu: true }];
  const kept = { ...FORM, codec: 'h264' };
  assert.equal(videoStatus(kept, { ...INVENTORY, encoders }), '1080p60 · 7 Mbit/s', 'not H.264: AV1 goes on air');
  const h = createHostModel();
  h.receive({ ...INVENTORY, encoders }, ON);
  // A Viewer without AV1 had moved it to H.264, and has left.
  h.receive(state({ codec: 'h264', warnings: [], config: kept }), ON);
  h.receive({ ...fixture('count-host'), cannotDecode: [], bestCommon: 'av1', blocked: [] }, ON);
  assert.deepEqual(h.warningLines(), [['Everyone decodes AV1 again: Auto switches back within a minute.']]);
});

test('Effective codec: no config yet is none', () => {
  assert.equal(createHostModel().currentCodec(), null);
});

test('warningLines: the refusal, the app\'s warnings, then the advice for the codec on air', () => {
  const h = withForm();
  h.receive(fixture('count-host'), ON);
  h.receive(state(), ON);
  h.receive(fixture('rejected'), ON);
  const [refusal, warning, ...advice] = h.warningLines();
  assert.deepEqual(refusal, [fixture('rejected').message]);
  assert.deepEqual(warning, fixture('state').warnings);
  assert.ok(advice.some((l) => l.includes(' cannot decode AV1. H.264 works for everyone.')));
});

test('warningLines: nothing before anything arrived', () => {
  assert.deepEqual(createHostModel().warningLines(), []);
});

test('count: ingest and advice kept; the room redrawn only when an upstream comes or goes', () => {
  const h = createHostModel();
  const c = fixture('count-host');
  assert.deepEqual(h.receive(c, ON), { chime: null, news: null, draw: ['count', 'room', 'stats', 'codecs', 'warnings'] });
  assert.deepEqual([h.watching, h.ingest, h.upstream, h.advice], [3, '9.8 Mbit/s', c.upstream, c]);
  assert.deepEqual(h.receive(c, ON).draw, ['count', 'stats', 'codecs', 'warnings']);
  const older = { ...c, ingestMbps: null, upstream: undefined };
  assert.deepEqual(h.receive(older, ON).draw, ['count', 'room', 'stats', 'codecs', 'warnings']);
  assert.deepEqual([h.ingest, h.upstream], ['—', null]);
});

test('bans: kept as sent', () => {
  const h = createHostModel();
  const bans = [{ id: 'x', name: 'Rui', at: 1 }];
  assert.deepEqual(h.receive({ type: 'bans', bans }, ON), { chime: null, news: null, draw: ['bans'] });
  assert.equal(h.bans, bans);
});

test('replayStatus: the folded Replay settings say Off, or the minutes and the Save hotkey (issue #87)', () => {
  assert.equal(replayStatus({ replay: false }), 'Off');
  assert.equal(replayStatus(null), 'Off');
  assert.equal(replayStatus({ replay: true }), '5 min · Ctrl+Alt+R');
  assert.equal(replayStatus({ replay: true, replayMinutes: 3, replayHotkey: 'Ctrl+Shift+F9' }), '3 min · Ctrl+Shift+F9');
});

test('videoStatus and audioStatus: the folded Video and Audio groups say what they hold (issue #91)', () => {
  assert.equal(videoStatus(null), '');
  assert.equal(videoStatus({ codec: 'auto', resolution: 1440, fps: 60, bitrateKbps: 8000 }), '1440p60 · 8 Mbit/s');
  assert.equal(videoStatus({ codec: 'av1', resolution: 1080, fps: 120, bitrateKbps: 6500 }), '1080p120 AV1 · 6.5 Mbit/s');
  const cpu = { codec: 'av1', encodeOn: 'cpu', resolution: 1080, fps: 60, bitrateKbps: 10000 };
  assert.equal(videoStatus(cpu, INVENTORY), '1080p60 H.264 · 10 Mbit/s', 'the CPU: the codec it makes, not the one kept for the GPU');
  assert.equal(videoStatus({ ...cpu, encodeOn: undefined }, INVENTORY), '1080p60 AV1 · 10 Mbit/s');
  assert.equal(audioStatus(null), '');
  assert.equal(audioStatus({ microphone: false, exclusions: [] }), 'Mic off');
  assert.equal(audioStatus({ microphone: true, exclusions: ['Discord.exe'] }), 'Mic on · 1 app left out');
  assert.equal(audioStatus({ microphone: false, exclusions: ['Spotify.exe', 'Discord.exe'] }), 'Mic off · 2 apps left out');
});

// The owner's screenshot (2026-11-14): a window closed since the app's list, on an app before the fix.
const STALE_WINDOW = 'FFmpeg failed: [Parsed_gfxcapture_0 @ 0000021d6b2e0c40] Failed to setup graphics capture for window (0x80070057)\n'
  + '[Parsed_gfxcapture_0 @ 0000021d6b2e0c40] Failed to start WGC thread\n[fc#0 @ 0000021d6b2b9a00] Error configuring filter graph: Generic error in an external library\n'
  + '[enc:av1_nvenc @ 0000021d6b2e3b80] Could not open encoder before EOF\n[out#0/rtsp @ 0000021d6b2b4f00] Nothing was written into output file, because at least one of its streams received no packets.';

test('an FFmpeg failure shows a short line, the log apart', () => {
  const gone = errorView(STALE_WINDOW);
  assert.equal(gone.text, 'The captured window is gone. Pick another source.', 'the window, not the encoder it took down');
  assert.match(gone.log, /^\[Parsed_gfxcapture_0 .*no packets\.$/s, 'the whole log, without the prefix');
  const encoder = errorView('FFmpeg failed: [h264_nvenc @ 0x1] OpenEncodeSessionEx failed: incompatible client key (21)\n[vost#0:0/h264_nvenc @ 0x2] Error while opening encoder');
  assert.match(encoder.text, /^The video encoder \(h264_nvenc\) could not start\./);
  assert.ok(!errorView('FFmpeg failed: Could not open encoder before EOF').text.includes('('), 'no encoder named: none in the line');
  const other = errorView('FFmpeg failed: [rtsp @ 0x1] method SETUP failed: 404 Not Found');
  assert.match(other.text, /^FFmpeg stopped with an error\./);
  assert.equal(other.log, '[rtsp @ 0x1] method SETUP failed: 404 Not Found');
  for (const message of ['The captured window or monitor is gone. Pick another source.', 'Network down.']) {
    assert.deepEqual(errorView(message), { text: message, log: null }, 'the app\'s own lines as they are');
  }
  assert.deepEqual(errorView(undefined), { text: '', log: null });
});

// The page's control socket: hello_ok opens it, a close drops it (page.js `control`).
const HELLO = { type: 'hello_ok' };
const online = (h) => { h.receive(HELLO, ON); return h; };
const ready = () => {
  const h = online(withForm());
  h.receive(stopped(), ON);
  return h;
};
const live = () => {
  const h = online(withForm());
  h.receive(state(), ON);
  return h;
};
const pick = (c, ...keys) => Object.fromEntries(keys.map((k) => [k, c[k]]));

test('controls: Start before the stream, Pause while there is one to pause, End stream with the app', () => {
  const h = ready();
  assert.deepEqual(pick(h.controls(), 'start', 'stop', 'quit', 'rowActions'), { start: true, stop: false, quit: true, rowActions: true });
  h.receive(state(), ON);
  assert.deepEqual(pick(h.controls(), 'start', 'stop', 'quit'), { start: false, stop: true, quit: true });
  h.receive(stopped({ state: 'replay', config: { ...FORM, replay: true, transmit: false } }), ON);
  assert.deepEqual(pick(h.controls(), 'start', 'stop'), { start: false, stop: true }, 'Replay only is running too');
  h.receive(stopped({ state: 'restarting' }), ON);
  assert.equal(h.controls().stop, true);
  h.receive(stopped({ state: 'error', message: 'Network down.' }), ON);
  assert.deepEqual(pick(h.controls(), 'start', 'stop'), { start: true, stop: true }, 'an error can be started again or paused');
});

test('controls: the control socket down turns off Start, Pause, End stream and the rows\' buttons', () => {
  const h = live();
  assert.equal(h.controls().stop, true);
  assert.deepEqual(h.closed(1006).draw.includes('start'), true, 'the Start row is drawn again');
  assert.deepEqual(pick(h.controls(), 'start', 'stop', 'quit', 'rowActions'), { start: false, stop: false, quit: false, rowActions: false });
  assert.deepEqual(h.receive(HELLO, ON).draw, ['room', 'bans'], 'the rows\' buttons come back with the socket');
  assert.deepEqual(h.closed(1006).draw, ['room', 'bans', 'start', 'status', 'stats', 'thumb']);
  h.receive(HELLO, ON);
  assert.deepEqual(pick(h.controls(), 'stop', 'rowActions'), { stop: true, rowActions: true });
});

test('controls: nothing before the socket opens; the app gone turns off all but the rows\' buttons', () => {
  const h = withForm();
  h.receive(stopped(), ON);
  assert.deepEqual(pick(h.controls(), 'start', 'stop', 'quit', 'rowActions'), { start: false, stop: false, quit: false, rowActions: false });
  online(h);
  h.receive(state({ connected: false }), ON);
  assert.deepEqual(pick(h.controls(), 'start', 'stop', 'quit', 'saveReplay', 'clipsFolder', 'rowActions'),
    { start: false, stop: false, quit: false, saveReplay: false, clipsFolder: false, rowActions: true });
});

test('controls: Start waits for the lists and a source that is there', () => {
  const h = online(createHostModel());
  h.receive(stopped(), ON);
  assert.equal(h.controls().start, false, 'no lists yet');
  h.receive(INVENTORY, ON);
  assert.equal(h.controls().start, true);
  h.edit({ ...FORM, source: { type: 'window', id: 'gone' } }, false);
  assert.equal(h.controls().start, false, 'the window closed');
});

test('controls: Save replay while Replay runs; the box that is the only one on stays locked', () => {
  const h = ready();
  assert.deepEqual(pick(h.controls(), 'saveReplay', 'clipsFolder', 'transmit', 'replay'), { saveReplay: false, clipsFolder: true, transmit: true, replay: true });
  h.receive(state({ config: { ...FORM, replay: true } }), ON);
  assert.deepEqual(pick(h.controls(), 'saveReplay', 'transmit', 'replay'), { saveReplay: true, transmit: true, replay: true }, 'both on: either can go');
  h.receive(state({ config: { ...FORM, replay: false } }), ON);
  assert.deepEqual(pick(h.controls(), 'saveReplay', 'transmit', 'replay'), { saveReplay: false, transmit: false, replay: true }, 'Transmit alone stays on');
  h.receive(stopped({ state: 'replay', config: { ...FORM, replay: true, transmit: false } }), ON);
  assert.deepEqual(pick(h.controls(), 'saveReplay', 'transmit', 'replay'), { saveReplay: true, transmit: true, replay: false }, 'Replay only: Replay stays on');
});

test('controls: the page ended turns off the Start row; the rows\' buttons wait for the socket', () => {
  const h = live();
  assert.deepEqual(h.receive({ type: 'ended', reason: 'app_closed' }, ON).draw, ['ended', 'stats', 'preview']);
  assert.deepEqual(pick(h.controls(), 'start', 'stop', 'quit', 'saveReplay', 'rowActions'), { start: false, stop: false, quit: false, saveReplay: false, rowActions: true });
  assert.deepEqual(h.closed(1000), { chime: null, news: null, draw: ['room', 'bans'], reconnect: false }, 'the close after it only turns the rows off');
  assert.equal(h.controls().rowActions, false);
});

test('status: Ready before the first live, Paused after it; Live with the codec on air', () => {
  const h = ready();
  assert.deepEqual(h.status(), { badge: 'stopped', label: 'Ready', text: 'Ready. Click Start.', log: null });
  assert.equal(h.startLabel(), 'Start', 'the Stream has not run yet');
  h.receive(state({ codec: 'av1' }), ON);
  assert.deepEqual(h.status(), { badge: 'live', label: 'Live', text: 'Streaming in AV1', log: null });
  assert.equal(h.startLabel(), 'Resume', 'from the first time on air');
  h.receive(state({ codec: null }), ON);
  assert.equal(h.status().text, 'Streaming', 'no codec yet: no suffix');
  h.receive(stopped(), ON);
  assert.deepEqual(h.status(), { badge: 'stopped', label: 'Paused', text: 'Paused. Click Resume.', log: null });
  assert.equal(h.startLabel(), 'Resume');
  h.receive(stopped({ state: 'restarting' }), ON);
  assert.deepEqual(pick(h.status(), 'badge', 'label', 'text'), { badge: 'restarting', label: 'Restarting', text: 'Restarting…' });
  h.receive(stopped({ state: 'replay', config: { ...FORM, replay: true, transmit: false } }), ON);
  assert.deepEqual(pick(h.status(), 'badge', 'label', 'text'), { badge: 'replay', label: 'Replay active', text: 'Replay active' });
});

test('Replay only is no Stream: after it Start still reads Start, and the state line Ready', () => {
  const h = ready();
  h.receive(stopped({ state: 'replay', config: { ...FORM, replay: true, transmit: false } }), ON);
  h.receive(stopped(), ON);
  assert.deepEqual([h.startLabel(), h.status().label, h.status().text], ['Start', 'Ready', 'Ready. Click Start.']);
});

test('status: an error says the app\'s line, an FFmpeg failure in short with its log apart', () => {
  const h = ready();
  h.receive(stopped({ state: 'error', message: 'Network down.' }), ON);
  assert.deepEqual(h.status(), { badge: 'error', label: 'Error', text: 'Error: Network down.', log: null });
  h.receive(stopped({ state: 'error', message: STALE_WINDOW }), ON);
  assert.equal(h.status().text, 'Error: The captured window is gone. Pick another source.');
  assert.match(h.status().log, /^\[Parsed_gfxcapture_0 /);
});

test('status: the app gone and the server socket gone read Reconnecting, each its own line', () => {
  const h = live();
  h.receive(state({ connected: false, message: 'Network down.' }), ON);
  assert.deepEqual(h.status(), { badge: 'reconnecting', label: 'Reconnecting', text: 'The app lost connection. Waiting for it to return…', log: null }, 'no error text while the app is gone');
  h.receive(state(), ON);
  assert.equal(h.closed(1006).reconnect, true);
  assert.deepEqual(h.status(), { badge: 'reconnecting', label: 'Reconnecting', text: 'Server connection lost. Reconnecting…', log: null });
  h.receive(HELLO, ON);
  h.receive(state({ codec: 'av1' }), ON);
  assert.equal(h.status().text, 'Streaming in AV1', 'back with the next state');
  assert.equal(createHostModel().status().text, 'Server connection lost. Reconnecting…', 'a first connection that fails says so too');
  assert.equal(online(createHostModel()).status(), null, 'connected, no state yet: index.html\'s line stays');
});

test('ended: the reason\'s line; the app\'s own tab closes, others stay; a gone live is Offline', () => {
  const h = live();
  h.receive({ type: 'ended', reason: 'app_closed' }, ON);
  assert.deepEqual(h.status(), { badge: 'ended', label: 'Ended', text: 'Stream ended. You can close this tab.', log: null });
  assert.equal(h.closesTab, true);
  assert.deepEqual(h.receive({ type: 'ended', reason: 'app_closed' }, ON), { chime: null, news: null, draw: [] }, 'ended once');
  const g = live();
  g.receive({ type: 'ended', reason: 'grace_expired' }, ON);
  assert.deepEqual([g.status().text, g.closesTab], ['Stream ended: the app lost connection.', false]);
  const u = live();
  u.receive({ type: 'ended', reason: 'something_new' }, ON);
  assert.equal(u.status().text, 'Stream ended.');
  for (const code of [1000, 4404]) {
    const o = live();
    assert.deepEqual(o.closed(code), { chime: null, news: null, draw: ['room', 'bans', 'ended', 'stats', 'preview'], reconnect: false });
    assert.deepEqual([o.ended, o.live, o.status().label, o.status().text, o.closesTab], [true, false, 'Offline', 'Stream ended or invalid link.', false]);
  }
});

test('stats and thumbnail: kept with their arrival; stats forgotten off air, both with the socket', () => {
  const h = live();
  const sample = { type: 'stats', fps: 60 };
  assert.deepEqual(h.receive(sample, at(5)), { chime: null, news: null, draw: ['stats'] });
  assert.deepEqual(h.stats, { message: sample, at: 5 });
  const still = { type: 'thumbnail', jpeg: 'x' };
  assert.deepEqual(h.receive(still, at(6)).draw, ['thumb']);
  assert.deepEqual(h.thumb, { message: still, at: 6 });
  h.receive(state(), ON);
  assert.notEqual(h.stats, null, 'still on air');
  h.receive(stopped(), ON);
  assert.deepEqual([h.stats, h.thumb], [null, { message: still, at: 6 }], 'off air: the stats go, the still stays');
  h.receive(sample, ON);
  h.closed(1006);
  assert.deepEqual([h.stats, h.thumb], [null, null]);
});

// Issue #38: the README quotes the Host page's own failure lines word for word (the App's are
// app-core's ui_text::documented()).
test('the README quotes the Host page\'s failure lines', () => {
  const readme = readFileSync(new URL('../../README.md', import.meta.url), 'utf8');
  const h = live();
  h.receive(state({ connected: false }), ON);
  const lines = [
    errorView('FFmpeg failed: [Parsed_gfxcapture_0 @ 0] Failed to setup graphics capture for window').text,
    errorView(UNNAMED_FAILED, INVENTORY).text,
    errorView(UNNAMED_FAILED, NO_CPU).text,
    errorView(UNNAMED_FAILED, INVENTORY, CPU_WARNINGS).text,
    encodeOnView(NO_CPU, FORM).why,
    encodeOnView({ ...INVENTORY, encoders: INVENTORY.encoders.filter((e) => e.cpu) }, FORM).why,
    errorView('FFmpeg failed: something else').text,
    createHostModel().status().text,
    h.status().text,
  ];
  const ended = live();
  ended.closed(4404);
  lines.push(ended.status().text);
  for (const line of lines) assert.ok(readme.includes(line), `README.md doesn't quote: ${line}`);
});

test('the Preview pauses with the tab hidden or out of focus, never while the Broadcaster is on the page', () => {
  assert.equal(previewAwayMs(false, true), null);
  assert.equal(previewAwayMs(false, false), 10000, 'visible on another monitor, the game has the focus');
  assert.equal(previewAwayMs(true, false), 5000);
  assert.equal(previewAwayMs(true, true), 5000, 'hidden wins');
});
