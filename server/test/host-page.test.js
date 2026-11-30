// The host page's markup (index.html), checked without a browser: the form has no fold of its own
// (no Edit, no summary line) and Start, Pause and Save replay sit in the left column above the chat
// (the owner, 2026-11-14). The layout itself is node e2e-layout.mjs's.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { DRAWS } from '../public/host-model.js';

const html = readFileSync(new URL('../public/index.html', import.meta.url), 'utf8');
const page = readFileSync(new URL('../public/page.js', import.meta.url), 'utf8');
const at = (needle) => { const i = html.indexOf(needle); assert.ok(i >= 0, `index.html has no ${needle}`); return i; };
// The slice of index.html from an element's opening tag to its closing one (no nesting of the same tag).
const element = (tag, id) => { const start = at(`<${tag} id="${id}"`); return html.slice(start, html.indexOf(`</${tag}>`, start)); };

test('the form has no Edit button and no summary line', () => {
  for (const id of ['config-edit', 'config-summary', 'config-summary-text']) {
    assert.ok(!html.includes(`id="${id}"`), `index.html still has #${id}`);
    assert.ok(!page.includes(`'${id}'`), `page.js still reads #${id}`);
  }
  assert.ok(!page.includes('data-on-air') && !page.includes('data-folded'), 'page.js still folds the form');
});

test('Start, Pause, Save replay and End stream are in the left column, above the chat, out of the form', () => {
  const form = element('form', 'config');
  const controls = element('div', 'live-controls');
  for (const id of ['start', 'stop', 'replay-save', 'replay-result', 'quit']) {
    assert.ok(controls.includes(`id="${id}"`), `#${id} is not in #live-controls`);
    assert.ok(!form.includes(`id="${id}"`), `#${id} is still in the form`);
  }
  const main = at('class="col col-main"'), side = at('class="col col-side"');
  assert.ok(main < at('id="live-controls"') && at('id="live-controls"') < at('id="host-chat"') && at('id="host-chat"') < side);
});

test('the stop button reads Pause with the two-bar icon; Start\'s label is the model\'s (Start, then Resume)', () => {
  const button = (id) => html.slice(at(`id="${id}"`), html.indexOf('</button>', at(`id="${id}"`)));
  assert.match(button('stop'), /<use href="#i-pause"\/><\/svg>Pause$/);
  assert.ok(html.includes('<symbol id="i-pause"') && !html.includes('i-stop'), 'the sprite still has the stop square');
  assert.match(button('start'), /<span>Start<\/span>$/);
  assert.ok(page.includes("$('start').querySelector('span').textContent = host.startLabel();"), 'page.js does not draw the start label');
});

test('Refresh lists stays in the form, on the Source row', () => {
  const source = html.slice(at('class="group source-group"'), at('id="source-help"'));
  assert.ok(source.includes('id="source"') && source.includes('id="refresh"'));
});

test('an ended live hides Start and Pause with the form', () => {
  assert.match(page, /\$\('config'\)\.hidden = \$\('live-controls'\)\.hidden = true;/);
});

// Issue #28: the room runs in the App, and a Ban matches only the IP and the Browser mark.
test('the room card and the Ban confirmation say a Ban can be dodged by changing network or browser', () => {
  const room = html.slice(at('class="card room"'), html.indexOf('</section>', at('class="card room"')));
  const help = room.match(/<p id="room-help" class="help">([^<]*)<\/p>/);
  assert.ok(help, 'the room card has no help line that always shows');
  assert.match(help[1], /Ban keeps them out for the rest of this live/);
  assert.match(help[1], /changing network or browser gets past it/);
  assert.match(help[1], /reloading the page brings them back/, 'and what a Kick does');
  assert.match(page, /confirm\(`Ban \$\{v\.name\} from this live\?[^`]*changing network or browser gets past it\.`\)/);
});

test('the 16th Viewer reads a plain refusal: the live holds 15', () => {
  assert.match(page, /4429: 'This live is full: 15 viewers at most\. Reload the page later to try again\.'/);
});

test('every card the host model can draw has a drawer in page.js\'s apply', () => {
  const map = page.match(/for \(const card of r\.draw\) \(\{([^}]*)\}\)\[card\]\(\);/);
  assert.ok(map, 'page.js has no apply map');
  const drawers = new Set([...map[1].matchAll(/(\w+):/g)].map((x) => x[1]));
  for (const card of DRAWS) assert.ok(drawers.has(card), `apply has no drawer for '${card}'`);
  const model = readFileSync(new URL('../public/host-model.js', import.meta.url), 'utf8');
  // The lines that build a draw list: each quoted word after `draw:` (or in ENDED and rows) is a card.
  const named = model.split('\n').map((l) => l.match(/(?:draw: |const ENDED = |const rows = \(\) => )\[.*/)?.[0]).filter(Boolean)
    .flatMap((l) => [...l.matchAll(/'(\w+)'/g)].map((y) => y[1]));
  assert.ok(['encoder', 'formAgain', 'room', 'ended'].every((c) => named.includes(c)), 'the scan found the draw lists');
  for (const card of named) assert.ok(DRAWS.includes(card), `host-model.js draws '${card}', missing from DRAWS`);
});
