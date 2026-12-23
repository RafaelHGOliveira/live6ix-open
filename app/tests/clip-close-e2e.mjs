// The Windows e2e of a Clip saved as the App closes: the real App, headless, driven over the Host page's
// WebSocket, is told to save a Clip and to quit in the same instant, and the Clip must still come out whole
// (`replay::InFlight`, `finish_saves`). The App up to 0.8.2 left it cut short. Windows only, run by hand on the
// exe about to be released (docs/release.md, step 5). About a minute.
//
//   node app/tests/clip-close-e2e.mjs [path\to\live6ix-open.exe]
//
// Needs Node 22 or later (its WebSocket), a built App (default app/target/debug/live6ix-open.exe, with an
// `ffmpeg.exe` next to it or named by SCREEN_SHARE_FFMPEG; a release's exe carries its own), and one monitor.
// No ffprobe and no other FFmpeg: the MP4's own boxes say whether it was finished and how long each track is.
// Nothing is decoded, so a picture that is wrong inside a whole file isn't seen here.
//
// Twice, on air and with Replay alone (Transmit off), it records RECORD_S of the main monitor at 16 Mbps, orders
// `save_replay` and `quit` together, and checks that the App quits with code 0 and leaves one Clip, whose video
// and audio last what was recorded, within SLACK_S. On a fast disk the save can end before the App would have
// closed anyway, and an App that doesn't wait then passes (0.8.2 did, about half the time): so the FFmpeg that
// writes the Clip, a child of this run's App, is suspended for HOLD_MS as it starts. A run where it wasn't caught
// proves nothing and fails, saying so.
//
// `quit` is the Host page's End stream. The window's X goes through the window, which this doesn't open: that one
// is checked by hand.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';

const RECORD_S = 20;
// Longer than the App takes to close with no save to wait for (its pages and Viewers get 1 s).
const HOLD_MS = 5000;
// The Clip starts at a keyframe and ends at the last block the buffer had.
const SLACK_S = 4;
const STEP_MS = 10_000;
const ON_AIR_MS = 30_000;
// The App itself gives a save 30 s before it closes anyway.
const EXIT_MS = 45_000;

// The boxes of an MP4 between two offsets: type and where the content is. Throws on one that goes past the end.
function boxes(file, from = 0, to = file.length) {
  const found = [];
  for (let at = from; at < to;) {
    if (at + 8 > to) throw new Error('it ends in the middle of a box');
    const type = file.toString('latin1', at + 4, at + 8);
    let [size, head] = [file.readUInt32BE(at), 8];
    if (size === 1 && at + 16 <= to) [size, head] = [Number(file.readBigUInt64BE(at + 8)), 16];
    if (size < head || at + size > to) throw new Error(`its ${type} box isn't finished`);
    found.push({ type, from: at + head, to: at + size });
    at += size;
  }
  return found;
}

// The seconds of each track of a finished MP4, by kind (`vide`, `soun`). Throws when it isn't finished: FFmpeg
// writes the index (`moov`) last.
export function tracks(file) {
  const inside = (box, type) => boxes(file, box.from, box.to).filter((b) => b.type === type);
  const [moov] = boxes(file).filter((b) => b.type === 'moov');
  if (!moov) throw new Error('it has no index (moov)');
  return Object.fromEntries(inside(moov, 'trak').map((trak) => {
    const [mdia] = inside(trak, 'mdia');
    const [mdhd] = inside(mdia, 'mdhd');
    const [hdlr] = inside(mdia, 'hdlr');
    // Version 1 has 64-bit times.
    const long = file[mdhd.from] === 1;
    const scale = file.readUInt32BE(mdhd.from + (long ? 20 : 12));
    const length = long ? Number(file.readBigUInt64BE(mdhd.from + 24)) : file.readUInt32BE(mdhd.from + 16);
    return [file.toString('latin1', hdlr.from + 8, hdlr.from + 12), length / scale];
  }));
}

