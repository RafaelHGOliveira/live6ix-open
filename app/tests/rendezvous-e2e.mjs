// The Windows e2e of issue #33, the Punched path: the real App, headless, made to leave only the
// Punched path (SCREEN_SHARE_PUNCHED), with a local Nostr relay, a local STUN responder and the
// locally built Rendezvous page, and a headless Chromium Viewer on its link. Windows only (real
// capture and FFmpeg): it does not run in the Linux suite.
//
//   npm install --no-save playwright ws && npx playwright install chromium
//   node app/tests/rendezvous-e2e.mjs [path\to\live6ix-open.exe]
//
// Needs Node 22 or later, a built App (`cargo build` in app/; default
// app/target/debug/live6ix-open.exe), `ffmpeg.exe` next to it or named by
// SCREEN_SHARE_FFMPEG, and one monitor. Nothing leaves the PC: the relay,
// the STUN server and the page are on 127.0.0.1, and the App's config (a temporary one,
// SCREEN_SHARE_CONFIG) names them. It checks that:
// - the Reach reads "Friends anywhere can try; some networks may not connect" and the link is the
//   Rendezvous page's, the Link secret and the room key in its fragment;
// - the relay never sees the room key, the Link secret, an SDP or a name;
// - the Viewer passes the Name gate, joins the room through the data channel (the Host page's
//   count says 1 watching) and watches;
// - chat goes both ways between the Viewer and the Host page;
// - End stream shows the End screen.
//
// One connection carries the data channel and the media (issue #76): the relay sees one offer and
// its answer, and no second one for the media. E2E_CODEC=h264|h265|av1 asks for that codec instead
// of Auto's, and checks it is what plays.
import { spawn } from 'node:child_process';
import { createSocket } from 'node:dgram';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { extname, join, normalize } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { WebSocketServer } from 'ws';
import { build } from '../../scripts/build-rendezvous.mjs';

const exe = process.argv[2] ?? fileURLToPath(new URL('../target/debug/live6ix-open.exe', import.meta.url));
const ON_AIR_MS = 30000;
const STEP_MS = 10000;
const within = (ms, promise, what) => Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(new Error(`no ${what} in ${ms} ms`)), ms))]);
const listening = (server) => new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server.address().port)));

// A local Nostr relay (NIP-01): REQ, CLOSE and EVENT, every event passed on to the subscriptions it
// matches and kept nowhere, as for ephemeral events. `seen`: every event it was sent, as text.
const seen = [];
const relay = new WebSocketServer({ host: '127.0.0.1', port: 0 });
await new Promise((resolve) => relay.on('listening', resolve));
const matches = (filter, event) => Object.entries(filter).every(([name, wanted]) => {
  if (name === 'kinds') return wanted.includes(event.kind);
  if (name === 'limit' || name === 'since') return true;
  if (name.length === 2 && name[0] === '#') return event.tags.some((t) => t[0] === name[1] && wanted.includes(t[1]));
  return false;
});
relay.on('connection', (ws) => {
  ws.subs = new Map();
  ws.on('message', (data) => {
    const m = JSON.parse(String(data));
    if (m[0] === 'REQ') {
      ws.subs.set(m[1], m[2]);
      ws.send(JSON.stringify(['EOSE', m[1]]));
    } else if (m[0] === 'CLOSE') {
      ws.subs.delete(m[1]);
    } else if (m[0] === 'EVENT') {
      seen.push(JSON.stringify(m[1]));
      ws.send(JSON.stringify(['OK', m[1].id, true, '']));
      for (const other of relay.clients) for (const [sub, filter] of other.subs) if (matches(filter, m[1])) other.send(JSON.stringify(['EVENT', sub, m[1]]));
    }
  });
});
const relayUrl = `ws://127.0.0.1:${relay.address().port}/`;

// A STUN server on loopback: it names the address each Binding request came from.
const stun = createSocket('udp4');
stun.on('message', (msg, from) => {
  if (msg.length < 20 || msg.readUInt16BE(0) !== 0x0001) return;
  const answer = Buffer.alloc(32);
  answer.writeUInt16BE(0x0101, 0);
  answer.writeUInt16BE(12, 2);
  msg.copy(answer, 4, 4, 20);
  answer.writeUInt16BE(0x0020, 20);
  answer.writeUInt16BE(8, 22);
  answer.writeUInt16BE(0x0001, 24);
  answer.writeUInt16BE(from.port ^ 0x2112, 26);
  answer.writeUInt32BE((from.address.split('.').reduce((a, o) => a * 256 + Number(o), 0) ^ 0x2112a442) >>> 0, 28);
  stun.send(answer, from.port, from.address);
});
await new Promise((resolve) => stun.bind(0, '127.0.0.1', resolve));

