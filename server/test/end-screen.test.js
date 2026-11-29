import { test } from 'node:test';
import assert from 'node:assert/strict';
import { endScreen, END_REASONS } from '../public/end-screen.js';

const S = 'abcdefghij';
const own = { id: S, title: 'Mine' };
const other = { id: 'klmnopqrst', title: 'Other' };

test('endScreen: a Live that is alone ends with the headline, lives empty or never received', () => {
  for (const lives of [[], null, undefined, [own]]) {
    const s = endScreen({ reason: 'app_closed' }, lives, S);
    assert.equal(s.headline, 'Live ended');
    assert.equal(s.title, 'Live ended · Live6ix');
  }
});

test('endScreen: each reason has its line', () => {
  assert.deepEqual(END_REASONS, {
    grace_expired: 'The app lost connection.',
    replaced: 'The broadcaster opened a new one.',
    server_stopped: 'The server restarted.',
    ended_by_admin: 'Ended by the server admin.',
    update_required: "The broadcaster's app needs an update.",
  });
  for (const [reason, line] of Object.entries(END_REASONS)) assert.equal(endScreen({ reason }, [], S).reason, line);
});

test('endScreen: app_closed, invite_revoked, unknown and inherited names have no reason line', () => {
  for (const reason of ['app_closed', 'invite_revoked', 'bogus', 'toString', undefined]) {
    assert.equal(endScreen({ reason }, [], S).reason, '');
  }
});

test('endScreen: a bare 1000 close is the End screen without a reason', () => {
  const s = endScreen({ code: 1000 }, null, S);
  assert.equal(s.headline, 'Live ended');
  assert.equal(s.reason, '');
});

test('endScreen: 4404 has its own headline and title, whatever the list', () => {
  for (const lives of [null, [], [own, other]]) {
    assert.deepEqual(endScreen({ code: 4404 }, lives, S), {
      headline: "This Live is over or the link doesn't exist", reason: '', title: 'No live · Live6ix',
    });
  }
});

test('endScreen: with other Lives listed, today\'s overlay line stays', () => {
  assert.equal(endScreen({ reason: 'grace_expired' }, [other], S), null);
  assert.equal(endScreen({ reason: 'app_closed' }, [own, other], S), null);
  assert.equal(endScreen({ code: 1000 }, [other], S), null);
});

test('endScreen: kick, ban, room full and bad requests look as today', () => {
  for (const code of [4403, 4429, 4400, 4401]) {
    for (const lives of [null, [], [other]]) assert.equal(endScreen({ code }, lives, S), null);
  }
});

test('endScreen: no em dash', () => {
  const all = [endScreen({ reason: 'x' }, [], S), endScreen({ code: 4404 }, [], S), ...Object.values(END_REASONS).map((r) => ({ headline: r }))];
  for (const s of all) assert.ok(!JSON.stringify(s).includes('—'));
});
