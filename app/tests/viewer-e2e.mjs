// The Windows e2e of issue #27: the real App, headless, and headless Chromium Viewers on its network
// listener. Windows only (real capture and FFmpeg): it does not run in the Linux suite.
//
//   npm install --no-save playwright && npx playwright install chromium
//   node app/tests/viewer-e2e.mjs [path\to\live6ix-open.exe]
//
// Needs Node 22 or later, a built App (`cargo build` in app/; default
// app/target/debug/live6ix-open.exe), `ffmpeg.exe` next to it or named by
// SCREEN_SHARE_FFMPEG, and one monitor. It checks that:
// - the App's checked Reach holds the viewer link, on 127.0.0.1 as the App is on loopback alone
//   (SCREEN_SHARE_DIRECT_LOOPBACK, issue #90), and nothing answers without the Link secret or with a wrong
//   one. The Viewers open it under the address `AS_LAN`, which Chromium takes to 127.0.0.1: loopback would
//   be a secure context, which no Viewer's page on a LAN link is;
// - a Viewer watches with under a second of delay in its jitter buffer, a proxy for sub-second
//   latency on a LAN (no clock is shared with the capture);
// - a Viewer that can't play sound without a gesture plays muted, and a tap on "Turn on sound"
//   turns it on;
// - the volume and the mute that Viewer sets are what its next visit starts with, and the page's own mute
//   is not kept;
// - the Host page's count says 2 watching;
// - a Restart (720p) reconnects the player by itself;
// - End stream shows the End screen.
//
// E2E_CODEC=h264|h265|av1 asks for that codec instead of Auto's, and checks it is what plays.
// E2E_REPLAY=1 turns Replay on. E2E_GOP=<1-10> sets the keyframe interval (Advanced), so the time
// Viewer 2 takes to play once it joins mid-stream shows whether FFmpeg made it a keyframe on request
// (the `keyframe` command) or it waited for the GOP's.
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';
import { chromium } from 'playwright';

const exe = process.argv[2] ?? fileURLToPath(new URL('../target/debug/live6ix-open.exe', import.meta.url));
const ON_AIR_MS = 30000;
const STEP_MS = 10000;
const AS_LAN = '192.0.2.10'; // RFC 5737: nobody's

// The App's config and its Clips in a folder of this run's: the Broadcaster's own are never touched.
const dir = mkdtempSync(join(tmpdir(), 'viewer-e2e-'));
const app = spawn(exe, [], {
  env: { ...process.env, SCREEN_SHARE_HEADLESS: '1', SCREEN_SHARE_NO_BROWSER: '1', SCREEN_SHARE_DIRECT_LOOPBACK: '1', SCREEN_SHARE_CONFIG: join(dir, 'config.json'), SCREEN_SHARE_CLIPS: join(dir, 'clips'), SCREEN_SHARE_LOCAL: join(dir, 'local') },
  stdio: ['pipe', 'pipe', 'inherit'],
});
const exited = new Promise((resolve) => app.on('exit', (code) => resolve(code)));
const printed = {};
const lines = new Map();
const line = (type) => new Promise((resolve) => (printed[type] ? resolve(printed[type]) : lines.set(type, resolve)));
createInterface({ input: app.stdout }).on('line', (text) => {
  if (!text.startsWith('event ')) return;
  const event = JSON.parse(text.slice('event '.length));
  if (printed[event.type] || (event.type === 'reach' && !event.checks)) return; // the Reach once checked
  printed[event.type] = event.url ?? event;
  lines.get(event.type)?.(printed[event.type]);
});

const within = (ms, promise, what) => Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(new Error(`no ${what} in ${ms} ms`)), ms))]);

// The Host page's control socket, as host-page-e2e.mjs drives it.
async function hostSocket(url) {
  const ws = new WebSocket(`ws://${url.host}/api/ws/${url.pathname.slice(1)}`);
  const waiting = [];
  const latest = {};
  ws.addEventListener('message', (e) => {
    const m = JSON.parse(e.data);
    latest[m.type] = m;
    if (process.env.E2E_DEBUG && ['count', 'viewers', 'state'].includes(m.type)) console.log(JSON.stringify(m).slice(0, 300));
    for (const w of [...waiting]) if (w.test(m)) { waiting.splice(waiting.indexOf(w), 1); w.resolve(m); }
  });
  await within(STEP_MS, new Promise((resolve) => ws.addEventListener('open', resolve)), 'socket open');
  const next = (test, ms, what) => within(ms, new Promise((resolve) => waiting.push({ test, resolve })), what);
  // The message may have come before the wait began (a Viewer's count goes up while another is still starting to play): the latest of its type counts too.
  const now = (type, test, ms, what) => (latest[type] && test(latest[type]) ? Promise.resolve(latest[type]) : next(test, ms, what));
  return { next, now, send: (m) => ws.send(JSON.stringify(m)), state: (s, ms) => next((m) => m.type === 'state' && m.state === s, ms, `state ${s}`) };
}

