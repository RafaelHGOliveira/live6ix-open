import { test } from 'node:test';
import assert from 'node:assert/strict';
import { initialPresence, settle, offAir, appendLog, removed, GRACE_MS, MAX_LOG } from '../public/presence.js';

const v = (id, name, watching) => ({ id, name, watching });
const text = (lines) => lines.map((l) => `${l.name} ${l.action}`);

// A host page over time: see(list, live, t) feeds a viewers list (or a tick, with list omitted);
// the lines it returns are the ones that settled at t.
function host(first, live = true) {
  let p = initialPresence();
  let current = first;
  let chime = null; // the last see()'s
  const see = (list, isLive = live, t = 0) => {
    if (list) current = list;
    const r = settle(p, current, isLive, t);
    p = r.presence;
    chime = r.chime;
    return text(r.lines);
  };
  see(first, live, 0);
  return { see, stop: () => { p = offAir(p, current); }, get presence() { return p; }, get chime() { return chime; } };
}
const after = (t) => t + GRACE_MS;

test('the first list after the page loads is only the baseline', () => {
  const h = host([v('a', 'Dalua', true)]);
  assert.deepEqual(h.see(undefined, true, after(0)), []);
});

test('arrivals, watching changes and departures, once they last the grace', () => {
  const h = host([]);
  assert.deepEqual(h.see([v('a', 'Dalua', false), v('b', 'Rui', true)], true, 1000), [], 'not yet');
  assert.deepEqual(h.see(undefined, true, after(1000)), ['Dalua opened the page', 'Rui started watching']);
  h.see([v('a', 'Dalua', true), v('b', 'Rui', true)], true, 20000);
  assert.deepEqual(h.see(undefined, true, after(20000)), ['Dalua started watching']);
  h.see([v('a', 'Dalua', false), v('b', 'Rui', true)], true, 40000);
  assert.deepEqual(h.see(undefined, true, after(40000)), ['Dalua stopped watching']);
  h.see([v('b', 'Rui', true)], true, 60000);
  assert.deepEqual(h.see(undefined, true, after(60000)), ['Dalua left']);
});

test('a line carries the time of the change, not of the grace', () => {
  let p = settle(initialPresence(), [], true, 0).presence;
  p = settle(p, [v('a', 'Dalua', true)], true, 5000).presence;
  const { lines } = settle(p, [v('a', 'Dalua', true)], true, after(5000));
  assert.deepEqual(lines, [{ name: 'Dalua', action: 'started watching', at: 5000 }]);
});

test('the chime rings with the lines that change who watches, rising for one who starts', () => {
  const h = host([v('z', 'Bia', false)]);
  h.see([v('z', 'Bia', false), v('a', 'Dalua', true)], true, 1000);
  assert.equal(h.chime, null, 'not before the grace');
  h.see(undefined, true, after(1000));
  assert.equal(h.chime, true, 'arrived watching');
  h.see([v('z', 'Bia', false), v('a', 'Dalua', false)], true, 20000);
  h.see(undefined, true, after(20000));
  assert.equal(h.chime, false, 'stopped watching');
  h.see([v('z', 'Bia', true), v('a', 'Dalua', false)], true, 40000);
  h.see(undefined, true, after(40000));
  assert.equal(h.chime, true, 'started watching');
  h.see([v('z', 'Bia', true)], true, 60000);
  h.see(undefined, true, after(60000));
  assert.equal(h.chime, null, 'one who only had the page open left');
  h.see([v('c', 'Ana', false), v('z', 'Bia', true)], true, 80000);
  h.see(undefined, true, after(80000));
  assert.equal(h.chime, null, 'one who only opened the page');
  h.see([v('c', 'Ana', false)], true, 100000);
  h.see(undefined, true, after(100000));
  assert.equal(h.chime, false, 'one who was watching left');
});

test('the chime is silent where the log is: a blip, and the viewers coming back with the stream', () => {
  const on = [v('a', 'Dalua', true), v('b', 'Rui', true)];
  const h = host(on);
  h.see([v('b', 'Rui', true)], true, 1000);
  h.see(on, true, 3000);
  h.see(undefined, true, after(3000));
  assert.equal(h.chime, null, 'a WHEP or socket blip');
  h.stop();
  h.see([v('a', 'Dalua', false), v('b', 'Rui', false)], false, 10000);
  h.see(undefined, false, after(10000));
  h.see(on, true, 30000);
  h.see(undefined, true, after(30000));
  assert.equal(h.chime, null, 'Start or a codec change brings them back');
});

test('a rename makes no line', () => {
  const h = host([v('a', 'Dalua', true)]);
  h.see([v('a', 'Dalua R', true)], true, 1000);
  assert.deepEqual(h.see(undefined, true, after(1000)), []);
});

test('a control-socket blip inside the grace makes no line: gone and back, or off and on', () => {
  const h = host([v('a', 'Dalua', true), v('b', 'Rui', true)]);
  assert.deepEqual(h.see([v('b', 'Rui', true)], true, 1000), [], 'the server noticed the close first');
  assert.deepEqual(h.see([v('b', 'Rui', false), v('a', 'Dalua', true)], true, 3000), [], 'a back, b off WHEP');
  assert.deepEqual(h.see([v('b', 'Rui', true), v('a', 'Dalua', true)], true, 5000), [], 'b back');
  assert.deepEqual(h.see(undefined, true, after(5000)), []);
});

