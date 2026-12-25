// Codec advice sentences for the host page (spec 3.3), from the facts in the host `count`
// (src/count.js codecAdvice). Pure, for test/advice.test.js. A line is a list of parts: a string
// is the page's words, {name} a viewer's self-declared name, which the page draws apart.
import { CODECS, CODEC_NAMES } from './codecs.js';

const better = (a, b) => CODECS.indexOf(a) < CODECS.indexOf(b);
const names = (list) => list.flatMap((name, i) => (i ? [', ', { name }] : [{ name }]));
// bestCommon null means some viewer doesn't declare even H.264: no codec is safe to promise.
const forEveryone = (best) => (best ? `${CODEC_NAMES[best]} works for everyone.` : 'No codec works for everyone.');

// Text of a Codec select option: how many viewers can't decode `codec`, so the host sees what a
// choice costs before making it. Auto passes the codec it resolves to. The names are in adviceLines.
export function codecLabel(base, advice, codec) {
  const n = advice?.blocked?.find((b) => b.codec === codec)?.names.length ?? 0;
  return n ? `${base} (${n} can't watch)` : base;
}

// What auto picks from, as the app does (spec 2026-10-08-auto-codec-by-audience 5): the approved
// codecs no viewer is missing. `blocked` lists every inventory codec some viewer can't decode.
export function allowedCodecs(approved, advice) {
  return approved.filter((c) => !advice?.blocked?.some((b) => b.codec === c));
}

// The advice about `codecs` alone, the ones the side in use makes: `blocked` lists both sides', and nobody
// holds the other's back. bestCommon is the other's in a count from before Encode on changed.
export function adviceAmong(advice, codecs) {
  if (!advice) return advice;
  const { bestCommon = null } = advice;
  const best = !bestCommon || codecs.includes(bestCommon) ? bestCommon : allowedCodecs(codecs, advice)[0] ?? null;
  return { ...advice, bestCommon: best, blocked: (advice.blocked ?? []).filter((b) => codecs.includes(b.codec)) };
}

// current: the codec on air while streaming, the form's effective codec otherwise. autoCodec: what
// auto resolves to with this audience, null when the codec was chosen by hand.
export function adviceLines(advice, current, streaming, autoCodec = null) {
  if (!advice || !current) return [];
  const { cannotDecode = [], failed = [], unreachable = [], bestCommon = null, blocked = [] } = advice;
  const lines = [];
  if (bestCommon && better(bestCommon, current)) {
    // On auto the app goes back by itself, after its 60 s wait.
    if (streaming && bestCommon === autoCodec) lines.push([`Everyone decodes ${CODEC_NAMES[bestCommon]} again: Auto switches back within a minute.`]);
    else lines.push([`Everyone decodes ${CODEC_NAMES[bestCommon]}, more efficient than ${CODEC_NAMES[current]}.`]);
  }
  for (const b of blocked) {
    // "Held back" is for codecs better than both the current and the best common one; a worse one only
    // shows up when it is the current.
    if (b.codec !== current) {
      if (better(b.codec, current) && (!bestCommon || better(b.codec, bestCommon))) lines.push([`${CODEC_NAMES[b.codec]} held back by: `, ...names(b.names), '.']);
    }
    // While streaming the cannotDecode line names them; before Start switching is still free.
    else if (!streaming) lines.push([...names(b.names), ` won't be able to watch in ${CODEC_NAMES[current]}. ${forEveryone(bestCommon)}`]);
  }
  // Only while streaming: after Pause or a restart the last count still names the old codec's viewers.
  if (!streaming) return lines;
  if (cannotDecode.length) lines.push([...names(cannotDecode), ` cannot decode ${CODEC_NAMES[current]}. ${forEveryone(bestCommon)}`]);
  if (failed.length + unreachable.length) lines.push([...names([...failed, ...unreachable]), ' couldn\'t connect.']);
  return lines;
}