// Plays: frames decoded and time moving.
const playing = (page) => page.waitForFunction(() => {
  const v = document.querySelector('#stage video');
  return v && v.readyState >= 2 && v.currentTime > 0 && !v.paused;
}, null, { timeout: ON_AIR_MS });

// H.265 only decodes in the full Chromium (its hardware decoder), not in Playwright's headless shell.
const browser = await chromium.launch({ channel: process.env.E2E_CODEC === 'h265' ? 'chromium' : undefined, args: ['--autoplay-policy=document-user-activation-required', `--host-resolver-rules=MAP ${AS_LAN} 127.0.0.1`] });
try {
  const host = new URL(await within(STEP_MS * 6, line('host_page'), 'host_page line'));
  // The LAN link, among the checked Reach's links: the `link` line is the internet one when a Path
  // holds, and no link is printed while the checks run (issue #63).
  const reach = await within(STEP_MS * 6, line('reach'), 'reach line');
  const link = new URL(reach.links.find((l) => l.path === 'lan').url);
  assert.equal(link.hostname, '127.0.0.1', 'the listener is on loopback alone, and so is its link');
  const watched = new URL(link);
  watched.hostname = AS_LAN;
  const secret = link.pathname.slice(1);
  assert.match(secret, /^[a-z2-7]{26}$/, 'a 130-bit Link secret');
  const wrong = [...secret].reverse().join('');
  for (const path of ['/', `/${wrong}`, '/static/page.js', `/${wrong}/static/page.js`, `/api/ws/${wrong}`]) {
    const r = await fetch(new URL(path, link));
    assert.equal(r.status, 404, path);
    assert.equal((await r.text()).length, 0, `${path}: nothing in the body`);
  }
  const offer = await fetch(new URL(`/${wrong}/direct`, link), { method: 'POST', headers: { 'Content-Type': 'application/sdp' }, body: 'v=0' });
  assert.equal(offer.status, 404, 'WHEP without the secret');

  const control = await hostSocket(host);
  const stopped = control.state('stopped', STEP_MS * 6);
  const ok = control.next((m) => m.type === 'hello_ok', STEP_MS, 'hello_ok');
  control.send({ type: 'hello', role: 'host', secret: decodeURIComponent(host.hash.slice(1)) });
  await ok;
  const first = await stopped;
  const config = { ...first.config, source: { type: 'monitor', index: 0 }, codec: process.env.E2E_CODEC ?? 'auto', resolution: 1080, transmit: true, replay: Boolean(process.env.E2E_REPLAY), ...(process.env.E2E_GOP ? { advanced: { preset: 'p4', tune: 'll', spatialAq: false, multipass: 'off', keyframeSec: Number(process.env.E2E_GOP) } } : {}) };
  control.send({ type: 'configure', config });
  control.send({ type: 'start' });
  const air = await control.state('streaming', ON_AIR_MS);
  if (process.env.E2E_CODEC) assert.equal(air.codec, process.env.E2E_CODEC, `${process.env.E2E_CODEC} on air`);
  console.log(`on air${air.codec ? ` as ${air.codec}` : ''}`);

  // A Viewer through the gate with a real key press: the gesture lets it play with sound.
  const viewer = await browser.newPage();
  // The page's peer connections, for their stats.
  await viewer.addInitScript(() => {
    const Native = window.RTCPeerConnection;
    window.__pcs = [];
    window.RTCPeerConnection = function (...args) { const pc = new Native(...args); window.__pcs.push(pc); return pc; };
    window.RTCPeerConnection.prototype = Native.prototype;
  });
  await viewer.goto(watched.href);
  assert.equal(await viewer.evaluate(() => isSecureContext), false, 'as on a LAN link');
  await viewer.fill('#gate-name', 'Ana');
  await viewer.press('#gate-name', 'Enter');
  await playing(viewer).catch(async (e) => {
    // What the Viewer received tells a transport fault from a decoder one.
    const got = await viewer.evaluate(async () => {
      const out = [];
      for (const pc of window.__pcs) for (const s of (await pc.getStats()).values()) if (s.type === 'inbound-rtp') out.push({ kind: s.kind, packets: s.packetsReceived, lost: s.packetsLost, received: s.framesReceived, frames: s.framesDecoded, keys: s.keyFramesDecoded, plis: s.pliCount, nacks: s.nackCount, drop: s.framesDropped, decoder: s.decoderImplementation });
      return out;
    });
    console.log('inbound-rtp', JSON.stringify(got));
    throw e;
  });
  const delay = await viewer.evaluate(async () => {
    await new Promise((r) => setTimeout(r, 3000));
    for (const s of (await window.__pcs.at(-1).getStats()).values()) if (s.type === 'inbound-rtp' && s.kind === 'video') return s.jitterBufferDelay / s.jitterBufferEmittedCount;
    return null;
  });
  assert.ok(delay != null && delay < 1, `jitter buffer ${delay} s`);
  console.log(`Viewer 1 watches, jitter buffer ${(delay * 1000).toFixed(0)} ms`);

  // A second Viewer passes the gate without a gesture: muted autoplay, then a tap for sound.
  // Playwright's evaluate/waitForFunction pass CDP userGesture:true, which sets Chromium's
  // userActivation before WHEP connects; gate unmuted play() on a real trusted DOM event instead.
  const muted = await browser.newPage();
  await muted.addInitScript(() => {
    let gesture = false;
    const mark = (e) => { if (e.isTrusted) gesture = true; };
    for (const ev of ['pointerdown', 'keydown', 'click']) addEventListener(ev, mark, true);
    document.addEventListener('DOMContentLoaded', () => {
      const v = document.querySelector('#stage video');
      if (v) v.autoplay = false;
    });
    const play = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function (...args) {
      if (!this.muted && !gesture) {
        return Promise.reject(new DOMException('play() failed because the user didn\'t interact with the document first.', 'NotAllowedError'));
      }
      return play.apply(this, args);
    };
  });
  await muted.goto(watched.href);
  // No trusted input at all (Playwright's fill would be one): the page never gets an activation.
  const joined = Date.now();
  const pass = () => muted.evaluate(() => {
    document.getElementById('gate-name').value = 'Bia';
    document.getElementById('gate-form').requestSubmit();
  });
  const sound = () => muted.evaluate(() => {
    const v = document.querySelector('#stage video');
    return { muted: v.muted, volume: v.volume, button: !document.getElementById('unmute').hidden, kept: localStorage.getItem('viewer-sound') };
  });
  await pass();
  await playing(muted);
  console.log(`Viewer 2 joined mid-stream and played ${Date.now() - joined} ms later`);
  assert.deepEqual(await sound(), { muted: true, volume: 1, button: true, kept: null }, 'plays muted, which is no choice of the Viewer\'s');
  await muted.click('#unmute');
  assert.equal((await sound()).muted, false, 'the tap turned the sound on');
  console.log('Viewer 2: muted autoplay, tap for sound');

  // The next visit starts with the volume and the mute this one leaves.
  await muted.evaluate(() => { const v = document.querySelector('#stage video'); v.volume = 0.25; v.muted = true; });
  const kept = JSON.stringify({ muted: true, volume: 0.25 });
  await muted.waitForFunction((text) => localStorage.getItem('viewer-sound') === text, kept, { timeout: STEP_MS });
  await muted.reload();
  await pass();
  await playing(muted);
  assert.deepEqual(await sound(), { muted: true, volume: 0.25, button: false, kept }, 'the next visit starts with them');
  console.log('Viewer 2: the volume and the mute are kept');

  await control.now('count', (m) => m.watching === 2, STEP_MS, 'count 2');
  await viewer.waitForFunction(() => document.getElementById('count').textContent === '2', null, { timeout: STEP_MS });
  console.log('2 watching');

  // A Restart: the player reconnects by itself.
  control.send({ type: 'configure', config: { ...config, resolution: 720 } });
  await control.state('restarting', STEP_MS);
  await control.state('streaming', ON_AIR_MS);
  await viewer.waitForFunction(() => document.querySelector('#stage video').videoHeight === 720, null, { timeout: ON_AIR_MS });
  await playing(viewer);
  console.log('Restart: Viewer 1 reconnected on its own');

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
  // A killed App's files stay open a moment longer on Windows (EBUSY, EPERM): tried again, and a folder that
  // stays is said, not thrown, which would end the run on it instead of the failure above.
  try {
    rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  } catch (e) {
    console.warn(`left behind: ${dir} (${e.message})`);
  }
}
