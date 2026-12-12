// The Punched path's page side (issue #33): the fragment, the encryption the App shares, the Nostr
// events, the signaling over relays (a fake relay here; the App's side is tested against a local
// relay in app-core), and the static build GitHub Pages serves.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, normalize } from 'node:path';
import { schnorr } from '../public/noble-secp256k1.js';
import { KIND, VERSION, TAG, RESEND_MS, RECONNECT_MS, VERSION_CODE, parseFragment, takeFragment, seal, open, roomTag, unb64url, b64url, nostrEvent, newSecretKey, publicKey, relayPool, rendezvous, mediaPost, hex } from '../public/rendezvous.js';
import { build, liveManifest, rendezvousHtml } from '../../scripts/build-rendezvous.mjs';
import { fixture } from './helpers.js';

const SECRET = 'abcdefghijklmnopqrstuvwxyz';
const KEY = 'AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8';

test('the vendored noble-secp256k1 is @noble/secp256k1 3.2.0\'s index.js, unchanged', () => {
  const file = readFileSync(new URL('../public/noble-secp256k1.js', import.meta.url));
  assert.equal(createHash('sha256').update(file).digest('hex'), 'ba5aadb469e9208f2da1c9878ab6bb93d2c894f84e6c7ebf9dbf9462741b9fb7');
  assert.match(file.toString('utf8').split('\n')[0], /MIT License/);
});

test('a Punched link\'s fragment: the Link secret, a dot, the room key; nothing else', () => {
  assert.deepEqual(parseFragment(`#${SECRET}.${KEY}`), { secret: SECRET, key: KEY });
  assert.deepEqual(parseFragment(`${SECRET}.${KEY}`), { secret: SECRET, key: KEY });
  for (const bad of ['', '#', `#${SECRET}`, `#${SECRET}.`, `#${SECRET}.${KEY}x`, `#${SECRET.slice(1)}.${KEY}`, `#${SECRET.toUpperCase()}.${KEY}`, `#${SECRET}.${KEY.slice(1)}`, `#${SECRET}.${KEY.replace('A', '+')}`, `#${SECRET}-${KEY}`]) {
    assert.equal(parseFragment(bad), null, bad);
  }
});

test('the secret and the key leave the address bar at once and stay in this tab only', () => {
  const store = new Map();
  const session = { setItem: (k, v) => store.set(k, v), getItem: (k) => store.get(k) ?? null };
  const replaced = [];
  const hist = { replaceState: (_, __, url) => replaced.push(url) };
  const room = takeFragment({ hash: `#${SECRET}.${KEY}`, pathname: '/live6ix-open/', search: '' }, hist, session);
  assert.deepEqual(room, { secret: SECRET, key: KEY });
  assert.deepEqual(replaced, ['/live6ix-open/'], 'the address bar keeps the page, not the fragment');
  assert.deepEqual(takeFragment({ hash: '', pathname: '/live6ix-open/', search: '' }, hist, session), room, 'a reload in the tab still joins');
  assert.equal(takeFragment({ hash: '', pathname: '/', search: '' }, hist, { getItem: () => null }), null, 'another tab has nothing');
  assert.equal(takeFragment({ hash: '#nonsense', pathname: '/x/', search: '' }, hist, { getItem: () => null, setItem() {} }), null);
  assert.equal(replaced.at(-1), '/x/', 'even a fragment that is no link leaves the bar');
});

test('the page\'s encryption is the App\'s: rendezvous-sealed.json opens on both sides', async () => {
  const f = fixture('rendezvous-sealed');
  const key = unb64url(f.key);
  assert.equal(await roomTag(key), f.tag, 'the same tag');
  assert.deepEqual(await open(key, f.by_app), f.plain, 'what the App sealed opens here');
  assert.deepEqual(await open(key, f.by_page), f.plain);
  const other = unb64url(b64url(new Uint8Array(32).fill(7)));
  assert.equal(await open(other, f.by_app), null, 'another key');
  const altered = f.by_app.slice(0, 20) + (f.by_app[20] === 'A' ? 'B' : 'A') + f.by_app.slice(21);
  assert.equal(await open(key, altered), null, 'altered');
  assert.equal(await open(key, 'short'), null);
  const sealed = await seal(key, f.plain);
  assert.notEqual(sealed, await seal(key, f.plain), 'a fresh nonce each time');
  assert.deepEqual(await open(key, sealed), f.plain);
  for (const what of [f.key, SECRET, 'v=0', 'sctp']) assert.ok(!sealed.includes(what), what);
});

