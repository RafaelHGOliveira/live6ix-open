import { test } from 'node:test';
import assert from 'node:assert/strict';
import { announceLine, rememberedMode, linkLine, callLine } from '../public/announce-line.js';
import { fixture } from './helpers.js';

const st = (o) => ({ type: 'announce_state', available: true, mode: 'chat', status: 'idle', paused: false, chat: null, error: null, ...o });

test('announceLine: every state the page can be in', () => {
  assert.equal(announceLine(st({ mode: 'off' })), '');
  assert.equal(announceLine(st({})), "Announces in your call's chat when the live starts, mentioning everyone in the call.");
  assert.equal(announceLine(st({ status: 'pending' })), 'Announcing…');
  assert.equal(announceLine(fixture('announce_state')), 'Announced in #general chat');
  assert.equal(announceLine(st({ status: 'sent', paused: true, chat: { channel: 'g' } })), 'Announced in #g chat (paused)');
  assert.equal(announceLine(st({ status: 'failed', error: 'not_in_call' })), 'You were not in a Discord call when it tried. Join one, then Try again.');
  assert.equal(announceLine(st({ status: 'failed', error: 'bot_unavailable' })), 'Discord bot unavailable.');
  assert.equal(announceLine(st({ status: 'failed', chat: { channel: 'g', error: 'no_permission' } })), 'No permission to write in #g');
  assert.equal(announceLine(st({ status: 'failed' })), 'Discord bot unavailable.', 'nothing out, no reason');
});

test('announceLine: the chosen text channel (discord-text-channel spec 3.3)', () => {
  const call = fixture('announce_state').call;
  assert.equal(announceLine(st({ call })), 'Announces in #lives when the live starts, mentioning everyone in the call.');
  assert.equal(announceLine(st({ call: { ...call, chosen: null } })), "Announces in your call's chat when the live starts, mentioning everyone in the call.");
  assert.equal(announceLine(st({ call: { status: 'in', channel: 'General', guild: 'Server X' } })), "Announces in your call's chat when the live starts, mentioning everyone in the call.", 'an older bot');
  assert.equal(announceLine(st({ status: 'sent', chat: { channel: 'lives', in: 'text' } })), 'Announced in #lives');
  assert.equal(announceLine(st({ status: 'sent', paused: true, chat: { channel: 'lives', in: 'text' } })), 'Announced in #lives (paused)');
  assert.equal(announceLine(st({ status: 'failed', chat: { channel: 'lives', in: 'text', error: 'refused' } })), 'Discord refused the announce in #lives');
  const markup = '<img src=x onerror=alert(1)>';
  assert.equal(announceLine(st({ call: { ...call, channels: [{ id: call.chosen, name: markup }] } })), `Announces in #${markup} when the live starts, mentioning everyone in the call.`, 'verbatim: the page uses textContent');
});

test('rememberedMode: a saved valid mode, else none, storage may throw', () => {
  assert.equal(rememberedMode({ getItem: () => 'chat' }), 'chat');
  assert.equal(rememberedMode({ getItem: () => 'both' }), null, 'a mode from before the mentions spec: the default');
  assert.equal(rememberedMode({ getItem: () => 'dm' }), null);
  assert.equal(rememberedMode({ getItem: () => 'off' }), 'off', 'off picked and saved is a choice');
  assert.equal(rememberedMode({ getItem: () => 'everyone' }), null);
  assert.equal(rememberedMode({ getItem: () => null }), null);
  assert.equal(rememberedMode({ getItem: () => { throw new Error('blocked'); } }), null);
  assert.equal(rememberedMode(undefined), null);
});

test('linkLine: the last link attempt', () => {
  assert.equal(linkLine(null), '');
  assert.equal(linkLine({ status: 'linked', username: 'tavinho' }), 'Linked as @tavinho.');
  assert.equal(linkLine({ status: 'failed', error: 'login_failed' }), 'Discord login failed.');
  assert.equal(linkLine({ status: 'failed', error: 'bot_unavailable' }), 'Discord bot unavailable.');
});

test('callLine: one line per call status, names verbatim and marked for color', () => {
  assert.deepEqual(callLine(null), []);
  assert.deepEqual(callLine(undefined), [], 'an older server sends no call');
  assert.deepEqual(callLine(fixture('announce_state').call),
    ['The bot sees you in ', { name: 'General', kind: 'channel' }, ' (', { name: 'Server X', kind: 'guild' }, ').']);
  assert.deepEqual(callLine({ status: 'none' }), ['The bot doesn\'t see you in a call. Join a voice channel in a server the bot is in.']);
  assert.deepEqual(callLine({ status: 'unknown' }), ['Can\'t reach the Discord bot.']);
  const markup = '<img src=x onerror=alert(1)>';
  assert.deepEqual(callLine({ status: 'in', channel: markup, guild: 'g' })[1], { name: markup, kind: 'channel' });
});
