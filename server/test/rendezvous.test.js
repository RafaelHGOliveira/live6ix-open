// The Punched path's page side (issue #33): the fragment, the encryption the App shares, the Nostr
// events, the signaling over relays (a fake relay here; the App's side is tested against a local
// relay in app-core), and the static build GitHub Pages serves.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createECDH, createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, posix } from 'node:path';
import { schnorr } from '../public/noble-secp256k1.js';
import { KIND, VERSION, TAG, RESEND_MS, RECONNECT_MS, VERSION_CODE, VERSION_NEWER_CODE, parseFragment, isOldLink, takeFragment, seal, open, sealingKey, roomTag, unb64url, b64url, nostrEvent, newSecretKey, publicKey, relayPool, rendezvous, channelControl, attachMedia, hex } from '../public/rendezvous.js';
import { build, rendezvousHtml } from '../../scripts/build-rendezvous.mjs';
import { fixture } from './helpers.js';

const SECRET = 'abcdefghijklmnopqrstuvwxyz';
const unhex = (text) => Uint8Array.from(Buffer.from(text, 'hex'));
// The room's keypair: the App keeps ROOM, the link carries KEY.
const ROOM = unhex(fixture('rendezvous-sealed').room);
const KEY = fixture('rendezvous-sealed').key;
// A link's key up to version 2.
const OLD_KEY = 'AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8';

// What the App seals `pubkey`'s payloads with, by Node's own ECDH, as Keys::sealing computes it.
function appSealing(room, pubkey) {
  const ecdh = createECDH('secp256k1');
  ecdh.setPrivateKey(room);
  const agreed = ecdh.computeSecret(Buffer.from(`02${pubkey}`, 'hex'));
  const roomX = ecdh.getPublicKey(null, 'compressed').subarray(1);
  return new Uint8Array(createHash('sha256').update('live6ix rendezvous seal:').update(agreed).update(pubkey, 'hex').update(roomX).digest());
}

test('the vendored noble-secp256k1 is @noble/secp256k1 3.2.0\'s index.js, unchanged', () => {
  const file = readFileSync(new URL('../public/noble-secp256k1.js', import.meta.url));
  assert.equal(createHash('sha256').update(file).digest('hex'), 'ba5aadb469e9208f2da1c9878ab6bb93d2c894f84e6c7ebf9dbf9462741b9fb7');
  assert.match(file.toString('utf8').split('\n')[0], /MIT License/);
});

test('a Punched link\'s fragment: the Link secret, a dot, the room key; nothing else', () => {
  assert.deepEqual(parseFragment(`#${SECRET}.${KEY}`), { secret: SECRET, key: KEY });
  assert.deepEqual(parseFragment(`${SECRET}.${KEY}`), { secret: SECRET, key: KEY });
  for (const bad of ['', '#', `#${SECRET}`, `#${SECRET}.`, `#${SECRET}.${KEY}x`, `#${SECRET.slice(1)}.${KEY}`, `#${SECRET.toUpperCase()}.${KEY}`, `#${SECRET}.${KEY.slice(1)}`, `#${SECRET}.${KEY.replace('A', '+')}`, `#${SECRET}-${KEY}`, `#${SECRET}.B${KEY.slice(1)}`, `#${SECRET}.${b64url(new Uint8Array(33).fill(0xff, 1).fill(2, 0, 1))}`]) {
    assert.equal(parseFragment(bad), null, bad);
  }
});