test('an event is NIP-01\'s: its id the hash of its fields, Schnorr-signed by an ephemeral key', async () => {
  const secretKey = newSecretKey();
  const event = await nostrEvent(secretKey, [[TAG, 'room']], 'sealed', 1764892800);
  assert.deepEqual({ ...event, id: undefined, sig: undefined }, { id: undefined, pubkey: publicKey(secretKey), created_at: 1764892800, kind: KIND, tags: [['x', 'room']], content: 'sealed', sig: undefined });
  assert.equal(KIND, 25050, 'ephemeral: relays keep nothing');
  const id = createHash('sha256').update(JSON.stringify([0, event.pubkey, 1764892800, KIND, [['x', 'room']], 'sealed'])).digest('hex');
  assert.equal(event.id, id);
  assert.equal(await schnorr.verifyAsync(Uint8Array.from(Buffer.from(event.sig, 'hex')), Uint8Array.from(Buffer.from(id, 'hex')), Uint8Array.from(Buffer.from(event.pubkey, 'hex'))), true);
  assert.notEqual(publicKey(newSecretKey()), event.pubkey, 'a new key each page');
  assert.equal(fixture('rendezvous-sealed').event.kind, KIND, 'the event the App verifies (punched.rs)');
});

// A relay in memory: every page's socket, the events each saw, and what an App would answer.
function fakeRelays(answer) {
  const sockets = new Set();
  const seen = [];
  let down = new Set();
  class Socket extends EventTarget {
    constructor(url) {
      super();
      this.url = url;
      this.subs = [];
      if (down.has(url)) { queueMicrotask(() => this.dispatchEvent(new Event('close'))); return; }
      sockets.add(this);
      queueMicrotask(() => this.dispatchEvent(new Event('open')));
    }
    send(text) {
      const m = JSON.parse(text);
      if (m[0] === 'REQ') this.subs.push([m[1], m[2]]);
      if (m[0] === 'EVENT') {
        seen.push({ url: this.url, text });
        Promise.resolve(answer(m[1])).then((reply) => {
          if (!reply) return;
          for (const s of sockets) {
            for (const [sub, filter] of s.subs) {
              if (s.url === this.url && filter['#p'].includes(reply.tags[0][1])) s.dispatchEvent(Object.assign(new Event('message'), { data: JSON.stringify(['EVENT', sub, reply]) }));
            }
          }
        });
      }
    }
    close() { sockets.delete(this); this.dispatchEvent(new Event('close')); }
  }
  return { Socket, seen, setDown: (urls) => { down = new Set(urls); } };
}

// An App's side for the fake relays: it opens offers under KEY and answers the ones with SECRET.
const app = (key, reply, asked = []) => async (event) => {
  const offer = await open(key, event.content);
  if (!offer || offer.secret !== SECRET || event.tags[0][1] !== await roomTag(key)) return null;
  asked.push(offer);
  const answer = reply(offer);
  if (!answer) return null;
  return nostrEvent(newSecretKey(), [['p', event.pubkey]], await seal(key, { v: VERSION, type: 'answer', id: offer.id, ...answer }));
};

test('an offer goes sealed to every relay, and its answer comes back; one relay down is no matter', async () => {
  const key = unb64url(KEY);
  const asked = [];
  const relays = fakeRelays(app(key, (offer) => ({ data: `answer to ${offer.data}` }), asked));
  relays.setDown(['wss://down.invalid']);
  const rv = rendezvous({ relays: ['wss://down.invalid', 'wss://one.invalid', 'wss://two.invalid'], secret: SECRET, key: KEY }, relays.Socket);
  await new Promise((r) => setTimeout(r, 10));
  const answer = await rv.ask({ data: 'v=0 offer' });
  assert.deepEqual({ ...answer, id: undefined }, { v: 1, type: 'answer', id: undefined, data: 'answer to v=0 offer' });
  assert.equal(asked.length, 2, 'both relays up carried it');
  assert.deepEqual(new Set(relays.seen.map((s) => s.url)), new Set(['wss://one.invalid', 'wss://two.invalid']));
  for (const { text } of relays.seen) {
    for (const what of [KEY, SECRET, 'v=0', 'offer']) assert.ok(!text.includes(what), `a relay saw ${what}`);
  }
  rv.close();
});

test('an unanswered offer is sent again until its time runs out, then ends as an AbortError', async () => {
  assert.equal(RESEND_MS, 3000);
  const relays = fakeRelays(() => null);
  const rv = rendezvous({ relays: ['wss://one.invalid'], secret: SECRET, key: KEY }, relays.Socket, 40);
  await new Promise((r) => setTimeout(r, 10));
  const error = await rv.ask({ data: 'v=0' }, { ms: 400 }).then(() => null, (e) => e);
  assert.equal(error?.name, 'AbortError');
  assert.ok(relays.seen.length >= 3, `sent ${relays.seen.length} times`);
  const ids = new Set(relays.seen.map(({ text }) => JSON.parse(text)[1].id));
  assert.equal(ids.size, relays.seen.length, 'each a new event, which relays don\'t take for a duplicate');
  rv.close();
});

