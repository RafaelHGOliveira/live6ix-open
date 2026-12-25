// The Windows e2e of issue #26: the real App, headless, driven over its local control WebSocket the
// way the Host page drives it. Windows only (real capture and FFmpeg): it does not run in
// the Linux suite.
//
//   node app/tests/host-page-e2e.mjs [path\to\live6ix-open.exe]
//
// Needs Node 22 or later (its WebSocket), a built App (`cargo build` in app/; default
// app/target/debug/live6ix-open.exe), `ffmpeg.exe` next to it or named by
// SCREEN_SHARE_FFMPEG, and one monitor. It checks that:
// - the App prints the Host page's address, on 127.0.0.1, and serves the page there;
// - the listener refuses the same port on every other address of this PC;
// - with SCREEN_SHARE_DIRECT_LOOPBACK, as every e2e script sets it, no socket of the App or, on air, of the
//   FFmpeg it runs is open outside loopback, so Windows asks for no Firewall rule (issue #90);
// - it is a first launch (issue #38): no config.json yet (SCREEN_SHARE_CONFIG names one in a fresh
//   folder), and Start alone, with nothing configured or answered first, goes on air with the
//   defaults (the main monitor, Transmit on);
// - Encode on (issue #135) goes CPU, GPU, CPU in the one Live, with a codec only the GPU makes picked by
//   hand and a Bitrate from table: each is one Restart, the stats name that side's encoder, new frames come
//   after it, the CPU warning comes and goes, and the choice and the kept codec are in config.json at the
//   end. It needs an encoder approved on each side, and says so and goes on without one;
// - Start goes on air (FFmpeg sending RTP to the App's media hub), Pause stops, Resume goes
//   on air again, and End stream tells the page `ended` and quits the App with code 0.
//
// With Playwright's Chromium installed (as for viewer-e2e.mjs) a headless, muted Viewer also decodes the
// picture after each of those Restarts; without it the run says that only FFmpeg's frames were checked.
//
// E2E_CODEC=h264|h265|av1 puts that codec on air instead of the defaults' (Auto), and checks the
// state names it.
import { execFileSync, spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { networkInterfaces, tmpdir } from 'node:os';
import { mkdtempSync, existsSync, readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { connect } from 'node:net';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';
import { autoBitrate } from '../../server/public/bitrate.js';

const exe = process.argv[2] ?? fileURLToPath(new URL('../target/debug/live6ix-open.exe', import.meta.url));
const ON_AIR_MS = 30000;
const STEP_MS = 10000;

// A first launch: an empty folder for config.json and the Clips.
const fresh = mkdtempSync(join(tmpdir(), 'live6ix-first-run-'));
const config = join(fresh, 'config.json');
const app = spawn(exe, [], {
  env: { ...process.env, SCREEN_SHARE_HEADLESS: '1', SCREEN_SHARE_NO_BROWSER: '1', SCREEN_SHARE_DIRECT_LOOPBACK: '1', SCREEN_SHARE_CONFIG: config, SCREEN_SHARE_CLIPS: join(fresh, 'clips'), SCREEN_SHARE_LOCAL: join(fresh, 'local') },
  stdio: ['pipe', 'pipe', 'inherit'],
});
const exited = new Promise((resolve) => app.on('exit', (code) => resolve(code)));
let hostPage = null;
const gotHostPage = new Promise((resolve) => {
  createInterface({ input: app.stdout }).on('line', (line) => {
    if (!line.startsWith('event ')) return;
    const event = JSON.parse(line.slice('event '.length));
    if (event.type === 'host_page' && !hostPage) resolve(hostPage = event.url);
  });
});

const within = (ms, promise, what) => Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(new Error(`no ${what} in ${ms} ms`)), ms))]);

function refused(host, port) {
  return new Promise((resolve) => {
    const socket = connect({ host, port });
    socket.on('connect', () => { socket.destroy(); resolve(false); });
    socket.on('error', () => resolve(true));
  });
}

// Every address the App and the processes it runs (`ffmpeg`: FFmpeg must be among them) listen on (TCP) or
// have a UDP socket on is loopback.
function onLoopbackAlone(when, { ffmpeg = false } = {}) {
  const query = `$of = @(${app.pid}) + @(Get-CimInstance Win32_Process -Filter 'ParentProcessId=${app.pid}').ProcessId; @(Get-NetTCPConnection -State Listen -OwningProcess $of -ErrorAction Ignore; Get-NetUDPEndpoint -OwningProcess $of -ErrorAction Ignore) | ForEach-Object { '{0} {1}' -f $_.OwningProcess, $_.LocalAddress }`;
  const open = execFileSync('powershell.exe', ['-NoProfile', '-Command', query], { encoding: 'utf8' }).split(/\r?\n/).filter(Boolean).map((line) => line.split(' '));
  assert.ok(open.some(([pid]) => Number(pid) === app.pid), `${when}: Windows lists no socket of the App`);
  if (ffmpeg) assert.ok(open.some(([pid]) => Number(pid) !== app.pid), `${when}: Windows lists no socket of FFmpeg`);
  assert.deepEqual(open.filter(([, address]) => !['127.0.0.1', '::1'].includes(address)), [], `${when}: a socket outside loopback`);
}

