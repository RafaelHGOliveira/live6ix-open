// The Punched path's Viewer side (issue #33), on the Rendezvous page: the static Viewer page
// published on GitHub Pages, whose link carries the Link secret and the room key in its fragment.
// The page signals to the App over several public Nostr relays at once, every payload sealed with
// AES-256-GCM under a key only the App and this page have (`sealingKey`; the App's reach/punched.rs
// speaks the same), and then talks to the App's own peer, one WebRTC connection that carries both
// the data channel, in place of the Viewer socket, and the media, in place of the WHEP POST
// (issue #76). A relay sees the room's tag, the ciphertext and this page's ephemeral public key,
// never the room key, the Link secret, an SDP or a name. The room key only seals to the App: another
// Viewer, who has it too, can't open this page's offer, whose SDP has this Viewer's IP address, nor
// answer it in the App's place.
//
// Nostr's Schnorr signatures and the key agreement come from noble-secp256k1.js:
// @noble/secp256k1 3.2.0 (npm), its index.js unchanged, MIT License, Paul Miller (its first line).
// Its SHA-256 is pinned in server/test/rendezvous.test.js.
import { getSharedSecret, Point, schnorr, utils } from './noble-secp256k1.js';

// Ephemeral events, which relays pass on and never store (reach/punched.rs KIND).
export const KIND = 25050;
// What the payloads speak: one published page serves every App release. 3: each Viewer's payloads are
// sealed under its own key; up to 2 they were under one key every link holder had. 2: the one offer
// carries the data channel and the media (issue #76); version 1 sent the media in a second offer.
export const VERSION = 3;
// The tag the offers carry the room's tag in.
export const TAG = 'x';
// An offer goes again this often until its answer comes (LIMITS.md, "The Punched path"): ephemeral
// events aren't kept, so a relay that missed it, or an answer sent before this page subscribed, is
// made up for.
export const RESEND_MS = 3000;
// How long the connection's offer waits for its answer, and then for the channel to open.
export const ANSWER_MS = 15000;
export const OPEN_MS = 15000;
// A relay that dropped is connected again after this.
export const RECONNECT_MS = 3000;
// What the page says when the App speaks another version of the payloads: the close code it
// gives page.js, which shows VIEWER_FINAL's line for it.
export const VERSION_CODE = 4426;
// The same, when the App's version is newer than this page's (a page kept in the browser's cache): the
// Viewer is the one to reload, not the broadcaster to update.
export const VERSION_NEWER_CODE = 4427;
const TAG_DOMAIN = 'live6ix rendezvous tag:';
const SEAL_DOMAIN = 'live6ix rendezvous seal:';

const enc = new TextEncoder();
const dec = new TextDecoder();

export const hex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');