test('the host socket reconnecting keeps what it knew: a baseline without the viewers yet is no news', () => {
  const h = host([v('a', 'Dalua', true)]);
  assert.deepEqual(h.see([], true, 1000), [], 'the first list after the host reconnected');
  assert.deepEqual(h.see([v('a', 'Dalua', true)], true, 2500), [], 'the viewer reconnected too');
  assert.deepEqual(h.see(undefined, true, after(2500)), []);
});

test('Stop and Start: the stream taking viewers off and back makes no line', () => {
  const on = [v('a', 'Dalua', true), v('b', 'Rui', true)];
  const off = [v('a', 'Dalua', false), v('b', 'Rui', false)];
  const h = host(on);
  h.stop();
  assert.deepEqual(h.see(off, false, 1000), []);
  assert.deepEqual(h.see(undefined, false, after(1000)), [], 'off air: watching changes are the stream');
  h.see([v('a', 'Dalua', true), v('b', 'Rui', false)], true, 30000);
  assert.deepEqual(h.see(undefined, true, after(30000)), [], 'Dalua returns with the stream');
  h.see([v('a', 'Dalua', false), v('b', 'Rui', false)], true, 60000);
  assert.deepEqual(h.see(undefined, true, after(60000)), ['Dalua stopped watching'], 'later, a real stop');
  h.stop();
  h.see([...off, v('c', 'Ana', false)], false, 90000);
  assert.deepEqual(h.see(undefined, false, after(90000)), ['Ana opened the page'], 'arrivals log off air too');
});

test('a viewer that drops off WHEP just before the host sees the stream go off air: no line', () => {
  const h = host([v('a', 'Dalua', true)]);
  h.see([v('a', 'Dalua', false)], true, 1000); // the viewer's restarting came first
  h.stop();
  assert.deepEqual(h.see(undefined, false, after(1000)), []);
  h.see([v('a', 'Dalua', true)], true, 20000);
  assert.deepEqual(h.see(undefined, true, after(20000)), [], 'and its return is no news');
});

test('two restarts in a row: whoever is still expected back stays expected', () => {
  const on = [v('a', 'Dalua', true), v('b', 'Rui', true)];
  const off = [v('a', 'Dalua', false), v('b', 'Rui', false)];
  const h = host(on);
  h.stop();
  h.see(off, false, 1000);
  h.see(undefined, false, after(1000));
  h.see(undefined, true, 20000); // live again for a moment
  h.stop(); // the second restart before anyone returned
  h.see(on, true, 40000);
  assert.deepEqual(h.see(undefined, true, after(40000)), [], 'both return with the stream');
});

test('a viewer who leaves is forgotten from the ones expected back', () => {
  const h = host([v('a', 'Dalua', true)]);
  h.stop();
  h.see([], false, 1000);
  assert.deepEqual(h.see(undefined, false, after(1000)), ['Dalua left']);
  assert.equal(h.presence.back.has('a'), false);
});

test('the log keeps the newest lines first, at most 10', () => {
  assert.deepEqual(appendLog([], [{ name: 'a' }, { name: 'b' }]).map((l) => l.name), ['b', 'a']);
  let log = [];
  for (let i = 0; i < 12; i++) log = appendLog(log, [{ name: `v${i}` }]);
  assert.equal(log.length, MAX_LOG);
  assert.equal(log[0].name, 'v11');
  assert.equal(log.at(-1).name, 'v2');
});

test('a removed tab leaves without a line or a chime, and is forgotten once gone', () => {
  let r = settle(initialPresence(), [v('a', 'Dalua', true), v('b', 'Ana', true)], true, 0);
  let p = removed(r.presence, 'a');
  r = settle(p, [v('a', 'Dalua', true), v('b', 'Ana', true)], true, 1000); // still listed for a moment
  assert.deepEqual(r.lines, []);
  r = settle(r.presence, [v('b', 'Ana', true)], true, 2000);
  r = settle(r.presence, [v('b', 'Ana', true)], true, 2000 + GRACE_MS);
  assert.deepEqual(r.lines, []);
  assert.equal(r.chime, null);
  assert.equal(r.presence.removed.size, 0);
  assert.equal(r.presence.settled.has('a'), false);
  p = removed(r.presence, 'b');
  r = settle(p, [], true, 3000 + GRACE_MS);
  assert.deepEqual(r.lines, [], 'gone at once: no line either');
});

test('a tab removed before the first list is silent too', () => {
  const p = removed(initialPresence(), 'a');
  let r = settle(p, [v('a', 'Dalua', true)], true, 0); // the baseline
  r = settle(r.presence, [], true, 1000);
  r = settle(r.presence, [], true, 1000 + GRACE_MS);
  assert.deepEqual(r.lines, []);
});

test('a tab removed within its first seconds (never settled) is forgotten once gone', () => {
  let r = settle(initialPresence(), [], true, 0);
  r = settle(r.presence, [v('n', 'Novo', true)], true, 1000); // joined, not settled yet
  r = settle(removed(r.presence, 'n'), [v('n', 'Novo', true)], true, 2000);
  r = settle(r.presence, [], true, 3000);
  r = settle(r.presence, [], true, 3000 + GRACE_MS);
  assert.deepEqual(r.lines, []);
  assert.equal(r.presence.removed.size, 0, 'no id kept forever');
  assert.equal(r.presence.since.has('n'), false);
});