// A headless, muted Viewer past the Name gate; null without Playwright.
let browser = null;
async function joinAsViewer(link) {
  const playwright = await import('playwright').catch(() => null);
  if (!playwright) return null;
  // H.265 only decodes in the full Chromium, still headless (viewer-e2e.mjs).
  browser = await playwright.chromium.launch({ channel: process.env.E2E_CODEC === 'h265' ? 'chromium' : undefined, args: ['--mute-audio'] });
  const page = await browser.newPage();
  await page.goto(link);
  await page.fill('#gate-name', 'Ana');
  await page.press('#gate-name', 'Enter');
  return page;
}

// The Viewer decodes new frames: at least 10 more in a second. A count that went back is the new
// connection's after a Restart, and is asked again.
async function decodes(viewer, when) {
  const frames = () => viewer.evaluate(() => {
    const v = document.querySelector('#stage video');
    return v.readyState >= 2 && !v.paused ? v.getVideoPlaybackQuality().totalVideoFrames : null;
  });
  for (const deadline = Date.now() + ON_AIR_MS; Date.now() < deadline;) {
    const before = await frames();
    await new Promise((resolve) => setTimeout(resolve, 1000));
    const after = await frames();
    if (before != null && after != null && after - before >= 10) return;
  }
  assert.fail(`${when}: the Viewer decodes no new frame`);
}

