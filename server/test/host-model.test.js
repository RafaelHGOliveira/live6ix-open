import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createHostModel, replayStatus, discordStatus, botInviteShown, discordFoldMove, announceFailed, videoStatus, audioStatus, errorView, gameSuggestion } from '../public/host-model.js';
import { partyView, partyStatus, partyUnfolds } from '../public/party.js';
import { GRACE_MS } from '../public/presence.js';

const fixture = (name) => JSON.parse(readFileSync(new URL(`../../docs/protocol/${name}.json`, import.meta.url), 'utf8'));
const ON = { now: 0 };
const at = (now) => ({ now });
const v = (id, name, watching) => ({ id, name, watching });
const viewers = (...list) => ({ type: 'viewers', viewers: list });

// announce_state with the link as given (null: none) and the call as given.
const announce = (link, call = fixture('announce_state').call) => ({ ...fixture('announce_state'), link, call });
const LINKED = { status: 'linked', username: 'tavinho' };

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
const FORM = { source: { type: 'monitor', index: 0 }, codec: 'auto', resolution: 1080, fps: 60, bitrateKbps: 7000, lowerBitrate: true, microphone: false, exclusions: [], transport: 'server' };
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

test('announce_state: Change shows the form until a login answers; a call-only update is no link event', () => {
  const h = createHostModel();
  assert.deepEqual(h.receive(announce(LINKED), ON), { chime: null, news: null, draw: ['announce'] });
  h.changeLink();
  assert.equal(h.link.changing, true);
  h.receive(announce(LINKED, { ...fixture('announce_state').call, channel: 'Other' }), ON);
  assert.equal(h.link.changing, true, 'only the call changed: Change stays open');
  h.loginOpened();
  h.receive(announce(LINKED, { ...fixture('announce_state').call, channel: 'Other' }), ON);
  assert.deepEqual([h.link.changing, h.link.loggingIn], [false, false], 'identical after a login: a same-account re-login');
});

test('announce_state: a call-only update keeps the local note; linked wipes it; failed ends the login only', () => {
  const h = createHostModel();
  h.receive(announce(null), ON);
  h.linkProblem('Allow pop-ups for this site to log in with Discord.');
  h.receive(announce(null, null), ON);
  assert.equal(h.link.note, 'Allow pop-ups for this site to log in with Discord.');
  h.changeLink();
  h.loginOpened();
  assert.equal(h.link.note, null, 'a login opened clears the note');
  h.receive(announce({ status: 'failed', error: 'cancelled' }, null), ON);
  assert.deepEqual([h.link.changing, h.link.loggingIn], [true, false]);
  h.linkProblem('Discord login unavailable.');
  h.receive(announce(LINKED, null), ON);
  assert.deepEqual([h.link.changing, h.link.loggingIn, h.link.note], [false, false, null], 'unlinked → linked closes Change');
  assert.equal(h.announce.link.status, 'linked');
});

