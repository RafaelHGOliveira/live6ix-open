// Digest of one run's JSON: what the browsers decoded and what the server saw.
import { readFileSync } from 'node:fs';
const r = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const f = (n, d = 1) => (n == null ? 'n/a' : Number(n).toFixed(d));
console.log(`== ${r.config.name}  mode=${r.config.mode} codec=${r.config.codec} gop=${r.config.gop}s ${r.config.fps}fps ${r.config.kbps}k  wall ${f(r.wallMs / 1000)}s`);
console.log(`cpu over run: ffmpeg ${f(r.cpu.ffmpeg_ms / r.wallMs * 100)}% of one core, ${r.cpu.server_name} ${f(r.cpu.server_ms / r.wallMs * 100)}% of one core`);
console.log('ffmpeg tail:', (r.ffmpegTail || []).slice(-6).join(' '));
if (r.ffmpegErrors?.length) console.log('ffmpeg errs:', r.ffmpegErrors.slice(0, 4).join(' | '));
for (const k of Object.keys(r).filter((k) => /^viewer\d+$/.test(k))) {
  const v = r[k]; const s = v.snaps || [];
  if (v.error) console.log(k, 'ERROR', v.error);
  if (!s.length) { console.log(k, v.browser, 'no snapshots'); continue; }
  const last = s.at(-1), first = s.find((x) => x.video?.framesDecoded > 0);
  const win = s.filter((x) => x.at >= last.at - 5000);
  const w0 = win[0];
  const dec = (last.video?.framesDecoded ?? 0) - (w0.video?.framesDecoded ?? 0), dt = (last.at - w0.at) / 1000;
  console.log(`${k} ${v.browser} joinAt=${v.joinAt}s opened@${v.openedAtMs}ms setup=${v.setupMs}ms err=${last.error} state=${last.state}`);
  console.log('  video:', JSON.stringify({ codec: last.video?.codec, fmtp: last.video?.fmtp, size: `${last.video?.width}x${last.video?.height}`, decoded: last.video?.framesDecoded, key: last.video?.keyFramesDecoded, dropped: last.video?.framesDropped, lastNsFps: f(dec / dt), reportedFps: last.video?.fps, lost: last.video?.packetsLost, pli: last.video?.pli, fir: last.video?.fir, nack: last.video?.nack, freezes: last.video?.freezeCount, freezeS: f(last.video?.totalFreezesDuration, 2), jbDelayMs: f(last.video?.jitterBufferDelay / last.video?.jitterBufferEmittedCount * 1000), decoder: last.video?.decoder, hw: last.video?.powerEfficientDecoder }));
  console.log('  audio:', JSON.stringify({ codec: last.audio?.codec, pkts: last.audio?.packetsReceived, lost: last.audio?.packetsLost, energy: f(last.audio?.totalAudioEnergy, 3), level: f(last.audio?.audioLevel, 3), concealed: last.audio?.concealedSamples, total: last.audio?.totalSamplesReceived }));
  console.log('  pixels:', JSON.stringify(last.pixels), 'element:', JSON.stringify(last.element));
  console.log('  timings(ms):', JSON.stringify({ offered: f(last.t.offered, 0), answered: f(last.t.answered, 0), connected: f(last.t.connected, 0), firstFrame: f(last.t.firstFrame, 0) }), ' firstDecodedAt(run ms):', first?.at);
}
if (r.statsLast) {
  const l = r.statsLast, a = r.statsFirst;
  const secs = (l.uptime_ms - a.uptime_ms) / 1000;
  console.log(`server: ingest ${f((l.ingest.video_bytes - a.ingest.video_bytes) * 8 / secs / 1e6, 2)} Mbps video, ${f((l.ingest.video_pkts - a.ingest.video_pkts) / secs, 0)} pkt/s, key starts ${l.ingest.key_starts}, max keyframe gap ${l.ingest.gap_max_ms} ms, key requests ${l.key_requests}`);
  for (const p of l.peers) console.log('  peer', JSON.stringify(p));
}