test('the media offer carries the WHEP token; the answer or the refusal comes back as WHEP\'s', async () => {
  const key = unb64url(KEY);
  const relays = fakeRelays(app(key, (offer) => (offer.token === 'tok' ? { media: 'v=0 media answer', status: 201 } : { status: 403 })));
  const rv = rendezvous({ relays: ['wss://one.invalid'], secret: SECRET, key: KEY }, relays.Socket);
  await new Promise((r) => setTimeout(r, 10));
  const connected = Promise.resolve(rv);
  assert.deepEqual(await mediaPost(connected, 'tok')('v=0 media'), { status: 201, sdp: 'v=0 media answer', session: null });
  assert.deepEqual(await mediaPost(connected, 'other')('v=0 media'), { status: 403, sdp: null, session: null });
  const controller = new AbortController();
  const silent = fakeRelays(() => null);
  const quiet = rendezvous({ relays: ['wss://one.invalid'], secret: SECRET, key: KEY }, silent.Socket);
  const pending = mediaPost(Promise.resolve(quiet), 'tok')('v=0', controller.signal).catch((e) => e.name);
  await new Promise((r) => setTimeout(r, 10));
  controller.abort();
  assert.equal(await pending, 'AbortError', 'WHEP\'s deadline ends it');
  rv.close();
  quiet.close();
});

test('an App of another version: the page says so in plain words', async () => {
  const key = unb64url(KEY);
  const relays = fakeRelays(async (event) => {
    const offer = await open(key, event.content);
    return nostrEvent(newSecretKey(), [['p', event.pubkey]], await seal(key, { v: VERSION + 1, type: 'answer', id: offer.id }));
  });
  const rv = rendezvous({ relays: ['wss://one.invalid'], secret: SECRET, key: KEY }, relays.Socket);
  await new Promise((r) => setTimeout(r, 10));
  assert.equal((await mediaPost(Promise.resolve(rv), 'tok')('v=0')).status, 426);
  const page = readFileSync(new URL('../public/page.js', import.meta.url), 'utf8');
  assert.equal(VERSION_CODE, 4426);
  assert.ok(page.includes("4426: 'This live runs another version of Live6ix, which this page can\\'t join. Ask the broadcaster to update the app.'"), 'page.js has no line for it');
  rv.close();
});

test('a relay pool connects again to a relay that dropped, until it is closed', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const relays = fakeRelays(() => null);
  const made = [];
  class Counted extends relays.Socket { constructor(url) { super(url); made.push(this); } }
  const pool = relayPool(['wss://one.invalid'], { kinds: [KIND] }, () => {}, Counted);
  await new Promise((r) => setImmediate(r));
  assert.equal(made.length, 1);
  assert.deepEqual(JSON.parse(made[0].subs.length ? JSON.stringify(made[0].subs[0][1]) : 'null'), { kinds: [KIND] }, 'subscribed once open');
  made[0].close();
  t.mock.timers.tick(RECONNECT_MS);
  assert.equal(made.length, 2, 'connected again');
  await new Promise((r) => setImmediate(r));
  pool.close();
  t.mock.timers.tick(RECONNECT_MS * 2);
  assert.equal(made.length, 2, 'closed on purpose: not again');
  assert.equal(hex(new Uint8Array([1, 255])), '01ff');
});

