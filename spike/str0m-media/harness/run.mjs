// Orchestrates one run of the spike (issue #74): a moving window, the pinned FFmpeg capturing it and
// publishing RTP (mode "spike") or RTSP to MediaMTX (mode "mediamtx", the baseline), real browsers
// watching, and a JSON result of what was measured.
//
//   node run.mjs <config.json>
//
// Config (all optional but name): { name, mode, codec, encoder, gop, fps, kbps, duration, bweKbps,
//   viewers: [{ browser: 'chromium'|'chromium-shell'|'msedge'|'firefox', joinAt: seconds }],
//   loss: [{ at, permille, for }], ffmpeg, scratch, out }
// Env: PW (path to the playwright package), SPIKE_EXE, MEDIAMTX_EXE.
import { spawn, execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, readFileSync, writeFileSync, existsSync, rmSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PW || 'C:/Users/Rafael/Documents/live6ix/live6ix-open/node_modules/playwright');

const cfg = {
  name: 'run', mode: 'spike', codec: 'h264', gop: 2, fps: 60, kbps: 10000, duration: 30, bweKbps: null, viewers: [{ browser: 'chromium', joinAt: 2 }], loss: [],
  ...JSON.parse(readFileSync(process.argv[2], 'utf8')),
};
const scratch = cfg.scratch || join(process.env.TEMP, 'i74');
const out = cfg.out || join(scratch, 'out');
mkdirSync(out, { recursive: true });
const FFMPEG = cfg.ffmpeg || process.env.SCREEN_SHARE_FFMPEG;
const SPIKE = process.env.SPIKE_EXE || join(here, '..', 'target', 'release', 'str0m-media-spike.exe');
const MEDIAMTX = process.env.MEDIAMTX_EXE;
const ENCODER = cfg.encoder || { h264: 'h264_nvenc', h265: 'hevc_nvenc', av1: 'av1_nvenc' }[cfg.codec];
const HTTP = 8085, VPORT = 5004, APORT = 5006;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const kids = [];
const log = (...a) => console.log(`[${((Date.now() - T0) / 1000).toFixed(1)}s]`, ...a);
const T0 = Date.now();

function ps(cmd) { return execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim(); }
const cpuMs = (pid) => Number(ps(`[int64](Get-Process -Id ${pid}).TotalProcessorTime.TotalMilliseconds`));
function run(cmd, args, name, opts = {}) {
  const p = spawn(cmd, args, { stdio: ['ignore', 'pipe', 'pipe'], ...opts });
  const logs = [];
  p.stdout.on('data', (d) => logs.push(d)); p.stderr.on('data', (d) => logs.push(d));
  p.logs = () => Buffer.concat(logs).toString();
  p.name = name; kids.push(p);
  return p;
}
function killAll() { for (const k of kids) { if (!k.pid) { k.kill(); continue; } try { execFileSync('taskkill', ['/PID', String(k.pid), '/T', '/F'], { stdio: 'ignore' }); } catch {} } }
process.on('exit', killAll);