try {
  const url = new URL(await within(STEP_MS * 6, gotHostPage, 'host_page line'));
  assert.equal(url.hostname, '127.0.0.1', 'the Host page is on loopback');
  onLoopbackAlone('while the Reach is checked');
  const key = decodeURIComponent(url.hash.slice(1));
  const page = url.pathname.slice(1);
  const served = await fetch(new URL(url.pathname, url));
  assert.equal(served.status, 200);
  assert.match(await served.text(), /src="\/static\/page\.js"/);

  const others = Object.values(networkInterfaces()).flat().filter((a) => a && !a.internal && a.family === 'IPv4').map((a) => a.address);
  for (const address of others) assert.ok(await refused(address, Number(url.port)), `${address}:${url.port} took a connection`);
  console.log(`refused on ${others.length ? others.join(', ') : 'no other address (none found)'}`);

  const ws = new WebSocket(`ws://${url.host}/api/ws/${page}`);
  const waiting = [];
  const latest = {};
  const states = [];
  ws.addEventListener('message', (e) => {
    const m = JSON.parse(e.data);
    latest[m.type] = m;
    if (m.type === 'state') states.push(m);
    for (const w of [...waiting]) if (w.test(m)) { waiting.splice(waiting.indexOf(w), 1); w.resolve(m); }
  });
  const next = (test, ms, what) => within(ms, new Promise((resolve) => waiting.push({ test, resolve })), what);
  const send = (m) => ws.send(JSON.stringify(m));
  const state = (s, ms) => next((m) => m.type === 'state' && m.state === s, ms, `state ${s}`);
  await within(STEP_MS, new Promise((resolve) => ws.addEventListener('open', resolve)), 'socket open');

  const ok = next((m) => m.type === 'hello_ok', STEP_MS, 'hello_ok');
  const stopped = state('stopped', STEP_MS * 6);
  send({ type: 'hello', role: 'host', secret: key });
  await ok;
  const first = await stopped;
  assert.equal(first.connected, true);
  assert.equal(existsSync(config), false, 'a first launch: no config.json yet');
  // `transmit` is left out of the state while on (protocol.rs), and the page reads it missing as on.
  assert.deepEqual([first.config.source, first.config.transmit !== false], [{ type: 'monitor', index: 0 }, true], 'the defaults of an empty config');

  // A codec asked for (E2E_CODEC) is configured first; with none, Start alone is the first-launch check.
  const wanted = process.env.E2E_CODEC;
  if (wanted) send({ type: 'configure', config: { ...first.config, codec: wanted } });
  send({ type: 'start' });
  const air = await state('streaming', ON_AIR_MS);
  if (wanted) assert.equal(air.codec, wanted, `${wanted} on air`);
  console.log(`Start: on air${wanted ? ` as ${wanted}` : ', on a first launch, with nothing configured or answered first'}`);
  onLoopbackAlone('on air', { ffmpeg: true });
  console.log('no socket of the App or its FFmpeg outside loopback');

  // Encode on: CPU, GPU, CPU in this Live.
  const { encoders } = latest.inventory;
  const switched = [true, false].every((cpu) => encoders.some((e) => (e.cpu === true) === cpu));
  // A codec the CPU doesn't make, so that keeping it shows. Not H.265: Playwright's Chromium can't decode it.
  const kept = wanted ?? (encoders.some((e) => e.codec === 'av1') ? 'av1' : 'auto');
  if (switched) {
    const isLan = (m) => m.type === 'reach' && m.links?.some((l) => l.path === 'lan');
    const reach = latest.reach && isLan(latest.reach) ? latest.reach : await next(isLan, STEP_MS * 6, 'checked Reach');
    const viewer = await joinAsViewer(reach.links.find((l) => l.path === 'lan').url);
    if (viewer) await decodes(viewer, 'before the switch');
    else console.log('Playwright isn\'t installed: the picture is checked by FFmpeg\'s new frames alone');
    for (const [i, encodeOn] of ['cpu', 'gpu', 'cpu'].entries()) {
      const label = `Encode on ${encodeOn} (${i + 1} of 3)`;
      const from = states.length;
      const { encodeOn: before, ...current } = latest.state.config;
      send({ type: 'configure', config: { ...current, codec: kept, bitrateFromTable: true, ...(encodeOn === 'cpu' ? { encodeOn } : {}) } });
      await state('restarting', STEP_MS);
      const { codec, config: aired } = await state('streaming', ON_AIR_MS);
      assert.deepEqual([aired.encodeOn ?? 'gpu', aired.codec], [encodeOn, kept], `${label}: the choice, and the codec kept`);
      if (encodeOn === 'cpu') assert.equal(codec, 'h264', `${label}: H.264 on air`);
      else if (kept !== 'auto') assert.equal(codec, kept, `${label}: the codec is back`);
      assert.equal(aired.bitrateKbps, autoBitrate(codec, aired.resolution, aired.fps), `${label}: the bitrate follows ${codec}'s table`);
      // The samples of this FFmpeg alone: the one before it is gone at `restarting`. Its first may be short of frames.
      const encoder = encoders.find((e) => e.codec === codec && (e.cpu === true) === (encodeOn === 'cpu')).encoder;
      let fps = 0;
      for (let sample = 0; sample < 8 && fps < aired.fps / 2; sample++) {
        const stats = await next((m) => m.type === 'stats', STEP_MS, 'stats');
        assert.equal(stats.encoder, encoder, `${label}: the stats name its encoder`);
        fps = stats.fps;
      }
      assert.ok(fps >= aired.fps / 2, `${label}: ${fps} new frames a second for ${aired.fps}`);
      if (viewer) await decodes(viewer, label);
      const since = states.slice(from);
      const restarts = since.filter((s, k) => s.state === 'restarting' && since[k - 1]?.state !== 'restarting').length;
      assert.equal(restarts, 1, `${label}: one Restart, not ${since.map((s) => s.state).join(', ')}`);
      assert.equal(latest.state.warnings.some((w) => w.startsWith('Encoding on the CPU')), encodeOn === 'cpu', `${label}: the CPU warning (${latest.state.warnings.join(' | ')})`);
      console.log(`${label}: ${encoder}, ${fps.toFixed(1)} fps, ${aired.bitrateKbps} kbit/s, one Restart${viewer ? ', the Viewer decodes it' : ''}`);
    }
  } else {
    console.log(`SKIPPED Encode on: it needs an encoder approved on each side, and this PC has ${encoders.map((e) => e.encoder).join(', ') || 'none'}`);
  }

  send({ type: 'stop' });
  await state('stopped', STEP_MS);
  console.log('Pause: stopped');
  send({ type: 'start' });
  await state('streaming', ON_AIR_MS);
  console.log('Resume: on air');

  const ended = next((m) => m.type === 'ended', STEP_MS, 'ended');
  send({ type: 'quit' });
  assert.deepEqual(await ended, { type: 'ended', reason: 'app_closed' });
  assert.equal(await within(STEP_MS, exited, 'exit'), 0, 'End stream quits the App');
  console.log('End stream: the App quit');
  if (switched) {
    const { last } = JSON.parse(readFileSync(config, 'utf8'));
    assert.deepEqual([last.encodeOn, last.codec], ['cpu', kept], 'the choice and the codec kept for the GPU are saved for the next launch');
    console.log('config.json: the CPU and the kept codec saved');
  }
  console.log('ok');
} catch (e) {
  app.kill();
  console.error(e);
  process.exitCode = 1;
} finally {
  await browser?.close();
  rmSync(fresh, { recursive: true, force: true });
}