// The Rendezvous page, built with the local relay, served as GitHub Pages would: under a subpath.
const dir = mkdtempSync(join(tmpdir(), 'rendezvous-e2e-'));
const site = join(dir, 'site');
build(site, [relayUrl]);
const TYPES = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.png': 'image/png', '.svg': 'image/svg+xml' };
const pages = createServer((req, res) => {
  const path = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  if (!path.startsWith('/live6ix-open/')) return res.writeHead(404).end();
  const file = normalize(join(site, path.slice('/live6ix-open/'.length) || 'index.html'));
  try {
    const body = readFileSync(file.startsWith(site) && !file.endsWith('\\') && extname(file) ? file : join(site, 'index.html'));
    res.writeHead(200, { 'Content-Type': TYPES[extname(file)] ?? TYPES['.html'] }).end(body);
  } catch {
    res.writeHead(404).end();
  }
});
const rendezvous = `http://127.0.0.1:${await listening(pages)}/live6ix-open/`;

const config = join(dir, 'config.json');
writeFileSync(config, JSON.stringify({ stun_servers: [`127.0.0.1:${stun.address().port}`], relays: [relayUrl], rendezvous }));
const app = spawn(exe, [], {
  env: { ...process.env, SCREEN_SHARE_HEADLESS: '1', SCREEN_SHARE_NO_BROWSER: '1', SCREEN_SHARE_DIRECT_LOOPBACK: '1', SCREEN_SHARE_PUNCHED: '1', SCREEN_SHARE_CONFIG: config, SCREEN_SHARE_CLIPS: join(dir, 'clips'), SCREEN_SHARE_LOCAL: join(dir, 'local') },
  stdio: ['pipe', 'pipe', 'inherit'],
});
const exited = new Promise((resolve) => app.on('exit', (code) => resolve(code)));
const events = [];
const waiting = [];
createInterface({ input: app.stdout }).on('line', (text) => {
  if (!text.startsWith('event ')) return;
  const event = JSON.parse(text.slice('event '.length));
  events.push(event);
  for (const w of [...waiting]) if (w.test(event)) { waiting.splice(waiting.indexOf(w), 1); w.resolve(event); }
});
const printed = (test, ms, what) => within(ms, new Promise((resolve) => {
  const already = events.find(test);
  if (already) resolve(already);
  else waiting.push({ test, resolve });
}), what);

// The Host page's control socket, as host-page-e2e.mjs drives it.
async function hostSocket(url) {
  const ws = new WebSocket(`ws://${url.host}/api/ws/${url.pathname.slice(1)}`);
  const pending = [];
  ws.addEventListener('message', (e) => {
    const m = JSON.parse(e.data);
    for (const w of [...pending]) if (w.test(m)) { pending.splice(pending.indexOf(w), 1); w.resolve(m); }
  });
  await within(STEP_MS, new Promise((resolve) => ws.addEventListener('open', resolve)), 'socket open');
  const next = (test, ms, what) => within(ms, new Promise((resolve) => pending.push({ test, resolve })), what);
  return { next, send: (m) => ws.send(JSON.stringify(m)), state: (s, ms) => next((m) => m.type === 'state' && m.state === s, ms, `state ${s}`) };
}

