// The Windows check of the `-control` channel of app/ffmpeg's FFmpeg (issue #76): `keyframe` makes the
// next video frame a keyframe a new decoder can start at, nothing else does, and `bitrate` still works
// after it. Real capture and the real encoders: Windows only, it does not run in the Linux suite.
//
//   node app/tests/ffmpeg-control-e2e.mjs [path\to\ffmpeg.exe] [--encoders h264_nvenc,libopenh264]
//
// Needs Node 22 or later, one monitor, and the encoders it is asked for (default: h264_nvenc,
// hevc_nvenc, av1_nvenc and libopenh264; AMF and QSV need their own GPU). `ffmpeg.exe` is the first
// argument, SCREEN_SHARE_FFMPEG, or tools\ffmpeg-app\ffmpeg.exe. For each encoder it runs the App's
// chain (gfxcapture, the encoder's flags of app/src/encoders.rs, a 10 s GOP) to a Matroska file twice:
//
// - idle: no command; the file must hold one keyframe, the first one;
// - commands: `keyframe` at 3 s of the stream, `bitrate 2500` at 5 s, `keyframe` at 6.5 s and a line
//   FFmpeg does not know; the replies must be `ok keyframe`, `ok bitrate 2500`, `ok keyframe` and
//   `error unknown command`, and each `keyframe` must be followed within half a second by a keyframe
//   the decoder can start at (the bitstream is read here: IDR for H.264, IRAP for H.265, a key frame
//   with its sequence header for AV1). Outside those commands (and what a `bitrate` does on its own,
//   which the report says) the only keyframe is the first.
//
// The bitstream is read from the Matroska file with a few lines of EBML and NAL/OBU parsing below, since
// the FFmpeg build has no ffprobe and no decoder. It prints one line per keyframe.
import { spawn } from 'node:child_process';
import { createServer } from 'node:net';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';

const args = process.argv.slice(2);
const flagAt = args.indexOf('--encoders');
const encoders = flagAt >= 0 ? args.splice(flagAt, 2)[1].split(',') : ['h264_nvenc', 'hevc_nvenc', 'av1_nvenc', 'libopenh264'];
const ffmpeg = args[0] ?? process.env.SCREEN_SHARE_FFMPEG ?? fileURLToPath(new URL('../../tools/ffmpeg-app/ffmpeg.exe', import.meta.url));

const FPS = 30;
const GOP_S = 10;
const RUN_S = 9;
// What the stream does at each second of its own time, once ffmpeg's progress says it got there.
const COMMANDS = [
  { at: 3.0, line: 'keyframe', reply: 'ok keyframe' },
  { at: 5.0, line: 'bitrate 2500', reply: 'ok bitrate 2500' },
  { at: 6.0, line: 'nonsense', reply: 'error unknown command' },
  { at: 6.5, line: 'keyframe', reply: 'ok keyframe' },
];
// From the command to its keyframe, in seconds of stream time. A command's stream time is the progress
// line's out_time, the end of the last packet the muxer wrote, so the frame right after it is 0 s
// later; the progress lines are 0.1 s apart and the muxer is a frame or two behind the encoder.
const WINDOW = [-0.15, 0.5];

const cpu = (e) => e === 'libopenh264';
const codecOf = (e) => (e.startsWith('h264') || e === 'libopenh264' ? 'h264' : e.startsWith('hevc') ? 'h265' : 'av1');

// app/src/encoders.rs's video_flags and video_filter, with the Advanced defaults.
function chain(encoder, dir) {
  const [w, h] = cpu(encoder) ? [640, 360] : [1280, 720];
  const filter = `gfxcapture=monitor_idx=0:max_framerate=${2 * FPS}:resize_mode=scale_aspect:width=${w}:height=${h}:capture_cursor=1:dup_frames=1,fps=${FPS}${cpu(encoder) ? ',hwdownload,format=bgra,format=yuv420p' : ''}[v]`;
  const tuning = cpu(encoder) ? ['-rc_mode', 'bitrate', '-slices', '4'] : ['-preset', 'p4', '-tune', 'll', '-rc', 'cbr', '-delay', '0', '-zerolatency', '1'];
  const profile = { h264: [['-profile:v', cpu(encoder) ? 'constrained_baseline' : 'baseline']], h265: [['-profile:v', 'main']], av1: [] }[codecOf(encoder)];
  const rate = '4000k';
  return [
    '-hide_banner', '-loglevel', 'error', '-nostats', '-progress', 'pipe:1', '-stats_period', '0.1',
    ...(dir.control ? ['-control', `tcp://127.0.0.1:${dir.control}`] : []),
    '-init_hw_device', 'd3d11va', '-filter_complex', filter, '-map', '[v]',
    '-c:v', encoder, ...tuning, '-b:v', rate, '-maxrate', rate, '-bufsize', rate, '-bf', '0', '-g', String(FPS * GOP_S), ...profile.flat(),
    '-t', String(RUN_S), '-f', 'matroska', dir.out,
  ];
}