async function main() {
  const result = { config: cfg, started: new Date().toISOString() };
  // 1. The tone and the moving window.
  const wav = join(scratch, 'tone.wav');
  if (!existsSync(wav)) execFileSync('node', [join(here, 'gen-tone.mjs'), wav]);
  const motion = await chromium.launch({ headless: false, args: ['--window-position=0,0', '--window-size=1920,1080', '--disable-background-timer-throttling', '--disable-renderer-backgrounding'] });
  const mpage = await (await motion.newContext({ viewport: null })).newPage();
  await mpage.goto('file:///' + join(here, 'motion.html').replace(/\\/g, '/'));
  await sleep(1500);
  const hwnd = ps(`(Get-Process | Where-Object { $_.MainWindowTitle -like '*I74-MOTION*' } | Select-Object -First 1).MainWindowHandle`);
  if (!hwnd || hwnd === '0') throw new Error('no motion window');
  log('motion window hwnd', hwnd);

  // 2. The server under test.
  let srv, mtx, srvPid;
  const reports = join(out, `${cfg.name}.reports.jsonl`);
  if (cfg.mode === 'spike') {
    srv = run(SPIKE, ['--codec', cfg.codec, '--video-port', VPORT, '--audio-port', APORT, '--http', HTTP, '--reports', reports, ...(cfg.bweKbps ? ['--bwe-kbps', cfg.bweKbps] : [])].map(String), 'spike', cfg.rustLog ? { env: { ...process.env, RUST_LOG: cfg.rustLog } } : {});
    srvPid = srv.pid;
  } else {
    const yml = join(scratch, 'mediamtx.yml');
    writeFileSync(yml, `logLevel: warn\napi: no\nrtsp: yes\nrtspTransports: [tcp]\nrtspAddress: 127.0.0.1:8554\nrtmp: no\nhls: no\nsrt: no\nwebrtc: yes\nwebrtcAddress: 127.0.0.1:${HTTP}\nwebrtcLocalUDPAddress: :8191\nwebrtcLocalTCPAddress: ''\nwebrtcAdditionalHosts: [127.0.0.1]\nwebrtcAllowOrigins: ['*']\npaths:\n  live:\n    source: publisher\n`);
    mtx = run(MEDIAMTX, [yml], 'mediamtx');
    srvPid = mtx.pid;
  }
  if (cfg.mode === 'mediamtx') {
    const { createServer } = await import('node:http');
    const html = readFileSync(join(here, '..', 'viewer.html'));
    const web = createServer((q, r) => { r.setHeader('content-type', 'text/html'); r.end(html); }).listen(8090, '127.0.0.1');
    kids.push({ pid: 0, kill: () => web.close() });
    cfg.pageBase = 'http://127.0.0.1:8090/';
  }
  await sleep(1200);

  // 3. FFmpeg, the App's own chain (app/src/encoders.rs, transmitter/args.rs), RTP or RTSP out.
  const g = String(cfg.fps * cfg.gop), rate = `${cfg.kbps}k`;
  const venc = ['-c:v', ENCODER, '-preset', 'p4', '-tune', 'll', '-rc', 'cbr', '-delay', '0', '-zerolatency', '1', '-b:v', rate, '-maxrate', rate, '-bufsize', rate, '-bf', '0', '-g', g];
  if (cfg.codec === 'h264') venc.push('-profile:v', 'baseline');
  if (cfg.codec === 'h265') venc.push('-profile:v', 'main');
  if (cfg.extraVideo) venc.push(...cfg.extraVideo);
  if (cfg.venc) venc.splice(0, venc.length, ...cfg.venc); // full override, e.g. libopenh264 (the CPU encoder)
  const filter = `gfxcapture=hwnd=${hwnd}:max_framerate=${2 * cfg.fps}:resize_mode=scale_aspect:width=1920:height=1080:capture_cursor=0:dup_frames=1,fps=${cfg.fps}${cfg.vfilterTail || ''}[v]`;
  const aenc = ['-c:a', 'libopus', '-b:a', '128k', '-ar', '48000', '-ac', '2'];
  const ff = ['-hide_banner', '-loglevel', 'info', '-nostats', '-progress', 'pipe:1', '-stats_period', '1', '-init_hw_device', 'd3d11va', '-re', '-stream_loop', '-1', '-f', 'wav', '-i', wav, '-filter_complex', filter];
  if (cfg.mode === 'spike') {
    ff.push('-map', '[v]', ...venc, ...(cfg.codec === 'av1' ? ['-strict', 'experimental'] : []), '-f', 'rtp', '-sdp_file', join(out, `${cfg.name}.video.sdp`), `rtp://127.0.0.1:${VPORT}?pkt_size=1100`);
    ff.push('-map', '0:a', ...aenc, '-f', 'rtp', '-sdp_file', join(out, `${cfg.name}.audio.sdp`), `rtp://127.0.0.1:${APORT}?pkt_size=1100`);
  } else {
    ff.push('-map', '[v]', '-map', '0:a', ...venc, ...aenc, ...(cfg.codec === 'av1' ? ['-strict', 'experimental'] : []), '-f', 'rtsp', '-rtsp_transport', 'tcp', 'rtsp://127.0.0.1:8554/live');
  }
  writeFileSync(join(out, `${cfg.name}.ffmpeg-args.txt`), ff.join(' '));
  const ffp = run(FFMPEG, ff, 'ffmpeg');
  await sleep(3000);
  if (ffp.exitCode !== null) throw new Error('ffmpeg died: ' + ffp.logs().slice(-1500));
  log('ffmpeg up, pid', ffp.pid);

  // 4. Viewers.
  const cpu0 = { ffmpeg: cpuMs(ffp.pid), server: cpuMs(srvPid) };
  const wall0 = Date.now();
  result.serverWorkingSetStartMB = Number(ps(`[math]::Round((Get-Process -Id ${srvPid}).WorkingSet64/1MB,1)`).replace(',', '.'));
  const browsers = {};
  const open = async (kind) => {
    if (browsers[kind]) return browsers[kind];
    const args = ['--autoplay-policy=no-user-gesture-required', '--disable-features=WebRtcHideLocalIpsWithMdns', ...(cfg.browserArgs || [])];
    const hd = cfg.headed ? { headless: false } : {};
    const b = kind === 'msedge' ? await chromium.launch({ channel: 'msedge', args, ...hd }) : kind === 'chromium' ? await chromium.launch({ channel: 'chromium', args, ...hd }) : await chromium.launch({ args });
    return (browsers[kind] = b);
  };
  const base = cfg.mode === 'spike' ? `http://127.0.0.1:${HTTP}/` : `http://127.0.0.1:${HTTP}/`;
  const viewers = [];
  const startViewer = async (v, i) => {
    const entry = { i, browser: v.browser, joinAt: v.joinAt, snaps: [] };
    viewers.push(entry);
    const whep = cfg.mode === 'mediamtx' ? `&whep=${encodeURIComponent(`http://127.0.0.1:${HTTP}/live/whep`)}` : '';
    // The page itself is always served by the spike (also in the baseline run: a second tiny server is not worth it);
    // for MediaMTX the viewer page comes from the spike's port 8090 instance, see pageUrl.
    const pageUrl = `${cfg.pageBase || base}?codec=${cfg.codec}&id=${i}${whep}`;
    entry.pageUrl = pageUrl;
    if (v.browser === 'firefox') {
      const prof = join(scratch, `ffprof-${i}`);
      rmSync(prof, { recursive: true, force: true }); mkdirSync(prof, { recursive: true });
      writeFileSync(join(prof, 'user.js'), 'user_pref("media.peerconnection.ice.obfuscate_host_addresses", false);\nuser_pref("media.autoplay.default", 0);\nuser_pref("media.autoplay.blocking_policy", 0);\nuser_pref("media.navigator.permission.disabled", true);\nuser_pref("browser.shell.checkDefaultBrowser", false);\n');
      const fx = run('C:/Program Files/Mozilla Firefox/firefox.exe', ['-headless', '-no-remote', '-profile', prof, pageUrl + '&report=1'], `firefox-${i}`);
      entry.proc = fx;
      return;
    }
    const b = await open(v.browser);
    const page = await (await b.newContext()).newPage();
    entry.page = page;
    page.on('pageerror', (e) => (entry.pageerror = String(e)));
    const t = Date.now();
    await page.goto(pageUrl);
    entry.caps = await page.evaluate(() => window.__caps);
    await page.evaluate(() => window.__ready);
    entry.openedAtMs = Date.now() - wall0;
    entry.setupMs = Date.now() - t;
  };
  const tasks = cfg.viewers.map((v, i) => (async () => { await sleep(v.joinAt * 1000); await startViewer(v, i); log('viewer', i, v.browser, 'joined'); })().catch((e) => { log('viewer', i, 'error', String(e)); viewers.find((x) => x.i === i) && (viewers.find((x) => x.i === i).error = String(e)); }));

  // Loss schedule, snapshots.
  const losses = (cfg.loss || []).map((l) => (async () => {
    await sleep(l.at * 1000);
    await fetch(`http://127.0.0.1:${HTTP}/loss`, { method: 'POST', body: String(l.permille) }); log('loss on', l.permille, '‰');
    await sleep(l.for * 1000);
    await fetch(`http://127.0.0.1:${HTTP}/loss`, { method: 'POST', body: '0' }); log('loss off');
  })());
  const stats = [];
  const poll = (async () => {
    while (Date.now() - wall0 < cfg.duration * 1000) {
      for (const v of viewers) if (v.page) { try { v.snaps.push({ at: Date.now() - wall0, ...(await v.page.evaluate(() => window.__snap())) }); } catch (e) { v.error = String(e); } }
      if (cfg.mode === 'spike') { try { stats.push({ at: Date.now() - wall0, ...(await (await fetch(`http://127.0.0.1:${HTTP}/stats`)).json()) }); } catch {} }
      await sleep(1000);
    }
  })();
  await Promise.all([...tasks, ...losses, poll]);
  result.wallMs = Date.now() - wall0;
  result.serverWorkingSetMB = Number(ps(`[math]::Round((Get-Process -Id ${srvPid}).WorkingSet64/1MB,1)`).replace(',', '.'));

  // 5. Close: shots, CPU.
  result.cpu = { ffmpeg_ms: cpuMs(ffp.pid) - cpu0.ffmpeg, server_ms: cpuMs(srvPid) - cpu0.server, server_name: cfg.mode === 'spike' ? 'str0m-media-spike' : 'mediamtx' };
  for (const v of viewers) if (v.page) { try { await v.page.screenshot({ path: join(out, `${cfg.name}.viewer${v.i}.png`) }); } catch {} }
  result.ffmpegTail = ffp.logs().split(/\r?\n/).filter((l) => /^(fps|bitrate|speed|dup_frames|drop_frames|total_size|out_time_ms)=/.test(l)).slice(-12);
  result.ffmpegErrors = ffp.logs().split(/\r?\n/).filter((l) => /error|warn|invalid|fail/i.test(l)).slice(0, 12);
  if (cfg.mode === 'spike') {
    result.statsFirst = stats[0]; result.statsLast = stats.at(-1);
    result.statsSeries = stats.map((s) => ({ at: s.at, cpu_ms: s.cpu_ms, vp: s.ingest.video_pkts, vb: s.ingest.video_bytes, ap: s.ingest.audio_pkts, keys: s.ingest.key_starts, kr: s.key_requests, peers: s.peers.map((p) => [p.id, p.video_pkts, p.pli, p.fir, p.lagged, p.loss_dropped, p.bwe_kbps]) }));
  }
  for (const v of viewers) { delete v.proc; result[`viewer${v.i}`] = { browser: v.browser, joinAt: v.joinAt, error: v.error, pageerror: v.pageerror, setupMs: v.setupMs, openedAtMs: v.openedAtMs, caps: v.caps, snaps: v.snaps }; }
  result.firefox = viewers.filter((v) => v.browser === 'firefox').length ? readFileSync(reports, 'utf8').trim().split('\n').slice(-400) : undefined;
  if (srv) writeFileSync(join(out, `${cfg.name}.server.log`), srv.logs().slice(-400000));
  if (mtx) writeFileSync(join(out, `${cfg.name}.mediamtx.log`), mtx.logs().slice(-100000));
  writeFileSync(join(out, `${cfg.name}.json`), JSON.stringify(result, null, 1));
  log('wrote', join(out, `${cfg.name}.json`));
  for (const b of Object.values(browsers)) await b.close().catch(() => {});
  await motion.close().catch(() => {});
}
main().catch((e) => { console.error('FAILED', e); process.exitCode = 1; }).finally(() => { killAll(); });
