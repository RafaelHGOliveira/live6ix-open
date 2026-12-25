// The host page's markup (index.html), checked without a browser: the form has no fold of its own
// (no Edit, no summary line) and Start, Pause and Save replay sit in the left column above the chat
// (the owner, 2026-11-14). The layout itself is node e2e-layout.mjs's.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { DRAWS, reachLines, roomGroups, createHostModel } from '../public/host-model.js';
import { UNREACHABLE_TEXT } from '../public/whep.js';
import { fixture } from './helpers.js';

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

test('Encode on leads the Video fields, GPU first, and its help states both bitrate limits of the CPU', () => {
  const video = html.slice(at('id="video-body"'), at('id="advanced"'));
  assert.ok(video.indexOf('id="encode-on"') >= 0 && video.indexOf('id="encode-on"') < video.indexOf('id="codec"'), 'Encode on is not before Codec');
  assert.match(video, /<span class="label">Encode on<\/span><select id="encode-on" aria-describedby="encode-on-why encode-on-help"><option value="gpu">GPU<\/option><option value="cpu">CPU<\/option><\/select>/);
  const help = video.match(/<p id="encode-on-help" class="help static" aria-live="polite">([^<]*)<\/p>/)?.[1];
  assert.equal(help, 'On the CPU the codec is H.264, a bitrate change on air reconnects the Viewers, and the App can\'t lower the bitrate by itself.');
  assert.ok(video.includes(`title="${help}"`), 'the desktop hides a static line: the field\'s title says it');
  assert.ok(page.includes("$('encode-on-help').classList.toggle('static', !host.onCpu);"), 'page.js does not keep the line up on the CPU');
  assert.match(page, /const fields = \[[^\]]*'encode-on'/, 'a change of the field is not sent');
});