// ---- Matroska: the track's codec private data and every block, with its time in seconds.
function readVint(buf, at, keepMarker) {
  const first = buf[at];
  let len = 1;
  while (len <= 8 && !(first & (0x100 >> len))) len++;
  let value = keepMarker ? first : first & ((0x100 >> len) - 1);
  let allOnes = (first & ((0x100 >> len) - 1)) === (0x100 >> len) - 1;
  for (let i = 1; i < len; i++) {
    value = value * 256 + buf[at + i];
    allOnes &&= buf[at + i] === 0xff;
  }
  return { value, len, unknown: !keepMarker && allOnes };
}

const MASTERS = new Set([0x18538067, 0x1f43b675, 0xa0, 0x1654ae6b, 0xae, 0x1549a966]);
function readMatroska(buf) {
  const out = { blocks: [], codecPrivate: null, codecId: null };
  let scaleNs = 1000000;
  let clusterTime = 0;
  const walk = (start, end) => {
    let at = start;
    while (at < end) {
      const id = readVint(buf, at, true);
      const size = readVint(buf, at + id.len, false);
      const body = at + id.len + size.len;
      const stop = size.unknown ? end : Math.min(end, body + size.value);
      if (MASTERS.has(id.value)) walk(body, stop);
      else if (id.value === 0x2ad7b1) scaleNs = buf.readUIntBE(body, size.value);
      else if (id.value === 0xe7) clusterTime = buf.readUIntBE(body, size.value);
      else if (id.value === 0x63a2) out.codecPrivate = buf.subarray(body, stop);
      else if (id.value === 0x86) out.codecId = buf.toString('latin1', body, stop);
      else if (id.value === 0xa3 || id.value === 0xa1) {
        const track = readVint(buf, body, false);
        const at2 = body + track.len;
        const rel = buf.readInt16BE(at2);
        out.blocks.push({ time: ((clusterTime + rel) * scaleNs) / 1e9, flags: buf[at2 + 2], data: buf.subarray(at2 + 3, stop) });
      }
      at = stop;
    }
  };
  walk(0, buf.length);
  return out;
}

// ---- The codecs' own keyframe: what a decoder that joins here can start from.
function unescape(nal) {
  const out = [];
  for (let i = 0, zeros = 0; i < nal.length; i++) {
    if (zeros >= 2 && nal[i] === 3) { zeros = 0; continue; }
    out.push(nal[i]);
    zeros = nal[i] === 0 ? zeros + 1 : 0;
  }
  return Buffer.from(out);
}
function ue(bytes, pos) {
  let zeros = 0;
  while (!((bytes[pos.i >> 3] >> (7 - (pos.i & 7))) & 1)) { zeros++; pos.i++; }
  pos.i++;
  let v = 1;
  for (let k = 0; k < zeros; k++) { v = v * 2 + ((bytes[pos.i >> 3] >> (7 - (pos.i & 7))) & 1); pos.i++; }
  return v - 1;
}
const nals = (data, lengthSize) => {
  const list = [];
  for (let at = 0; at + lengthSize <= data.length;) {
    const n = data.readUIntBE(at, lengthSize);
    list.push(data.subarray(at + lengthSize, at + lengthSize + n));
    at += lengthSize + n;
  }
  return list;
};

function classify(codec, track, block) {
  const mkvKey = !!(block.flags & 0x80);
  if (codec === 'h264') {
    const list = nals(block.data, (track.codecPrivate[4] & 3) + 1);
    const types = list.map((n) => n[0] & 31);
    const slice = list.find((n) => [1, 5].includes(n[0] & 31));
    const pos = { i: 0 };
    const rbsp = slice && unescape(slice.subarray(1, 12));
    if (rbsp) ue(rbsp, pos);
    const sliceType = rbsp ? ue(rbsp, pos) % 5 : -1;
    return {
      mkvKey, start: types.includes(5), inBand: types.includes(7) && types.includes(8),
      what: `${types.includes(5) ? 'IDR' : sliceType === 2 || sliceType === 4 ? 'I (not IDR)' : 'P'}${types.includes(7) ? ' +SPS' : ''}${types.includes(8) ? ' +PPS' : ''}`,
    };
  }
  if (codec === 'h265') {
    const types = nals(block.data, (track.codecPrivate[21] & 3) + 1).map((n) => (n[0] >> 1) & 63);
    const irap = types.find((t) => t >= 16 && t <= 23);
    const ps = [32, 33, 34].every((t) => types.includes(t));
    return { mkvKey, start: irap !== undefined, inBand: ps, what: `${irap === undefined ? 'not IRAP' : irap <= 18 ? 'BLA' : irap <= 20 ? 'IDR' : 'CRA'}${ps ? ' +VPS/SPS/PPS' : ''}` };
  }
  // AV1, low overhead OBUs, each with its size.
  let seq = false, frameType = -1;
  for (let at = 0; at < block.data.length;) {
    const header = block.data[at];
    const type = (header >> 3) & 15;
    let p = at + 1 + ((header >> 2) & 1);
    let size = 0;
    for (let shift = 0; ; shift += 7) { const b = block.data[p++]; size += (b & 127) * 2 ** shift; if (!(b & 128)) break; }
    if (type === 1) seq = true;
    if ((type === 3 || type === 6) && frameType < 0) {
      const first = block.data[p];
      frameType = first & 0x80 ? -2 : (first >> 5) & 3; // show_existing_frame, then frame_type
    }
    at = p + size;
  }
  return { mkvKey, start: frameType === 0, inBand: seq, what: `${frameType === 0 ? 'KEY_FRAME' : frameType === 2 ? 'INTRA_ONLY' : 'inter'}${seq ? ' +sequence header' : ''}` };
}