// The static build: what GitHub Pages serves under the repo's subpath.
const references = (text) => [...text.matchAll(/(?:href|src|content)="([^"#\s]+)"/g)].map((m) => m[1]).filter((r) => !/^[a-z]+:/.test(r) && /^[\w./-]+\.(?:js|css|png|svg|json)$/.test(r));
const imports = (text) => [...text.matchAll(/(?:from|import)\s*\(?\s*'(\.[^']+)'/g)].map((m) => m[1]);

test('the Rendezvous page builds as a static site with every file it needs, all by relative paths', () => {
  const out = mkdtempSync(join(tmpdir(), 'rendezvous-'));
  try {
    build(out, ['ws://127.0.0.1:7000/']);
    const html = readFileSync(join(out, 'index.html'), 'utf8');
    assert.match(html, /<html lang="en" data-rendezvous>/, 'page.js takes the fragment');
    assert.match(html, /<meta name="referrer" content="no-referrer">/);
    assert.ok(existsSync(join(out, '.nojekyll')));
    const refs = references(html);
    assert.ok(refs.includes('static/page.js') && refs.includes('static/style.css'), refs.join(' '));
    for (const ref of refs) {
      assert.ok(!ref.startsWith('/'), `${ref} only works at the server's root`);
      assert.ok(existsSync(join(out, ref)), `index.html needs ${ref}`);
    }
    assert.ok(!html.includes('"/static/') && !html.includes("'/static/"));
    // Every module the page imports, statically or not, from page.js down.
    const todo = ['static/page.js'];
    const done = new Set();
    while (todo.length) {
      const file = todo.pop();
      if (done.has(file)) continue;
      done.add(file);
      assert.ok(existsSync(join(out, file)), `missing ${file}`);
      for (const spec of imports(readFileSync(join(out, file), 'utf8'))) todo.push(normalize(join(dirname(file), spec)));
    }
    for (const needed of ['static/rendezvous.js', 'static/noble-secp256k1.js', 'static/whep.js', 'static/chat-panel.js']) assert.ok(done.has(needed), needed);
    const public_ = readdirSync(new URL('../public/', import.meta.url)).filter((n) => n !== 'index.html');
    assert.deepEqual(readdirSync(join(out, 'static')).sort(), public_.sort(), 'every file of the Viewer page');
    assert.deepEqual(JSON.parse(readFileSync(join(out, 'static', 'rendezvous.json'), 'utf8')).relays, ['ws://127.0.0.1:7000/'], 'the e2e\'s local relay');
    build(out);
    assert.deepEqual(JSON.parse(readFileSync(join(out, 'static', 'rendezvous.json'), 'utf8')), JSON.parse(readFileSync(new URL('../public/rendezvous.json', import.meta.url), 'utf8')), 'the published page: the built-in relays, the App\'s');
  } finally {
    rmSync(out, { recursive: true, force: true });
  }
  assert.throws(() => rendezvousHtml('<html>'), /no <html lang="en">/);
});

test('the built-in relays: at least three public ones, and the Rendezvous page on this repo\'s GitHub Pages', () => {
  const config = JSON.parse(readFileSync(new URL('../public/rendezvous.json', import.meta.url), 'utf8'));
  assert.ok(config.relays.length >= 3 && config.relays.every((r) => r.startsWith('wss://')), config.relays.join(' '));
  assert.equal(config.page, 'https://rafaelhgoliveira.github.io/live6ix-open/');
});

test('the Pages workflow runs by hand or on a published release, never on a push', () => {
  const workflow = readFileSync(new URL('../../.github/workflows/rendezvous-pages.yml', import.meta.url), 'utf8');
  const on = workflow.slice(workflow.indexOf('\non:'), workflow.indexOf('\npermissions:'));
  assert.match(on, /workflow_dispatch:/);
  assert.match(on, /release:\n\s+types: \[published\]/);
  assert.ok(!/\bpush:|pull_request|schedule:/.test(on), on);
  assert.match(workflow, /node scripts\/build-rendezvous\.mjs --out _site/);
  assert.match(workflow, /actions\/deploy-pages@/);
  // The Update manifest (#64): from the updates branch, through the build's --manifest.
  assert.match(workflow, /contents\/version-windows\.json\?ref=updates/);
  assert.match(workflow, /build-rendezvous\.mjs --out _site --manifest /);
});

test('the Pages site serves the Update manifest only once the zip it names is public', async () => {
  const manifest = `${JSON.stringify({ version: '0.6.1', sha256: 'a'.repeat(64), file: 'Live6ix-0.6.1.zip', size: 1, signature: 'b'.repeat(128) }, null, 2)}\n`;
  const asked = [];
  const answer = (status) => async (url, init) => { asked.push({ url, init }); return new Response(status === 206 ? 'P' : 'Not Found', { status }); };
  assert.equal(await liveManifest(manifest, answer(206)), manifest, 'public: served as it is');
  assert.equal(asked[0].url, 'https://github.com/RafaelHGOliveira/live6ix-open/releases/download/v0.6.1/Live6ix-0.6.1.zip');
  assert.equal(asked[0].init.headers.Range, 'bytes=0-0', 'one byte, not the whole zip');
  assert.equal(await liveManifest(manifest, answer(404)), null, 'a draft\'s zip is not public');
  assert.equal(await liveManifest(manifest, async () => { throw new Error('offline'); }), null, 'no answer');
  for (const bad of ['', 'not json', '{}', JSON.stringify({ version: '0.6.1', file: '../x.zip' }), JSON.stringify({ version: 'v1', file: 'a.zip' })]) {
    assert.equal(await liveManifest(bad, answer(206)), null, bad);
  }
});