// H.265 only decodes in the full Chromium (its hardware decoder), not in Playwright's headless shell.
const browser = await chromium.launch({ channel: process.env.E2E_CODEC === 'h265' ? 'chromium' : undefined });
try {
  const host = new URL((await printed((e) => e.type === 'host_page', STEP_MS * 6, 'host_page line')).url);
  const reach = await printed((e) => e.type === 'reach' && e.reach === 'try', STEP_MS * 6, 'the Punched reach');
  assert.equal(reach.text, 'Friends anywhere can try; some networks may not connect');
  assert.deepEqual(reach.tried, ['mapped', 'punched'], 'the silent router maps nothing: the Punched path');
  const link = (await printed((e) => e.type === 'link' && e.url.startsWith(rendezvous), STEP_MS, 'the Punched link')).url;
  const [secret, key] = new URL(link).hash.slice(1).split('.');
  assert.match(secret, /^[a-z2-7]{26}$/, 'the Link secret');
  assert.match(key, /^[A-Za-z0-9_-]{43}$/, 'the room key');
  console.log('the Punched link');

  const control = await hostSocket(host);
  const stopped = control.state('stopped', STEP_MS * 6);
  const ok = control.next((m) => m.type === 'hello_ok', STEP_MS, 'hello_ok');
  control.send({ type: 'hello', role: 'host', secret: decodeURIComponent(host.hash.slice(1)) });
  await ok;
  const first = await stopped;
  control.send({ type: 'configure', config: { ...first.config, source: { type: 'monitor', index: 0 }, codec: process.env.E2E_CODEC ?? 'auto', resolution: 1080, transmit: true } });
  control.send({ type: 'start' });
  const air = await control.state('streaming', ON_AIR_MS);
  if (process.env.E2E_CODEC) assert.equal(air.codec, process.env.E2E_CODEC, `${process.env.E2E_CODEC} on air`);
  console.log(`on air${air.codec ? ` as ${air.codec}` : ''}`);

  const viewer = await browser.newPage();
  // The page's peer connections, to drop the data channel's in the middle of the Stream.
  await viewer.addInitScript(() => {
    const Native = window.RTCPeerConnection;
    window.__pcs = [];
    window.RTCPeerConnection = function (...args) { const pc = new Native(...args); window.__pcs.push(pc); return pc; };
    window.RTCPeerConnection.prototype = Native.prototype;
  });
  await viewer.goto(link);
  await viewer.waitForFunction(() => location.hash === '', null, { timeout: STEP_MS });
  assert.equal(new URL(viewer.url()).hash, '', 'the secret and the key left the address bar');
  await viewer.fill('#gate-name', 'Ana');
  await viewer.press('#gate-name', 'Enter');
  await control.next((m) => m.type === 'count' && m.watching === 1, ON_AIR_MS, 'count 1');
  await viewer.waitForFunction(() => {
    const v = document.querySelector('#stage video');
    return v && v.readyState >= 2 && v.currentTime > 0 && !v.paused;
  }, null, { timeout: ON_AIR_MS });
  console.log('the Viewer joined through the data channel and watches');

  // The media rides the data channel's connection: when that drops in the middle of the Stream, the page
  // connects again and the video must come back on the new connection (issue #76).
  await viewer.evaluate(() => window.__pcs.at(-1).close());
  // (waitForFunction doesn't wait for an async predicate: this polls from here.) The new connection's
  // tracks are the stream's, and its video decodes.
  const comeBack = () => viewer.evaluate(async () => {
    const pc = window.__pcs.at(-1);
    if (window.__pcs.length < 2 || pc.connectionState !== 'connected') return false;
    const tracks = document.querySelector('#stage video').srcObject.getTracks();
    if (!pc.getReceivers().some((r) => tracks.includes(r.track))) return false;
    for (const s of (await pc.getStats()).values()) if (s.type === 'inbound-rtp' && s.kind === 'video' && s.framesDecoded > 30) return true;
    return false;
  });
  let back = false;
  for (const end = Date.now() + ON_AIR_MS; !back && Date.now() < end; ) {
    await new Promise((resolve) => setTimeout(resolve, 500));
    back = await comeBack();
  }
  assert.ok(back, 'the video came back on the new connection after the data channel dropped');
  console.log('the data channel dropped and the video came back on the new connection');

  const heard = control.next((m) => m.type === 'chat' && m.text === 'oi from the punched path', STEP_MS, 'the Viewer\'s chat');
  await viewer.fill('#chat-body input', 'oi from the punched path');
  await viewer.press('#chat-body input', 'Enter');
  assert.equal((await heard).name, 'Ana');
  control.send({ type: 'chat_send', text: 'oi from the host' });
  await viewer.waitForFunction(() => document.getElementById('chat-body').textContent.includes('oi from the host'), null, { timeout: STEP_MS });
  console.log('chat both ways');

  for (const text of seen) {
    const { content, ...rest } = JSON.parse(text);
    assert.match(content, /^[A-Za-z0-9_-]+$/, 'sealed: nothing readable in the content');
    for (const what of [key, secret, 'v=0', 'Ana', 'oi from']) assert.ok(!JSON.stringify(rest).includes(what), `the relay saw ${what}`);
    for (const what of [key, secret]) assert.ok(!content.includes(what), `the relay saw ${what}`);
  }
  // The one offer of the connection and its answer: the media has no offer of its own.
  assert.ok(seen.length >= 2, 'the offer and its answer went through the relay');
  console.log(`the relay saw ${seen.length} events, none with the key, the secret, an SDP or a name`);

  control.send({ type: 'quit' });
  await viewer.waitForSelector('#end-screen:not([hidden])', { timeout: STEP_MS });
  assert.equal(await within(STEP_MS, exited, 'exit'), 0, 'End stream quits the App');
  console.log('End stream: the End screen');
  console.log('ok');
} catch (e) {
  app.kill();
  console.error(e);
  process.exitCode = 1;
} finally {
  await browser.close();
  relay.close();
  stun.close();
  pages.close();
  rmSync(dir, { recursive: true, force: true });
}