test('party: a request that was not there rings once; a resent party rings nothing', () => {
  const h = createHostModel();
  const p = fixture('party');
  assert.deepEqual(h.receive(p, ON), { chime: 'joined', news: null, draw: ['party'] });
  assert.equal(h.receive(p, ON).chime, null);
  assert.equal(h.receive({ ...p, received: [] }, ON).chime, null);
  assert.equal(h.receive(p, ON).chime, 'joined', 'the same Live asking again rings again');
  assert.equal(h.party, p);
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
  assert.deepEqual(h.config, { source: { type: 'monitor', index: 0 }, codec: 'auto', resolution: 1080, fps: 60, bitrateKbps: 7000, bitrateFromTable: true, lowerBitrate: true, microphone: false, exclusions: [], transport: 'server' });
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

test('Effective codec: no config yet is none', () => {
  assert.equal(createHostModel().currentCodec(), null);
});

test('warningLines: the refusal, the app\'s warnings, then the advice for the codec on air', () => {
  const h = withForm();
  h.receive(fixture('count-host'), ON);
  h.receive(state({ config: { ...fixture('state').config, transport: 'server' } }), ON);
  h.receive(fixture('rejected'), ON);
  const [refusal, warning, ...advice] = h.warningLines();
  assert.deepEqual(refusal, [fixture('rejected').message]);
  assert.deepEqual(warning, fixture('state').warnings);
  assert.ok(advice.some((l) => l.includes(' cannot decode AV1. H.264 works for everyone.')));
});

test('warningLines: nothing before anything arrived', () => {
  assert.deepEqual(createHostModel().warningLines(), []);
});

test('count: ingest, server and advice kept; the room redrawn only when an upstream comes or goes', () => {
  const h = createHostModel();
  const c = fixture('count-host');
  assert.deepEqual(h.receive(c, ON), { chime: null, news: null, draw: ['count', 'room', 'stats', 'codecs', 'warnings'] });
  assert.deepEqual([h.watching, h.ingest, h.serverInfo, h.upstream, h.advice], [3, '9.8 Mbit/s', c.server, c.upstream, c]);
  assert.deepEqual(h.receive(c, ON).draw, ['count', 'stats', 'codecs', 'warnings']);
  const older = { ...c, ingestMbps: null, upstream: undefined };
  assert.deepEqual(h.receive(older, ON).draw, ['count', 'room', 'stats', 'codecs', 'warnings']);
  assert.deepEqual([h.ingest, h.upstream], ['—', null]);
});

test('bans: kept as sent', () => {
  const h = createHostModel();
  const bans = [{ id: 'x', name: 'Rui', at: 1, discord: false }];
  assert.deepEqual(h.receive({ type: 'bans', bans }, ON), { chime: null, news: null, draw: ['bans'] });
  assert.equal(h.bans, bans);
});

test('replayStatus: the folded Replay settings say Off, or the minutes and the Save hotkey (issue #87)', () => {
  assert.equal(replayStatus({ replay: false }, false), 'Off');
  assert.equal(replayStatus(null, false), 'Off');
  assert.equal(replayStatus({ replay: true }, false), '5 min · Ctrl+Alt+R');
  assert.equal(replayStatus({ replay: true, replayMinutes: 3, replayHotkey: 'Ctrl+Shift+F9' }, false), '3 min · Ctrl+Shift+F9');
  assert.equal(replayStatus({ replay: true }, true), '5 min · ⌃⌥R');
});

test('videoStatus and audioStatus: the folded Video and Audio groups say what they hold (issue #91)', () => {
  assert.equal(videoStatus(null), '');
  assert.equal(videoStatus({ codec: 'auto', resolution: 1440, fps: 60, bitrateKbps: 8000, transport: 'server' }), '1440p60 · 8 Mbit/s · Server');
  assert.equal(videoStatus({ codec: 'av1', resolution: 1080, fps: 120, bitrateKbps: 6500, transport: 'direct' }), '1080p120 AV1 · 6.5 Mbit/s · P2P');
  assert.equal(audioStatus(null), '');
  assert.equal(audioStatus({ microphone: false, exclusions: [] }), 'Mic off');
  assert.equal(audioStatus({ microphone: true, exclusions: ['Discord.exe'] }), 'Mic on · 1 app left out');
  assert.equal(audioStatus({ microphone: false, exclusions: ['Spotify.exe', 'Discord.exe'] }), 'Mic off · 2 apps left out');
});

test('discordStatus: the folded Discord card says where the link and the call stand (issue #88)', () => {
  const linked = { configured: true, login: true, available: true, mode: 'off' };
  const call = { status: 'in', channel: 'gaming', guild: 'Os Manos', guildId: '1', channels: [{ id: '2', name: 'lives' }], chosen: null };
  assert.deepEqual(discordStatus({ configured: false }, null), []);
  assert.deepEqual(discordStatus({ configured: true, login: false, available: false }, null), ['Login isn\'t set up']);
  assert.deepEqual(discordStatus({ configured: true, login: true, available: false }, null), ['Not linked']);
  assert.deepEqual(discordStatus(linked, null), ['Linked']);
  assert.deepEqual(discordStatus(linked, { status: 'none' }), ['Linked']);
  assert.deepEqual(discordStatus(linked, call), ['Linked', ' · in ', { name: '#gaming', kind: 'channel' }, ' on ', { name: 'Os Manos', kind: 'guild' }]);
  assert.deepEqual(discordStatus({ ...linked, mode: 'chat' }, call).at(-1), ' · announcing in Call chat');
  assert.deepEqual(discordStatus({ ...linked, mode: 'chat' }, { ...call, chosen: '2' }).at(-1), ' · announcing in #lives');
});

test('botInviteShown: "Add the bot to a server" only while the bot sees the broadcaster in no server', () => {
  const linked = { configured: true, login: true, available: true };
  const inCall = { status: 'in', channel: 'Assemble 00', guild: 'The Pickles Bay', guildId: '1', channels: [], chosen: null };
  assert.equal(botInviteShown(null), false);
  assert.equal(botInviteShown({ configured: true, login: false, available: false, call: null }), false, 'no client ID: no invite link');
  assert.equal(botInviteShown({ configured: true, login: true, available: false, call: null }), true, 'not linked');
  assert.equal(botInviteShown({ ...linked, call: null }), true, 'linked, no answer from the bot yet');
  assert.equal(botInviteShown({ ...linked, call: { status: 'none' } }), true, 'linked, the bot sees no call');
  assert.equal(botInviteShown({ ...linked, call: { status: 'unknown' } }), true, 'linked, the bot unreachable');
  assert.equal(botInviteShown({ ...linked, call: inCall }), false, 'linked, the bot is in the call\'s server');
  assert.equal(botInviteShown({ ...linked, call: { status: 'in', channel: 'General', guild: 'Old' } }), false, 'an older bot, still in the server');
  assert.equal(botInviteShown({ ...linked, call: inCall }, true), true, '"Change" pressed: the login form, as not linked');
});

test('partyStatus: the folded Party card says what is going on (issue #88)', () => {
  const m = (id, name) => ({ id, name, link: `https://x/${id}` });
  assert.equal(partyStatus(partyView(null)), 'No party');
  assert.equal(partyStatus(partyView({ members: [], sent: { id: 'a', name: 'Ana' }, received: [] })), 'Waiting for Ana…');
  assert.equal(partyStatus(partyView({ members: [], sent: null, received: [m('a', 'Ana')] })), '1 request');
  assert.equal(partyStatus(partyView({ members: [], sent: null, received: [m('a', 'Ana'), m('c', 'Caio')] })), '2 requests');
  assert.equal(partyStatus(partyView({ members: [m('b', 'Bruno')], sent: null, received: [] })), 'With Bruno');
  assert.equal(partyStatus(partyView({ members: [m('b', 'Bruno'), m('c', 'Caio'), m('d', 'Duda')], sent: null, received: [] })), 'With Bruno and 2 more');
});

test('discordFoldMove: open while not linked, folded once linked, until the host chooses; a failure opens it once (issue #88)', () => {
  const ok = { linked: true, failed: false };
  assert.equal(discordFoldMove(null, { linked: false, failed: false }, false), 'open');
  assert.equal(discordFoldMove(null, ok, false), 'fold');
  assert.equal(discordFoldMove({ linked: false, failed: false }, ok, false), 'fold'); // the login finished
  assert.equal(discordFoldMove(ok, ok, false), null); // a resent or call-only state changes nothing
  assert.equal(discordFoldMove(ok, { linked: false, failed: false }, false), 'open'); // Change, or unlinked
  assert.equal(discordFoldMove(null, ok, true), null); // the host's click wins
  assert.equal(discordFoldMove(ok, { linked: true, failed: true }, true), 'open');
  // Opened by a failure, the next state (a call update, Try again's pending) doesn't fold it back.
  assert.equal(discordFoldMove({ linked: true, failed: true }, { linked: true, failed: true }, false), null);
  assert.equal(discordFoldMove({ linked: true, failed: true }, ok, false), null);
});

test('announceFailed: the bot failed, or Discord refused the message (issue #88)', () => {
  assert.equal(announceFailed({ status: 'failed', error: 'not_in_call' }), true);
  assert.equal(announceFailed({ status: 'sent', chat: { channel: 'lives', in: 'text', error: 'no_permission' } }), true);
  assert.equal(announceFailed({ status: 'sent', chat: { channel: 'lives', in: 'text' } }), false);
  assert.equal(announceFailed({ status: 'pending' }), false);
  assert.equal(announceFailed(fixture('announce_state')), false);
});

test('partyUnfolds: a new request after the first party message (issue #88)', () => {
  const r = (id) => ({ id, name: id, link: `https://x/${id}` });
  const empty = { members: [], sent: null, received: [] };
  assert.equal(partyUnfolds(null, { ...empty, received: [r('a')] }), false);
  assert.equal(partyUnfolds(empty, { ...empty, received: [r('a')] }), true);
  assert.equal(partyUnfolds({ ...empty, received: [r('a')] }, { ...empty, received: [r('a')] }), false);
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
  h.receive(fixture('party'), ON);
  assert.deepEqual(h.closed(1006).draw, ['room', 'bans', 'party', 'start', 'status', 'stats', 'thumb'], 'Accept and Decline too, once a party arrived');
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
  assert.deepEqual(h.receive({ type: 'ended', reason: 'app_closed' }, ON).draw, ['ended', 'stats', 'preview', 'announce']);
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
  h.receive({ type: 'ended', reason: 'replaced' }, ON);
  assert.deepEqual(h.status(), { badge: 'ended', label: 'Ended', text: 'Stream ended: the broadcaster opened a new one. You can close this tab.', log: null });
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
    assert.deepEqual(o.closed(code), { chime: null, news: null, draw: ['room', 'bans', 'ended', 'stats', 'preview', 'announce'], reconnect: false });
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

test('the game chip (issue #94)', () => {
  const wow = { id: '123', name: 'World of Warcraft', exes: ['wow.exe'] };
  const inventory = { ...INVENTORY, games: [wow, { id: 'lol', name: 'League of Legends', exes: ['League of Legends.exe'] }], windows: [{ id: '0x1', title: 'WoW', exe: 'Wow.EXE' }, { id: '0x2', title: 'n', exe: 'notepad.exe' }] };
  const config = (source) => ({ source });
  const off = { state: 'stopped' };
  assert.deepEqual(gameSuggestion(inventory, config({ type: 'monitor', index: 0 }), off), { id: '123', name: 'World of Warcraft', text: 'Stream World of Warcraft?' });
  assert.deepEqual(gameSuggestion(inventory, config({ type: 'window', id: '0x2' }), { state: 'error' })?.id, '123', 'another window: still offered');
  assert.equal(gameSuggestion(inventory, config({ type: 'monitor', index: 0 }), { state: 'streaming' }), null, 'on air');
  assert.equal(gameSuggestion(inventory, config({ type: 'monitor', index: 0 }), { state: 'restarting' }), null);
  assert.equal(gameSuggestion(inventory, config({ type: 'monitor', index: 0 }), { state: 'replay' }), null);
  assert.equal(gameSuggestion(inventory, config({ type: 'game', id: '123' }), off), null, 'already the source');
  assert.equal(gameSuggestion(inventory, config({ type: 'window', id: '0x1' }), off), null, "a window of the game, the exe in another case");
  assert.equal(gameSuggestion({ ...inventory, games: [] }, config({ type: 'monitor', index: 0 }), off), null);
  assert.equal(gameSuggestion(INVENTORY, null, off), null);
  const long = { ...inventory, games: [{ id: '9', name: 'x'.repeat(24) }] };
  assert.equal(gameSuggestion(long, config({ type: 'monitor', index: 0 }), off).text, `Stream ${'x'.repeat(24)}?`, '24 stays whole');
  const longer = { ...inventory, games: [{ id: '9', name: `${'x'.repeat(23)}🎮y` }] };
  assert.equal(gameSuggestion(longer, config({ type: 'monitor', index: 0 }), off).text, `Stream ${'x'.repeat(23)}…?`);
});