test('Encode on locked: the select is off with its reason on the page, and the form sends the saved choice', () => {
  const why = at('<p id="encode-on-why" class="help" hidden></p>'); // never .static: the desktop would hide it
  assert.ok(at('id="video-toggle"') < why && why < at('id="video-body"'), 'the reason is not beside Video\'s heading, right above the field');
  assert.ok(page.includes("$('encode-on').disabled = !!encodeOn.why;"), 'page.js does not lock the select');
  assert.ok(page.includes("$('encode-on-why').textContent = encodeOn.why;"), 'page.js does not write the reason');
  assert.ok(page.includes("$('encode-on-why').hidden = encodeOn.hidden || !encodeOn.why;"), 'page.js does not show the reason');
  assert.ok(page.includes("encodeOn: encodeOnField(inventory, $('encode-on').value),"), 'readForm sends the side a locked select shows');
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

test('the Reach text sits in the link card, under the link, from the App\'s reach message', () => {
  const card = html.slice(at('class="card link-card"'), at('id="live-controls"'));
  assert.ok(card.indexOf('id="link"') < card.indexOf('<p id="reach"'), 'the Reach text is under the link');
  assert.ok(!card.includes('lan-link'), 'no LAN link line (issue #63)');
  assert.ok(page.includes("$('reach').textContent = lines.text;") && page.includes('const lines = reachLines(m);'), 'page.js does not draw the Reach text');
  assert.ok(page.includes("$('link').value = lines.link;"), 'page.js does not fill the link field from the Reach');
  const reach = fixture('reach');
  assert.equal(reach.text, 'Only people on this Wi-Fi can watch');
  assert.equal(reach.links.find((l) => l.path === 'lan').url, fixture('link').url, 'the LAN link is the link field\'s');
  assert.deepEqual(reachLines(reach), { text: 'Only people on this Wi-Fi can watch', step: 'Send the link to people on this Wi-Fi. To reach friends elsewhere, try again from another internet connection.', link: fixture('link').url }, 'no internet Path: the LAN link is the one to send');
});

// Issue #63: while the App checks who can watch, no link at all, not even the LAN's.
test('while the checks run the link field is empty and Copy copies nothing', () => {
  const reach = fixture('reach-checking');
  assert.deepEqual(reachLines(reach), { text: 'Checking who can watch…', step: '', link: '' });
  assert.ok(page.includes("if (!$('link').value) return;"), 'Copy acts on an empty field');
  // A reload replays the kept `link` (a LAN one from before) and then `reach`: only `reach` may
  // fill the field, or the old link shows beside "Checking who can watch…".
  assert.ok(!/m\.type === 'link'/.test(page), 'page.js fills the link field from `link` too');
});

// Issue #34: the core's reach::Scope gives each Reach text its next step; the page shows it as sent.
test('the next step sits under the Reach text, word for word from the App\'s reach message', () => {
  const card = html.slice(at('class="card link-card"'), at('id="live-controls"'));
  assert.ok(card.indexOf('<p id="reach"') < card.indexOf('<p id="reach-step"'), 'the next step is under the Reach text');
  assert.ok(page.includes("$('reach-step').textContent = lines.step;"), 'page.js does not draw the next step');
  assert.deepEqual([fixture('reach'), fixture('reach-mapped')].map((m) => [m.text, reachLines(m).step]), [
    ['Only people on this Wi-Fi can watch', 'Send the link to people on this Wi-Fi. To reach friends elsewhere, try again from another internet connection.'],
    ['Friends anywhere can watch', 'Copy the link and send it to your friends.'],
  ]);
});

test('the link card says who has the link can find out the IP address, as the README does', () => {
  const card = html.slice(at('class="card link-card"'), at('id="live-controls"'));
  const line = card.match(/<p id="link-ip" class="help">(.+)<\/p>/)?.[1];
  assert.equal(line, 'Anyone with the link can find out your IP address. Send it only to people you trust.');
  assert.ok(readFileSync(new URL('../../README.md', import.meta.url), 'utf8').includes(line), 'README.md doesn\'t quote it');
});

test('the Viewer gate says the host can find out the Viewer\'s IP address', () => {
  const gate = html.slice(at('id="gate"'), at('id="viewer"'));
  const line = gate.match(/<p id="gate-ip" class="help">(.+)<\/p>/)?.[1];
  assert.equal(line, 'The video comes straight from the host\'s PC, so the host can find out your IP address. Other viewers can\'t.');
});

test('no Reach text, next step or connection message sends anyone to the router or UPnP', () => {
  const whep = readFileSync(new URL('../public/whep.js', import.meta.url), 'utf8');
  const reach = [fixture('reach'), fixture('reach-mapped'), fixture('reach-ipv6')].flatMap((m) => [m.text, m.step]);
  for (const [name, text] of [['index.html', html], ['page.js', page], ['whep.js', whep], ['the reach fixtures', reach.join(' ')]]) {
    assert.ok(!/upnp|router/i.test(text), `${name} mentions the router or UPnP`);
  }
  assert.ok(!/upnp|router/i.test(UNREACHABLE_TEXT));
});

test('the Room shows each Viewer as watching, connecting or couldn\'t connect directly', () => {
  const room = html.slice(at('id="room-title"'), at('id="room-banned"'));
  const label = (id) => room.match(new RegExp(`id="${id}-label">([^<]*)</span>`))?.[1];
  assert.deepEqual(['room-watching', 'room-connecting', 'room-unreachable'].map((id) => [room.indexOf(`id="${id}"`) >= 0, label(id)]), [[true, 'Watching'], [true, 'Connecting'], [true, 'Couldn\'t connect directly']]);
  assert.ok(page.includes('roomGroups(list)'), 'page.js does not draw the Room from roomGroups');
  const names = (g) => Object.fromEntries(Object.entries(g).map(([k, list]) => [k, list.map((v) => v.name)]));
  assert.deepEqual(names(roomGroups(fixture('viewers').viewers)), { watching: ['Dalua', 'tavinho'], connecting: ['Viewer'], unreachable: ['Bia'] });
  assert.deepEqual(names(roomGroups([{ id: 'a', name: 'Old', watching: false }, { id: 'b', name: 'Older', watching: true }])), { watching: ['Older'], connecting: ['Old'], unreachable: [] }, 'an App without `state`');
});

test('the mark comes with the viewers message that carries it: the Room draws at once', () => {
  const host = createHostModel();
  host.receive({ type: 'viewers', viewers: [{ id: 'a', name: 'Ana', watching: false, state: 'connecting' }] }, { now: 0 });
  const held = host.receive({ type: 'viewers', viewers: [{ id: 'a', name: 'Ana', watching: false, state: 'unreachable' }] }, { now: 100 });
  assert.ok(held.draw.includes('room'), 'drawn on this message, not later');
  assert.deepEqual(roomGroups(host.room).unreachable.map((v) => v.name), ['Ana']);
});

test('on the Mapped path the link field holds the internet link only', () => {
  const reach = fixture('reach-mapped');
  assert.equal(reach.text, 'Friends anywhere can watch');
  assert.deepEqual(reach.tried, ['mapped']);
  assert.equal(reach.links[0].url, 'http://203.0.113.7:8190/abcdefghijklmnopqrstuvwxyz', 'the App\'s `link` is the first one: the internet\'s');
  assert.deepEqual(reachLines(reach), { text: 'Friends anywhere can watch', step: 'Copy the link and send it to your friends.', link: 'http://203.0.113.7:8190/abcdefghijklmnopqrstuvwxyz' });
});

test('on the IPv6 path, tried after the Mapped one, the link field holds the IPv6 link only', () => {
  const reach = fixture('reach-ipv6');
  assert.equal(reach.text, 'Friends anywhere can watch');
  assert.deepEqual(reach.tried, ['mapped', 'ipv6'], 'Mapped first, then IPv6');
  assert.equal(reach.links[0].url, 'http://[2804:14c:5b80::1a2b]:8190/abcdefghijklmnopqrstuvwxyz', 'the App\'s `link` is the first one: the IPv6 one');
  assert.deepEqual(reachLines(reach), { text: 'Friends anywhere can watch', step: 'Copy the link and send it to your friends.', link: 'http://[2804:14c:5b80::1a2b]:8190/abcdefghijklmnopqrstuvwxyz' });
});

test('the Host page has no setting for the STUN servers: they come from config.json', () => {
  for (const text of [html, page]) assert.ok(!/stun/i.test(text), 'a STUN setting on the Host page');
});
