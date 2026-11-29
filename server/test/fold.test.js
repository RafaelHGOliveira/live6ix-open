// fold.js without a browser: fake buttons, bodies, <details> and localStorage. The host page's Video,
// Audio and Replay folds are independent (the owner, 2026-11-15: they folded each other like an
// accordion), each remembered; Advanced remembers the host's choice and a redraw never undoes it.
import { test, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { foldCard, foldDetails } from '../public/fold.js';

const store = new Map();
globalThis.localStorage = {
  getItem: (k) => (store.has(k) ? store.get(k) : null),
  setItem: (k, v) => store.set(k, String(v)),
};
beforeEach(() => store.clear());

function element(id) {
  const listeners = {};
  const attrs = {};
  return {
    id, hidden: false, attrs,
    setAttribute(k, v) { attrs[k] = v; },
    getAttribute(k) { return attrs[k] ?? null; },
    addEventListener(t, f) { (listeners[t] ??= []).push(f); },
    append() {},
    click() { for (const f of listeners.click ?? []) f(); },
  };
}
// A <details>: a click on its summary runs the listeners, then toggles (the browser's default action).
function details() {
  const summary = element('summary');
  const d = { open: false, querySelector: () => summary };
  const click = summary.click.bind(summary);
  summary.click = () => { click(); d.open = !d.open; };
  return { d, summary };
}
const group = (name) => { const button = element(`${name}-toggle`), body = element(`${name}-body`); return { button, body, fold: foldCard(button, body, `host-${name}`) }; };
const state = (gs) => gs.map((g) => g.fold.open);

test('Video, Audio and Replay open and fold independently: opening one never folds another', () => {
  const gs = ['video', 'audio', 'replay'].map(group);
  assert.deepEqual(state(gs), [true, true, true]); // open until folded
  for (const g of gs) g.button.click();
  assert.deepEqual(state(gs), [false, false, false]);
  gs[0].button.click();
  assert.deepEqual(state(gs), [true, false, false]);
  gs[1].button.click(); // the owner's repro: the first one used to fold again here
  assert.deepEqual(state(gs), [true, true, false]);
  gs[2].button.click();
  assert.deepEqual(state(gs), [true, true, true]);
  gs[1].button.click();
  assert.deepEqual(state(gs), [true, false, true]);
});

test('a fold draws its state: body hidden, aria-expanded (the chevron), aria-controls', () => {
  const g = group('video');
  assert.equal(g.body.hidden, false);
  assert.equal(g.button.getAttribute('aria-expanded'), 'true');
  assert.equal(g.button.getAttribute('aria-controls'), 'video-body');
  g.button.click();
  assert.equal(g.body.hidden, true);
  assert.equal(g.button.getAttribute('aria-expanded'), 'false');
});

test('each fold is remembered under its own key; one set by an event is not', () => {
  const [video, audio] = ['video', 'audio'].map(group);
  video.button.click();
  assert.equal(store.get('host-video'), 'closed');
  assert.equal(store.has('host-audio'), false);
  audio.fold.set(false, false); // an event folded it, not the host
  assert.equal(store.has('host-audio'), false);
  const again = ['video', 'audio'].map(group);
  assert.deepEqual(state(again), [false, true]);
  assert.equal(again[0].fold.chosen, true);
});

test('page.js wires no fold to another (no accordion)', () => {
  const page = readFileSync(new URL('../public/page.js', import.meta.url), 'utf8');
  assert.ok(!page.includes('groupFolds'), 'page.js still folds the other groups');
  assert.ok(!/\$\('advanced'\)\.open\s*=/.test(page), 'page.js still forces Advanced open');
  const html = readFileSync(new URL('../public/index.html', import.meta.url), 'utf8');
  assert.ok(!/<details[^>]*\sname=/.test(html), 'an exclusive <details name> makes an accordion');
});

test('Advanced: a suggestion opens it until the host chooses; a redraw never undoes the choice', () => {
  const { d, summary } = details();
  const adv = foldDetails(d, 'host-advanced');
  assert.equal(d.open, false);
  adv.suggest(true); // non-default values
  assert.equal(d.open, true);
  summary.click(); // the host folds it
  assert.equal(d.open, false);
  assert.equal(store.get('host-advanced'), 'closed');
  adv.suggest(true); // the next state message redraws the form
  assert.equal(d.open, false);
  summary.click();
  assert.equal(d.open, true);
  assert.equal(store.get('host-advanced'), 'open');
});

test('Advanced: the choice survives a reload, over the suggestion', () => {
  store.set('host-advanced', 'closed');
  const { d } = details();
  d.open = true;
  const adv = foldDetails(d, 'host-advanced');
  assert.equal(d.open, false);
  assert.equal(adv.chosen, true);
  adv.suggest(true);
  assert.equal(d.open, false);
});
