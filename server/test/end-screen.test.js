import { test } from 'node:test';
import assert from 'node:assert/strict';
import { endScreen, END_REASONS } from '../public/end-screen.js';

test('endScreen: an ended Live shows the headline', () => {
  const s = endScreen({ reason: 'app_closed' });
  assert.equal(s.headline, 'Live ended');
  assert.equal(s.title, 'Live ended · Live6ix');
});

test('endScreen: each reason has its line', () => {
  assert.deepEqual(END_REASONS, {
    grace_expired: 'The app lost connection.',
    server_stopped: 'The server restarted.',
    update_required: "The broadcaster's app needs an update.",
  });
  for (const [reason, line] of Object.entries(END_REASONS)) assert.equal(endScreen({ reason }).reason, line);
});

test('endScreen: app_closed, unknown and inherited names have no reason line', () => {
  for (const reason of ['app_closed', 'bogus', 'toString', undefined]) {
    assert.equal(endScreen({ reason }).reason, '');
  }
});

test('endScreen: a bare 1000 close is the End screen without a reason', () => {
  const s = endScreen({ code: 1000 });
  assert.equal(s.headline, 'Live ended');
  assert.equal(s.reason, '');
});

test('endScreen: 4404 has its own headline and title', () => {
  assert.deepEqual(endScreen({ code: 4404 }), {
    headline: "This Live is over or the link doesn't exist", reason: '', title: 'No live · Live6ix',
  });
});

test('endScreen: kick, ban, room full and bad requests look as today', () => {
  for (const code of [4403, 4429, 4400, 4401]) assert.equal(endScreen({ code }), null);
});

test('endScreen: no em dash', () => {
  const all = [endScreen({ reason: 'x' }), endScreen({ code: 4404 }), ...Object.values(END_REASONS).map((r) => ({ headline: r }))];
  for (const s of all) assert.ok(!JSON.stringify(s).includes('—'));
});