test('a link of an App up to version 2 joins nothing and says to update the App: under its key any link holder read the offers', () => {
  const old = `#${SECRET}.${OLD_KEY}`;
  assert.equal(parseFragment(old), null, 'no offer goes under it');
  assert.equal(isOldLink(old), true);
  for (const other of ['', '#', `#${SECRET}.${KEY}`, '#nonsense']) assert.equal(isOldLink(other), false, other);
  // The tab joined another Live before, by a link of today's.
  const store = new Map([['rendezvous', JSON.stringify({ secret: SECRET, key: KEY })]]);
  const session = { setItem: (k, v) => store.set(k, v), getItem: (k) => store.get(k) ?? null };
  const take = (hash) => {
    const loc = { hash, pathname: '/live6ix-open/', search: '' };
    // As a browser does: the fragment is gone from `location` once it left the address bar.
    return takeFragment(loc, { replaceState: () => { loc.hash = ''; } }, session);
  };
  assert.deepEqual(take(old), { old: true }, 'and gives no secret or key to join with');
  assert.deepEqual(take(''), { old: true }, 'a reload says the same, and doesn\'t go back to the earlier Live');
  assert.deepEqual(take(`#${SECRET}.${KEY}`), { secret: SECRET, key: KEY }, 'the new link in the same tab joins');
  assert.deepEqual(take(''), { secret: SECRET, key: KEY });
  const page = readFileSync(new URL('../public/page.js', import.meta.url), 'utf8');
  assert.ok(page.includes('const oldLink = room?.old ?? false;'));
  assert.ok(page.includes("textContent: oldLink ? VIEWER_FINAL[punched.VERSION_CODE] : 'Invalid link.'"));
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
  assert.equal(await roomTag(unb64url(f.key)), f.tag, 'the same tag');
  const key = await sealingKey(unhex(f.viewer), unb64url(f.key));
  assert.deepEqual(key, appSealing(ROOM, f.event.pubkey), 'both sides agree on the same key');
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

// An App's side for the fake relays: it opens the offers sealed to ROOM and answers the ones with SECRET.
const app = (reply, asked = []) => async (event) => {
  const key = appSealing(ROOM, event.pubkey);
  const offer = await open(key, event.content);
  if (!offer || offer.secret !== SECRET || event.tags[0][1] !== await roomTag(unb64url(KEY))) return null;
  asked.push(offer);
  const answer = reply(offer);
  if (!answer) return null;
  return nostrEvent(newSecretKey(), [['p', event.pubkey]], await seal(key, { v: VERSION, type: 'answer', id: offer.id, ...answer }));
};

test('an offer goes sealed to every relay, and its answer comes back; one relay down is no matter', async () => {
  const asked = [];
  const relays = fakeRelays(app((offer) => ({ data: `answer to ${offer.data}` }), asked));
  relays.setDown(['wss://down.invalid']);
  const rv = rendezvous({ relays: ['wss://down.invalid', 'wss://one.invalid', 'wss://two.invalid'], secret: SECRET, key: KEY }, relays.Socket);
  await new Promise((r) => setTimeout(r, 10));
  const answer = await rv.ask({ data: 'v=0 offer' });
  assert.deepEqual({ ...answer, id: undefined }, { v: 3, type: 'answer', id: undefined, data: 'answer to v=0 offer' });
  assert.equal(asked.length, 2, 'both relays up carried it');
  assert.deepEqual(new Set(relays.seen.map((s) => s.url)), new Set(['wss://one.invalid', 'wss://two.invalid']));
  for (const { text } of relays.seen) {
    for (const what of [KEY, SECRET, 'v=0', 'offer']) assert.ok(!text.includes(what), `a relay saw ${what}`);
  }
  rv.close();
});

test('another Viewer, with the same link, reads no offer (its SDP has an IP address) and can\'t answer it', async () => {
  const roomKey = unb64url(KEY);
  const mine = newSecretKey();
  // What the link and a relay give: the room key, the event with the page's public key, and own keys.
  const forged = [];
  const eavesdropper = async (event) => {
    const theirs = Uint8Array.from([2, ...unhex(event.pubkey)]);
    const tries = [await sealingKey(mine, roomKey), await sealingKey(mine, theirs), appSealing(mine, event.pubkey), roomKey.slice(1), unhex(event.pubkey)];
    for (const key of tries) assert.equal(await open(key, event.content), null, 'it read the offer');
    assert.equal((await open(appSealing(ROOM, event.pubkey), event.content)).data, 'v=0 203.0.113.7', 'the App reads it');
    const { id } = await open(appSealing(ROOM, event.pubkey), event.content); // even told the offer's id
    const key = tries[forged.length % tries.length];
    forged.push(key);
    return nostrEvent(mine, [['p', event.pubkey]], await seal(key, { v: VERSION, type: 'answer', id, data: 'forged' }));
  };
  const relays = fakeRelays(eavesdropper);
  const rv = rendezvous({ relays: ['wss://one.invalid'], secret: SECRET, key: KEY }, relays.Socket, 40);
  await new Promise((r) => setTimeout(r, 10));
  const got = await rv.ask({ data: 'v=0 203.0.113.7' }, { ms: 1500 }).then((answer) => answer, (e) => e.name);
  assert.equal(got, 'AbortError', 'no forged answer is taken');
  assert.ok(forged.length >= 5, `each way was tried: ${forged.length}`);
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

// A fake RTCPeerConnection: what the page builds on it, and what it is given back.
function fakePeers() {
  const made = [];
  class Peer extends EventTarget {
    constructor(config) {
      super();
      Object.assign(this, { config, transceivers: [], iceGatheringState: 'complete', connectionState: 'new', closed: false });
      made.push(this);
    }
    createDataChannel(label) {
      this.channel = Object.assign(new EventTarget(), { label, readyState: 'connecting', sent: [], send(text) { this.sent.push(text); }, close() { this.readyState = 'closed'; } });
      return this.channel;
    }
    addTransceiver(kind, init) { this.transceivers.push({ kind, ...init }); }
    async createOffer() { return { type: 'offer', sdp: `v=0 offer ${this.transceivers.map((t) => t.kind).join('+')}` }; }
    async setLocalDescription(description) { this.localDescription = description; }
    async setRemoteDescription(description) { this.remote = description; }
    getReceivers() { return this.transceivers.map((t) => ({ track: { kind: t.kind } })); }
    close() { this.closed = true; }
  }
  return { Peer, made };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// Waits, up to 2 s, until `done()`: the offers are signed and sealed on the crypto's own time.
const until = async (done) => { for (let i = 0; i < 400 && !done(); i++) await sleep(5); };

test('one connection carries the data channel and the media: one offer, no second one, no token (issue #76)', async (t) => {
  const { Peer, made } = fakePeers();
  globalThis.RTCPeerConnection = Peer;
  t.after(() => { delete globalThis.RTCPeerConnection; });
  const asked = [];
  const relays = fakeRelays(app((offer) => ({ data: `v=0 answer to ${offer.data}` }), asked));
  const rv = rendezvous({ relays: ['wss://one.invalid'], secret: SECRET, key: KEY }, relays.Socket);
  await sleep(10);
  const closes = [];
  const heard = [];
  const control = channelControl(Promise.resolve(rv), { role: 'viewer' }, (m) => heard.push(m), (code) => { closes.push(code); return false; }, { ice: [], retryDelay: () => 1000 });
  await until(() => made[0]?.remote);
  const [pc] = made;
  // The App's ping (channel.rs `Out::Ping`), as a browser gives a binary message, says nothing to the page.
  for (const data of [new ArrayBuffer(1), new Blob([new Uint8Array(1)]), '{"type":"count"}']) pc.channel.dispatchEvent(Object.assign(new Event('message'), { data }));
  assert.deepEqual([heard, closes], [[{ type: 'count' }], []]);
  assert.deepEqual(pc.transceivers, [{ kind: 'audio', direction: 'recvonly' }, { kind: 'video', direction: 'recvonly' }], 'the media\'s m-lines are in the data channel\'s offer');
  assert.equal(pc.channel.label, 'room');
  assert.deepEqual(asked.map((offer) => ({ v: offer.v, type: offer.type, data: offer.data, media: offer.media, token: offer.token })), [{ v: 3, type: 'offer', data: 'v=0 offer audio+video', media: undefined, token: undefined }], 'one offer, with no WHEP token');
  assert.deepEqual(pc.remote, { type: 'answer', sdp: 'v=0 answer to v=0 offer audio+video' });
  assert.equal(control.pc(), pc, 'the media attaches to this connection');

  // The page attaches its media to it, once it is up, as `connectWhep` would have connected.
  const stream = { tracks: [], addTrack(track) { this.tracks.push(track); }, removeTrack(track) { this.tracks = this.tracks.filter((x) => x !== track); } };
  let played = 0;
  assert.throws(() => attachMedia(control, stream, () => played++), { status: 403 }, 'refused as WHEP does while the connection isn\'t up');
  pc.connectionState = 'connected';
  const media = attachMedia(control, stream, () => played++);
  assert.deepEqual(stream.tracks.map((track) => track.kind), ['audio', 'video']);
  assert.equal(played, 1);
  assert.equal(media.pc, pc);
  media.close();
  assert.deepEqual(stream.tracks, [], 'its tracks go out of the stream');
  assert.equal(pc.closed, false, 'and the connection stays: it is the data channel\'s');

  // The channel closing ends the connection and tells the page.
  pc.channel.dispatchEvent(new Event('close'));
  assert.deepEqual(closes, [1006]);
  assert.equal(pc.closed, true);
  assert.equal(control.pc(), null);
  assert.throws(() => attachMedia(control, stream, () => {}), { status: 403 });
  rv.close();
});

test('the media is let go when its connection ends, and the next connection\'s is attached (issue #76)', async (t) => {
  const { Peer, made } = fakePeers();
  globalThis.RTCPeerConnection = Peer;
  t.after(() => { delete globalThis.RTCPeerConnection; });
  const relays = fakeRelays(app((offer) => ({ data: `v=0 answer to ${offer.data}` }), []));
  const rv = rendezvous({ relays: ['wss://one.invalid'], secret: SECRET, key: KEY }, relays.Socket);
  await sleep(10);
  const order = [];
  const control = channelControl(Promise.resolve(rv), { role: 'viewer' }, () => {}, (code) => { order.push(`closed ${code}`); return code !== 4404; }, { ice: [], retryDelay: () => 1 });
  const stream = { tracks: [], addTrack(track) { this.tracks.push(track); }, removeTrack(track) { this.tracks = this.tracks.filter((x) => x !== track); } };

  // 1. The data channel drops (a failed connection, or the App closing the channel): the page hears of
  // it before the close, so what it holds of the media is gone when the next `streaming` comes.
  await until(() => made[0]?.remote);
  made[0].connectionState = 'connected';
  attachMedia(control, stream, () => {}, () => order.push('media 1 ended'));
  made[0].channel.dispatchEvent(new Event('close'));
  assert.deepEqual(order, ['media 1 ended', 'closed 1006'], 'told once, before the close');
  made[0].channel.dispatchEvent(new Event('close'));
  assert.equal(order.length, 2, 'not told again');

  // 2. The page connects again and attaches the new connection's tracks.
  await until(() => made[1]?.remote);
  assert.notEqual(made[1], made[0]);
  made[1].connectionState = 'connected';
  const second = attachMedia(control, stream, () => {}, () => order.push('media 2 ended'));
  assert.equal(second.pc, made[1], 'the next connection, not the one that dropped');
  assert.equal(stream.tracks.length, 4, 'the first connection\'s tracks stay until the page takes them out, the second\'s are in');

  // 3. A close message from the App ends it the same way.
  made[1].channel.dispatchEvent(Object.assign(new Event('message'), { data: JSON.stringify({ type: 'close', code: 1000 }) }));
  assert.deepEqual(order.slice(2), ['media 2 ended', 'closed 1000']);

  // 4. Media the page let go of on purpose isn't told of the end.
  await until(() => made[2]?.remote);
  made[2].connectionState = 'connected';
  const third = attachMedia(control, stream, () => {}, () => order.push('media 3 ended'));
  third.close();
  made[2].channel.dispatchEvent(Object.assign(new Event('message'), { data: JSON.stringify({ type: 'close', code: 4404 }) }));
  assert.deepEqual(order.slice(4), ['closed 4404'], 'no `media 3 ended`');
  rv.close();
});

test('an App of another version: the page says so in plain words', async (t) => {
  const { Peer, made } = fakePeers();
  globalThis.RTCPeerConnection = Peer;
  t.after(() => { delete globalThis.RTCPeerConnection; });
  // The App's version, as the next offer is answered: an older App first, then a newer one.
  const apps = [VERSION - 1, VERSION + 1];
  const relays = fakeRelays(async (event) => {
    const key = appSealing(ROOM, event.pubkey);
    const offer = await open(key, event.content);
    return nostrEvent(newSecretKey(), [['p', event.pubkey]], await seal(key, { v: apps.shift(), type: 'answer', id: offer.id }));
  });
  const rv = rendezvous({ relays: ['wss://one.invalid'], secret: SECRET, key: KEY }, relays.Socket);
  await sleep(10);
  const closes = [];
  channelControl(Promise.resolve(rv), { role: 'viewer' }, () => {}, (code) => { closes.push(code); return closes.length < 2; }, { ice: [], retryDelay: () => 1 });
  await until(() => closes.length === 2);
  assert.deepEqual(closes, [VERSION_CODE, VERSION_NEWER_CODE], 'closed with the codes page.js has a line for: an older App, a newer one');
  assert.equal(made[0].closed, true);
  const page = readFileSync(new URL('../public/page.js', import.meta.url), 'utf8');
  assert.equal(VERSION_CODE, 4426);
  assert.equal(VERSION_NEWER_CODE, 4427);
  assert.ok(page.includes("4426: 'This live runs another version of Live6ix, which this page can\\'t join. Ask the broadcaster to update the app.'"), 'page.js has no line for it');
  assert.ok(page.includes("4427: 'This page is out of date for this live. Reload it (Ctrl+F5) to join.'"), 'page.js has no line for the newer App: it is the page that is old');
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
    const policy = (text) => text.match(/<meta http-equiv="Content-Security-Policy" content="([^"]+)">/)?.[1] ?? '';
    assert.match(policy(html), /default-src 'none'; script-src 'self'; .*connect-src 'self' ws:\/\/127\.0\.0\.1:7000; /, 'the relays it was built with');
    assert.ok(html.indexOf('Content-Security-Policy') < html.indexOf('<link') && html.indexOf('Content-Security-Policy') < html.indexOf('<script'), 'before what it rules');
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
      for (const spec of imports(readFileSync(join(out, file), 'utf8'))) todo.push(posix.normalize(posix.join(posix.dirname(file), spec)));
    }
    for (const needed of ['static/rendezvous.js', 'static/noble-secp256k1.js', 'static/whep.js', 'static/chat-panel.js']) assert.ok(done.has(needed), needed);
    const public_ = readdirSync(new URL('../public/', import.meta.url)).filter((n) => n !== 'index.html');
    assert.deepEqual(readdirSync(join(out, 'static')).sort(), public_.sort(), 'every file of the Viewer page');
    assert.deepEqual(JSON.parse(readFileSync(join(out, 'static', 'rendezvous.json'), 'utf8')).relays, ['ws://127.0.0.1:7000/'], 'the e2e\'s local relay');
    build(out);
    const builtIn = JSON.parse(readFileSync(new URL('../public/rendezvous.json', import.meta.url), 'utf8')).relays;
    assert.ok(policy(readFileSync(join(out, 'index.html'), 'utf8')).includes(`connect-src 'self' ${builtIn.join(' ')};`), 'every built-in relay');
    assert.deepEqual(JSON.parse(readFileSync(join(out, 'static', 'rendezvous.json'), 'utf8')), JSON.parse(readFileSync(new URL('../public/rendezvous.json', import.meta.url), 'utf8')), 'the published page: the built-in relays, the App\'s');
  } finally {
    rmSync(out, { recursive: true, force: true });
  }
  assert.throws(() => rendezvousHtml('<html>'), /no <html lang="en">/);
});

test('nothing in the page is inline: its Content-Security-Policy refuses it', () => {
  const html = readFileSync(new URL('../public/index.html', import.meta.url), 'utf8');
  for (const inline of [/<[^>]+\sstyle=/, /<style\b/, /<script(?![^>]*\ssrc=)/, /<[^>]+\son\w+=/, /(?:src|href)="(?:https?:|\/\/|javascript:)/]) assert.ok(!html.split('\n').some((line) => inline.test(line) && !/<a\b[^>]*href="https:/.test(line)), `${inline}`);
  for (const name of readdirSync(new URL('../public/', import.meta.url)).filter((n) => n.endsWith('.js'))) {
    const js = readFileSync(new URL(`../public/${name}`, import.meta.url), 'utf8');
    assert.ok(!/setAttribute\(\s*['"]style|\.cssText|\beval\(|new Function|createObjectURL/.test(js), name);
  }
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
  // Not on FFmpeg's source pre-releases (#64); by hand, tag_name is empty and it runs.
  assert.ok(workflow.includes("if: ${{ !startsWith(github.event.release.tag_name, 'ffmpeg-') }}"));
  assert.match(workflow, /node scripts\/build-rendezvous\.mjs --out _site/);
  assert.match(workflow, /actions\/deploy-pages@/);
});