export function b64url(bytes) {
  let bin = '';
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export function unb64url(text) {
  if (typeof text !== 'string' || !/^[A-Za-z0-9_-]*$/.test(text)) return null;
  try {
    return Uint8Array.from(atob(text.replace(/-/g, '+').replace(/_/g, '/') + '='.repeat((4 - (text.length % 4)) % 4)), (c) => c.charCodeAt(0));
  } catch {
    return null;
  }
}

// The fragment of a Punched link: `#<Link secret>.<room key>`, 26 characters of [a-z2-7] and the 44 of
// base64url of the App's public key for the Live, a compressed secp256k1 point with an even y.
// Anything else is no link.
export function parseFragment(hash) {
  const m = /^#?([a-z2-7]{26})\.([A-Za-z0-9_-]{44})$/.exec(hash ?? '');
  const key = m && unb64url(m[2]);
  if (key?.[0] !== 2) return null;
  try { Point.fromBytes(key); } catch { return null; }
  return { secret: m[1], key: m[2] };
}

// The link of an App up to version 2 of the payloads: its key was 32 bytes that opened every Viewer's
// offer, IP address and all, to whoever had the link. This page sends nothing under one: it asks for
// the App to be updated.
export const isOldLink = (hash) => /^#[a-z2-7]{26}\.[A-Za-z0-9_-]{43}$/.test(hash ?? '');

// The secret and the key leave the address bar at once and stay only in this tab, so a reload
// still joins and nothing else (history, a shared screenshot of the bar) keeps them. An old link is
// kept too, for a reload to say the same, and gives `{ old: true }`: no secret or key to join with.
const STORED = 'rendezvous';
export function takeFragment(loc = location, hist = history, store = globalThis.sessionStorage) {
  const read = (hash) => parseFragment(hash) ?? (isOldLink(hash) ? { old: true } : null);
  if (loc.hash.length > 1) {
    const room = read(loc.hash);
    const [secret, key] = loc.hash.slice(1).split('.');
    hist.replaceState(null, '', loc.pathname + loc.search);
    if (room) {
      try { store.setItem(STORED, JSON.stringify({ secret, key })); } catch {}
      return room;
    }
  }
  try {
    const kept = JSON.parse(store.getItem(STORED));
    return kept ? read(`#${kept.secret}.${kept.key}`) : null;
  } catch {
    return null;
  }
}

const subtle = () => globalThis.crypto.subtle;

// Where the App and the Viewers meet: SHA-256 of TAG_DOMAIN and the key, in hex (RoomKey::tag).
export async function roomTag(key) {
  const input = new Uint8Array([...enc.encode(TAG_DOMAIN), ...key]);
  return hex(new Uint8Array(await subtle().digest('SHA-256', input)));
}

// What seals the payloads of the page whose secret key is `secretKey`, both ways (Sealing::new):
// SHA-256 of SEAL_DOMAIN, the x of the point it and the room key agree on (ECDH), and both x-only
// public keys, the page's first.
export async function sealingKey(secretKey, roomKey) {
  const agreed = getSharedSecret(secretKey, roomKey).slice(1);
  const input = new Uint8Array([...enc.encode(SEAL_DOMAIN), ...agreed, ...schnorr.getPublicKey(secretKey), ...roomKey.slice(1)]);
  return new Uint8Array(await subtle().digest('SHA-256', input));
}

const aesKey = (key) => subtle().importKey('raw', key, 'AES-GCM', false, ['encrypt', 'decrypt']);

// `value` as JSON, sealed with AES-256-GCM under a fresh random nonce: base64url of the nonce, the
// ciphertext and the tag (Sealing::seal).
export async function seal(key, value) {
  const nonce = globalThis.crypto.getRandomValues(new Uint8Array(12));
  const sealed = new Uint8Array(await subtle().encrypt({ name: 'AES-GCM', iv: nonce }, await aesKey(key), enc.encode(JSON.stringify(value))));
  const out = new Uint8Array(12 + sealed.length);
  out.set(nonce);
  out.set(sealed, 12);
  return b64url(out);
}

// What `seal` sealed, parsed; null when it doesn't open under `key`.
export async function open(key, text) {
  const bytes = unb64url(text);
  if (!bytes || bytes.length < 28) return null;
  try {
    return JSON.parse(dec.decode(await subtle().decrypt({ name: 'AES-GCM', iv: bytes.slice(0, 12) }, await aesKey(key), bytes.slice(12))));
  } catch {
    return null;
  }
}

export const newSecretKey = () => utils.randomSecretKey();
export const publicKey = (secretKey) => hex(schnorr.getPublicKey(secretKey));

// A signed event of KIND (NIP-01): its id is the SHA-256 of the serialized fields, Schnorr-signed.
export async function nostrEvent(secretKey, tags, content, createdAt = Math.floor(Date.now() / 1000)) {
  const pubkey = publicKey(secretKey);
  const id = new Uint8Array(await subtle().digest('SHA-256', enc.encode(JSON.stringify([0, pubkey, createdAt, KIND, tags, content]))));
  const sig = await schnorr.signAsync(id, secretKey);
  return { id: hex(id), pubkey, created_at: createdAt, kind: KIND, tags, content, sig: hex(sig) };
}

// One connection to each relay, kept up while the page lives: each subscribes with `filter`, takes
// what `publish` sends and hands each event to `onEvent`. One relay down changes nothing while
// another works.
export function relayPool(urls, filter, onEvent, WebSocketImpl = globalThis.WebSocket) {
  const sub = hex(globalThis.crypto.getRandomValues(new Uint8Array(8)));
  const open = new Set();
  let closed = false;
  const sockets = [];
  function connect(url) {
    let ws;
    try { ws = new WebSocketImpl(url); } catch { return; }
    sockets.push(ws);
    ws.addEventListener('open', () => {
      open.add(ws);
      ws.send(JSON.stringify(['REQ', sub, filter]));
    });
    ws.addEventListener('message', (e) => {
      let m;
      try { m = JSON.parse(e.data); } catch { return; }
      if (Array.isArray(m) && m[0] === 'EVENT' && m[1] === sub && m[2]) onEvent(m[2]);
    });
    ws.addEventListener('close', () => {
      open.delete(ws);
      sockets.splice(sockets.indexOf(ws), 1);
      if (!closed) setTimeout(() => connect(url), RECONNECT_MS);
    });
  }
  for (const url of urls) connect(url);
  return {
    publish: (event) => {
      const text = JSON.stringify(['EVENT', event]);
      for (const ws of open) ws.send(text);
    },
    close: () => {
      closed = true;
      for (const ws of [...sockets]) ws.close();
    },
  };
}

// The relays the published page uses (rendezvous.json, the App's built-in list too).
export async function loadRelays() {
  const r = await fetch(new URL('rendezvous.json', import.meta.url));
  return (await r.json()).relays;
}

// The page's side of the signaling for one room: `ask(fields)` seals an offer of `fields` with the
// Link secret to the room's tag on every relay, sends it again every RESEND_MS, and resolves with
// the App's answer (its `v` may be another version's). It rejects when `signal` aborts or `ms`
// passes, as an AbortError, which page.js reads as `unanswered`. The tests pass a fake WebSocket
// and a shorter resend.
export function rendezvous({ relays, secret, key }, WebSocketImpl, resendMs = RESEND_MS) {
  const roomKey = unb64url(key);
  const secretKey = newSecretKey();
  const waiting = new Map();
  const tag = roomTag(roomKey);
  const sealing = sealingKey(secretKey, roomKey);
  const pool = relayPool(relays, { kinds: [KIND], '#p': [publicKey(secretKey)], limit: 0 }, async (event) => {
    const answer = await open(await sealing, event.content);
    if (answer?.type === 'answer') waiting.get(answer.id)?.(answer);
  }, WebSocketImpl);
  async function ask(fields, { signal, ms = ANSWER_MS } = {}) {
    const id = hex(globalThis.crypto.getRandomValues(new Uint8Array(12)));
    const room = await tag;
    return new Promise((resolve, reject) => {
      let timer = null;
      // Sealed again each time: a new event, which a relay that saw the last doesn't drop as a
      // duplicate; the App knows the offer again by its id.
      const send = async () => pool.publish(await nostrEvent(secretKey, [[TAG, room]], await seal(await sealing, { v: VERSION, type: 'offer', id, secret, ...fields })));
      const done = (fn, value) => {
        waiting.delete(id);
        clearInterval(timer);
        clearTimeout(deadline);
        signal?.removeEventListener('abort', aborted);
        fn(value);
      };
      const aborted = () => done(reject, new DOMException('The App did not answer.', 'AbortError'));
      const deadline = Number.isFinite(ms) ? setTimeout(aborted, ms) : null;
      if (signal?.aborted) return aborted();
      signal?.addEventListener('abort', aborted);
      waiting.set(id, (answer) => done(resolve, answer));
      timer = setInterval(send, resendMs);
      send();
    });
  }
  return { ask, close: pool.close };
}

// Waits for the offer's candidates (no trickle over the relays), at most 2 s, as WHEP does.
const gathered = (pc) => new Promise((ready) => {
  if (pc.iceGatheringState === 'complete') return ready();
  pc.addEventListener('icegatheringstatechange', () => { if (pc.iceGatheringState === 'complete') ready(); });
  setTimeout(ready, 2000);
});

// The Viewer socket's stand-in (page.js `control`): a data channel to the App's peer, the same
// messages one per data-channel message; one that isn't JSON is dropped (the App's ping, a zero byte,
// which the browser acknowledges by itself). The App's final `close` message stands for the socket's
// close code; a channel that fails or drops is code 1006. onClose(code) returns false when the
// close is final; otherwise it connects again after `retryDelay(failures)`. The same connection
// carries the media: its audio and video m-lines are in the one offer, and `pc()` gives the
// connection (see `attachMedia`); `onDown(fn)` calls `fn` once when this connection ends, before
// `onClose`, and gives back what takes `fn` out again.
export function channelControl(connected, hello, onMessage, onClose, { ice, retryDelay }) {
  let channel = null;
  let peer = null;
  let failures = 0;
  const down = new Set();
  async function start() {
    const pc = new RTCPeerConnection({ iceServers: ice });
    const mine = pc.createDataChannel('room');
    pc.addTransceiver('audio', { direction: 'recvonly' });
    pc.addTransceiver('video', { direction: 'recvonly' });
    channel = mine;
    peer = pc;
    let over = false;
    let openTimer = null;
    const end = (code) => {
      if (over) return;
      over = true;
      clearTimeout(openTimer);
      mine.close();
      pc.close();
      if (channel === mine) channel = null;
      if (peer === pc) peer = null;
      // The media went with the connection: the page lets go of it before it hears of the close.
      for (const fn of [...down]) fn();
      down.clear();
      if (onClose(code)) setTimeout(start, retryDelay(failures++));
    };
    mine.addEventListener('open', () => mine.send(JSON.stringify({ type: 'hello', ...hello })));
    mine.addEventListener('message', (e) => {
      let m;
      try { m = JSON.parse(e.data); } catch { return; }
      if (m.type === 'close') return end(m.code);
      if (m.type === 'hello_ok') failures = 0;
      onMessage(m);
    });
    mine.addEventListener('close', () => end(1006));
    pc.addEventListener('connectionstatechange', () => { if (pc.connectionState === 'failed') end(1006); });
    try {
      const rv = await connected;
      await pc.setLocalDescription(await pc.createOffer());
      await gathered(pc);
      const answer = await rv.ask({ data: pc.localDescription.sdp });
      if (answer.v !== VERSION) return end(answer.v > VERSION ? VERSION_NEWER_CODE : VERSION_CODE);
      if (!answer.data) throw new Error('no data channel');
      await pc.setRemoteDescription({ type: 'answer', sdp: answer.data });
      openTimer = setTimeout(() => { if (mine.readyState !== 'open') end(1006); }, OPEN_MS);
    } catch {
      end(1006);
    }
  }
  start();
  return {
    send: (m) => { if (channel?.readyState === 'open') channel.send(JSON.stringify(m)); },
    isOpen: () => channel?.readyState === 'open',
    pc: () => peer,
    onDown: (fn) => {
      down.add(fn);
      return () => down.delete(fn);
    },
  };
}

// The WHEP connection's stand-in (page.js `connectWhep`): the media is on the data channel's own
// connection, which the App sends it on once this Viewer is in its room past the Name gate (no
// second connection, no WHEP token). The connection's tracks go into `stream`; close() takes them
// out and leaves the connection to the data channel. Refused as WHEP's 403 while the connection
// isn't up (the control's reconnecting), which the page tries again. `onEnd` is called once if the
// connection ends while attached (a pc's own `close()` fires no event, and the data channel's drop
// ends it before the page's `failed` listener could see it): the media ends with it, so the page
// drops it and attaches the next connection's once it is up.
export function attachMedia(control, stream, onTrack, onEnd = () => {}) {
  const pc = control.pc();
  if (!pc || pc.connectionState !== 'connected') throw Object.assign(new Error('the connection is not up'), { status: 403 });
  const tracks = pc.getReceivers().map((receiver) => receiver.track);
  for (const track of tracks) stream.addTrack(track);
  onTrack();
  const off = control.onDown(onEnd);
  return { pc, close: () => { off(); for (const track of tracks) stream.removeTrack(track); } };
}
