// The host page's encoder line (spec 2026-10-07-host-stats-presence 3.5; live-diagnostics
// spec 2026-10-11 5). Pure, for
// test/stats.test.js; the server imports STATS_FRESH_MS.

// Three missed samples (the app sends one every 2 s).
export const STATS_FRESH_MS = 6000;

// Where a number turns yellow or red (live-diagnostics spec 5.3, Rafael 2026-10-11; fps 2026-10-12).
export const LIMITS = { fps: [0.9, 0.8], speed: [0.98, 0.9], blocked: [0.1, 0.25], encoder: [75, 90] };
const below = (v, [warn, bad]) => (v < bad ? 'bad' : v < warn ? 'warn' : null);
const above = (v, [warn, bad]) => (v >= bad ? 'bad' : v >= warn ? 'warn' : null);
// `text` is what the level colors; `lead`/`tail` go around it uncolored (spec 5.3: `others` and
// the upload rate have no color of their own).
const part = (text, level = null, lead = '', tail = '') => ({ text, level, lead, tail });
const whole = (p) => `${p.lead}${p.text}${p.tail}`;

const SUFFIXES = [['nvenc', 'NVENC'], ['amf', 'AMF'], ['qsv', 'Quick Sync']];

export function encoderLabel(encoder) {
  if (encoder === 'libopenh264') return 'OpenH264 (CPU)';
  return SUFFIXES.find(([suffix]) => encoder.endsWith(`_${suffix}`))?.[1] ?? encoder;
}

// What the upload carries per Viewer for each bit of video (issue #29): every Viewer gets its own
// copy of the Stream, with audio, RTP and retransmissions on top.
export const UPLOAD_FACTOR = 1.46;

// The upload the Live uses: bitrate × 1.46 × Viewers, null with nobody watching or no bitrate known.
export function uploadEstimate(kbps, watching) {
  if (!(kbps > 0) || !(watching > 0)) return null;
  const mbit = ((kbps * UPLOAD_FACTOR * watching) / 1000).toFixed(1);
  return `upload in use ~${mbit} Mbit/s (${watching} viewer${watching === 1 ? '' : 's'})`;
}

// stats: the last `stats` message with its arrival time ({ message, at }), null when forgotten.
// targetFps and configKbps: the state's config.fps and config.bitrateKbps, undefined when unknown.
// watching: the host count's, for the upload estimate (after the bitrate, from the one on air).
// null: nothing current, the line hides. Parts are { text, level, lead, tail }: level null, 'warn'
// or 'bad' (LIMITS), judged on the value as shown (rounded), so the color and the number never disagree.
export function statsParts(stats, live, now, targetFps, configKbps, watching) {
  if (!live || !stats || now - stats.at >= STATS_FRESH_MS) return null;
  const { encoder, fps, dropped, speed, sentKbps, sendWait, encoderUse, encoderOthers, bitrateKbps } = stats.message;
  const parts = [
    part(encoderLabel(encoder)),
    part(`${fps.toFixed(1)}${targetFps ? `/${targetFps}` : ''} fps`, targetFps ? below(Number(fps.toFixed(1)) / targetFps, LIMITS.fps) : null),
    part(`${dropped} dropped`),
  ];
  if (speed !== undefined) parts.push(part(`speed ${speed.toFixed(2)}×`, below(Number(speed.toFixed(2)), LIMITS.speed)));
  if (sentKbps !== undefined) {
    const rate = `upload ${(sentKbps / 1000).toFixed(1)} Mbit/s`;
    const blocked = sendWait === undefined ? null : Math.round(sendWait * 100);
    parts.push(blocked === null ? part(rate) : part(`blocked ${blocked}%`, above(blocked / 100, LIMITS.blocked), `${rate}, `));
  }
  // Auto-lower holds the bitrate under the host's (live-bitrate spec 8): yellow while it does.
  if (bitrateKbps !== undefined && configKbps !== undefined && bitrateKbps !== configKbps) {
    parts.push(part(`bitrate ${(bitrateKbps / 1000).toFixed(1)} of ${(configKbps / 1000).toFixed(1)} Mbit/s (auto)`, 'warn'));
  }
  const estimate = uploadEstimate(bitrateKbps ?? configKbps, watching);
  if (estimate) parts.push(part(estimate));
  if (encoderUse !== undefined) {
    const use = Math.round(encoderUse);
    parts.push(part(`encoder ${use}%`, above(use, LIMITS.encoder), '', encoderOthers !== undefined ? ` (others ${Math.round(encoderOthers)}%)` : ''));
  }
  return parts;
}

export function statsLine(stats, live, now, targetFps, configKbps, watching) {
  return statsParts(stats, live, now, targetFps, configKbps, watching)?.map(whole).join(' · ') ?? null;
}

// The room card's note for a watching viewer who froze in the last minute; null otherwise. Their
// cause and what helps (freeze-causes spec 5), left out while the host's side is to blame.
export function freezeNote(v, upstream = null) {
  if (!v.watching || !(v.freezes > 0)) return null;
  const froze = `froze ${v.freezes}× (${((v.freezeMs ?? 0) / 1000).toFixed(1)} s)`;
  const cause = upstream ? null : v.cause;
  if (cause?.kind === 'pc') return `${froze}: their PC can't keep up (decode ${Math.round(cause.decodeMs)} ms). 1080p or H.264 is lighter for it.`;
  if (cause?.kind === 'network') return `${froze}: their network (${cause.lost} packet${cause.lost === 1 ? '' : 's'} lost). A lower bitrate may help.`;
  return `${froze} in the last minute`;
}

// The host's side when viewers froze, from the host count's `upstream` (freeze-causes spec 5);
// null with nothing to say.
export function upstreamLine(upstream, live) {
  if (!live || !upstream) return null;
  if (upstream.kind === 'upload') return `Viewers froze: your upload (blocked ${upstream.blocked}%). Try a lower bitrate.`;
  if (upstream.kind === 'encoder') return `Viewers froze: your PC sent ${upstream.fps.toFixed(1)}/${upstream.target} fps. Try a lower fps or resolution.`;
  return null;
}