// ---- One run of ffmpeg.
async function run(encoder, commands) {
  const dir = mkdtempSync(join(tmpdir(), 'live6ix-control-'));
  const out = join(dir, 'out.mkv');
  const sent = [];
  const replies = [];
  let socket = null;
  const server = createServer((s) => {
    socket = s;
    // ffmpeg's exit resets the connection.
    s.on('error', () => {});
    createInterface({ input: s }).on('error', () => {}).on('line', (line) => replies.push(line));
  });
  const port = await new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server.address().port)));
  const child = spawn(ffmpeg, chain(encoder, { control: port, out }), { stdio: ['ignore', 'pipe', 'pipe'] });
  let errors = '';
  child.stderr.on('data', (d) => { errors += d; });
  const queue = commands.map((c) => ({ ...c }));
  createInterface({ input: child.stdout }).on('line', (line) => {
    const m = /^out_time_us=(\d+)/.exec(line);
    if (!m || !socket) return;
    const t = Number(m[1]) / 1e6;
    while (queue.length && t >= queue[0].at) {
      const c = queue.shift();
      sent.push({ ...c, streamTime: t, repliesBefore: replies.length });
      socket.write(`${c.line}\n`);
    }
  });
  const code = await new Promise((resolve) => child.on('exit', resolve));
  server.close();
  const result = { code, errors, sent, replies, file: readFileSync(out) };
  rmSync(dir, { recursive: true, force: true });
  return result;
}

let failed = 0;
for (const encoder of encoders) {
  const codec = codecOf(encoder);
  console.log(`\n== ${encoder}`);
  try {
    for (const [name, commands] of [['idle', []], ['commands', COMMANDS]]) {
      const r = await run(encoder, commands);
      assert.equal(r.code, 0, `ffmpeg exited ${r.code}: ${r.errors}`);
      const mkv = readMatroska(r.file);
      const frames = mkv.blocks.map((b) => ({ time: b.time, ...classify(codec, mkv, b) }));
      const keys = frames.filter((f) => f.start || f.mkvKey || f.what.startsWith('I (not IDR)'));
      console.log(`-- ${name}: ${frames.length} frames over ${frames.at(-1).time.toFixed(2)} s, ${keys.length} keyframes`);
      for (const k of keys) console.log(`   t=${k.time.toFixed(3)} s  ${k.what}  (muxer key flag: ${k.mkvKey}; SPS/PPS or sequence header in the stream: ${k.inBand})`);
      assert.ok(frames.length > FPS * (RUN_S - 2), 'frames are missing');
      assert.ok(keys[0].start && keys[0].time < 0.5, 'the stream starts with a keyframe');
      // Every keyframe a decoder cannot start at is a bug, whatever asked for it.
      assert.deepEqual(keys.filter((k) => !k.start).map((k) => k.what), [], 'a keyframe a new decoder cannot start at');
      if (name === 'idle') {
        assert.equal(keys.length, 1, 'keyframes with no command');
        continue;
      }
      assert.equal(r.sent.length, COMMANDS.length, 'commands sent');
      assert.deepEqual(r.replies, COMMANDS.map((c) => c.reply), 'replies');
      const claimed = new Set();
      for (const c of r.sent) {
        const window = c.line === 'nonsense' ? null : keys.filter((k) => k.time - c.streamTime >= WINDOW[0] && k.time - c.streamTime <= WINDOW[1]);
        if (c.line === 'keyframe') {
          assert.equal(window.length, 1, `one keyframe after "keyframe" at ${c.streamTime.toFixed(3)} s`);
          console.log(`   "${c.line}" sent at stream time ${c.streamTime.toFixed(3)} s -> keyframe ${(window[0].time - c.streamTime).toFixed(3)} s later`);
        } else if (c.line.startsWith('bitrate')) {
          console.log(`   "${c.line}" sent at stream time ${c.streamTime.toFixed(3)} s -> ${window.length} keyframe${window.length === 1 ? '' : 's'} with it${window.length ? ` (${(window[0].time - c.streamTime).toFixed(3)} s later)` : ''}`);
        }
        for (const k of window ?? []) claimed.add(k);
      }
      const stray = keys.slice(1).filter((k) => !claimed.has(k));
      assert.deepEqual(stray.map((k) => k.time), [], 'keyframes no command asked for');
      console.log('   no keyframe outside the commands');
    }
    console.log(`PASS ${encoder}`);
  } catch (e) {
    failed++;
    console.log(`FAIL ${encoder}: ${e.message}`);
  }
}
process.exit(failed ? 1 : 0);