// What is wrong with a Clip of `seconds` recorded, or null.
export function fault(file, seconds) {
  let found;
  try {
    found = tracks(file);
  } catch (e) {
    return e.message;
  }
  if (!found.vide) return 'it has no video';
  if (!found.soun) return 'it has no audio';
  const short = Object.entries(found).filter(([, s]) => s < seconds - SLACK_S);
  return short.length ? `cut short of the ${seconds.toFixed(1)} s recorded: ${short.map(([kind, s]) => `${kind} ${s.toFixed(1)} s`).join(', ')}` : null;
}

const within = (ms, promise, what) => {
  let late;
  return Promise.race([promise, new Promise((_, reject) => { late = setTimeout(() => reject(new Error(`no ${what} in ${ms} ms`)), ms); })]).finally(() => clearTimeout(late));
};

// Suspends every FFmpeg that process `pid` starts once told `go()`, for HOLD_MS from the first; `held` is how many.
// PowerShell because Node can't suspend a process; `ready` comes once its C# is compiled.
function holder(pid) {
  const code = `using System; using System.Collections.Generic; using System.Diagnostics; using System.Runtime.InteropServices; using System.Threading;
public static class Holder {
  [DllImport("ntdll.dll")] static extern int NtSuspendProcess(IntPtr process);
  [DllImport("ntdll.dll")] static extern int NtResumeProcess(IntPtr process);
  [DllImport("ntdll.dll")] static extern int NtQueryInformationProcess(IntPtr process, int kind, IntPtr[] info, int size, IntPtr none);
  static bool Child(Process p, int parent) {
    var info = new IntPtr[6];
    try { return NtQueryInformationProcess(p.Handle, 0, info, 6 * IntPtr.Size, IntPtr.Zero) == 0 && info[5].ToInt64() == parent; } catch { return false; }
  }
  public static int Hold(int parent, int ms) {
    var seen = new HashSet<int>();
    foreach (var p in Process.GetProcessesByName("ffmpeg")) seen.Add(p.Id);
    Console.WriteLine("ready"); Console.ReadLine();
    var held = new List<Process>(); var since = Stopwatch.StartNew();
    while (since.ElapsedMilliseconds < ms) {
      foreach (var p in Process.GetProcessesByName("ffmpeg")) {
        if (!seen.Add(p.Id) || !Child(p, parent) || NtSuspendProcess(p.Handle) != 0) continue;
        if (held.Count == 0) since.Restart();
        held.Add(p);
      }
      Thread.Sleep(1);
    }
    foreach (var p in held) NtResumeProcess(p.Handle);
    return held.Count;
  }
}`;
  const helper = spawn('powershell.exe', ['-NoProfile', '-Command', `Add-Type -TypeDefinition '${code}'; [Holder]::Hold(${pid}, ${HOLD_MS})`], { stdio: ['pipe', 'pipe', 'inherit'] });
  const lines = [];
  let started;
  const ready = new Promise((done) => { started = done; });
  createInterface({ input: helper.stdout }).on('line', (line) => { lines.push(line); started(); });
  const held = new Promise((done, failed) => { helper.on('close', () => done(Number(lines[1] ?? 0))); helper.on('error', failed); });
  held.catch(() => {});
  return { ready, held, go: () => helper.stdin.write('\n'), end: () => helper.stdin.end() };
}

// Records with Replay on until RECORD_S after `goal` (the state it goes to), then save and quit at once.
async function saveAndQuit(exe, goal) {
  const fresh = mkdtempSync(join(tmpdir(), 'live6ix-clip-close-'));
  const clips = join(fresh, 'clips');
  const app = spawn(exe, [], {
    // The releases up to 0.8.3 ask for administrator rights (ADR 0008): run without them, Windows asks nothing.
    env: { ...process.env, __COMPAT_LAYER: 'RunAsInvoker', SCREEN_SHARE_HEADLESS: '1', SCREEN_SHARE_NO_BROWSER: '1', SCREEN_SHARE_DIRECT_LOOPBACK: '1', SCREEN_SHARE_CONFIG: join(fresh, 'config.json'), SCREEN_SHARE_CLIPS: clips, SCREEN_SHARE_LOCAL: join(fresh, 'local') },
    stdio: ['pipe', 'pipe', 'inherit'],
  });
  const exited = new Promise((done, failed) => { app.on('exit', done); app.on('error', failed); });
  exited.catch(() => {}); // the first `within` tells it
  let hold;
  try {
    const gotHostPage = new Promise((done) => {
      createInterface({ input: app.stdout }).on('line', (line) => {
        if (!line.startsWith('event ')) return;
        const event = JSON.parse(line.slice('event '.length));
        if (event.type === 'host_page') done(event.url);
      });
    });
    const url = new URL(await within(STEP_MS * 6, Promise.race([gotHostPage, exited.then((code) => { throw new Error(`the App quit with code ${code} before its Host page`); })]), 'host_page line'));
    const ws = new WebSocket(`ws://${url.host}/api/ws/${url.pathname.slice(1)}`);
    const waiting = [];
    ws.addEventListener('message', (e) => {
      const m = JSON.parse(e.data);
      for (const w of [...waiting]) if (w.test(m)) { waiting.splice(waiting.indexOf(w), 1); w.done(m); }
    });
    const state = (s, ms) => within(ms, new Promise((done) => waiting.push({ test: (m) => m.type === 'state' && m.state === s, done })), `state ${s}`);
    const send = (m) => ws.send(JSON.stringify(m));
    await within(STEP_MS, new Promise((done) => ws.addEventListener('open', done)), 'socket open');

    const stopped = state('stopped', STEP_MS * 6);
    send({ type: 'hello', role: 'host', secret: decodeURIComponent(url.hash.slice(1)) });
    const { config } = await stopped;
    // The highest bitrate there is: the more there is to write, the surer the save is still at it when held.
    send({ type: 'configure', config: { ...config, source: { type: 'monitor', index: 0 }, codec: 'h264', bitrateKbps: 16000, bitrateFromTable: false, lowerBitrate: false, replay: true, replayMinutes: 5, transmit: goal === 'streaming' } });
    const recording = state(goal, ON_AIR_MS);
    send({ type: 'start' });
    await recording;
    const since = Date.now();
    hold = holder(app.pid);
    await within(RECORD_S * 1000, hold.ready, 'helper that holds the save');
    await new Promise((done) => setTimeout(done, since + RECORD_S * 1000 - Date.now()));
    hold.go();
    const ordered = Date.now();
    const seconds = (ordered - since) / 1000;
    send({ type: 'save_replay' });
    send({ type: 'quit' });
    assert.equal(await within(EXIT_MS, exited, 'exit'), 0, 'the App quits with code 0');
    const quitMs = Date.now() - ordered;

    const files = existsSync(clips) ? readdirSync(clips, { recursive: true, withFileTypes: true }).filter((f) => f.isFile()) : [];
    if (files.length !== 1) throw new Error(`${goal}: ${files.length} files in the Clips folder, not the one Clip`);
    const clip = readFileSync(join(files[0].parentPath, files[0].name));
    const wrong = fault(clip, seconds);
    if (wrong) throw new Error(`${goal}: the App quit ${quitMs} ms after the order, and the Clip is broken: ${wrong}`);
    if (!await hold.held) throw new Error(`${goal}: the Clip is whole, but its FFmpeg ended before it could be held, which proves nothing: run it again`);
    console.log(`${goal}: the App quit ${quitMs} ms after the order, and the Clip is whole: ${Object.entries(tracks(clip)).map(([kind, s]) => `${kind} ${s.toFixed(1)} s`).join(', ')}, ${(clip.length / 2 ** 20).toFixed(1)} MB`);
  } finally {
    if (app.pid && app.exitCode === null) {
      spawnSync('taskkill', ['/T', '/F', '/PID', String(app.pid)]); // its FFmpeg too
      await exited.catch(() => {});
    }
    // It ends by itself: at its input's end if it was never told to go, else after the hold.
    hold?.end();
    await hold?.held.catch(() => {});
    rmSync(fresh, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const exe = process.argv[2] ?? fileURLToPath(new URL('../target/debug/live6ix-open.exe', import.meta.url));
  // Both modes always run, so that a failure says whether it is one's or both's.
  for (const goal of ['streaming', 'replay']) {
    try {
      await saveAndQuit(exe, goal);
    } catch (e) {
      console.error(`clip-close-e2e: ${e.message}`);
      process.exitCode = 1;
    }
  }
  if (!process.exitCode) console.log('ok');
}
