import { CODEC_NAMES } from './codecs.js';

// What the viewer page declares in `capabilities` (spec 3.3), from what it saw in this page load.
// Pure, for test/declared.test.js. It changes only the declaration: the page keeps trying the codec
// on air whatever this says. It also holds the viewer's failure sentences that follow from the declaration.

// supported: what RTCRtpReceiver.getCapabilities says the browser decodes.
export function initialDeclaration(supported) {
  return { supported: [...supported], failed: [], connected: [], slow: [], failedOn: null, failure: null, watching: false };
}

// Whether a connectWhep error says something about the codec: the offer refused (400, MediaMTX's
// "codecs not supported by client", R3) or an answer this browser can't take (`answer`, tagged by
// connectWhep). A 404 or 5xx is the path (not ready, restarting), a fetch TypeError the network, and
// a failure before the offer left (RTCPeerConnection, createOffer) this browser: those are
// `unanswered`. `unreachable` is the connection after the answer (issue #34).
export function codecFailure(error) {
  if (error?.status != null) return error.status === 400;
  return error?.answer === true;
}

// failed: WHEP refused `codec` (codecFailure). unreachable: WHEP answered on `codec` but its
// connection failed or timed out (whep.js followConnection): whepFailed only, the codec stays declared.
// unanswered: WHEP never answered on `codec` for a reason that isn't the codec (the path, the request,
// this browser): failure `path`, for the advice only; it doesn't replace a `network` one.
// failure: the last failure's kind (`codec` | `network` | `path`), for the host's advice (spec 2026-10-08-direct-mode 3.3).
// connected: WHEP connected on `codec`. codec: a `streaming` state named `codec`. stopped: a state
// other than `streaming`, the next session is a new attempt. lost: WHEP went down outside a state
// change (failed after connecting, or stopWhep). connected sets watching; lost and stopped clear it.
// slow: this machine can't keep up decoding `codec` (playback.js tooSlow); never H.264, auto's floor.
export function nextDeclaration(d, { type, codec }) {
  const add = (list) => (list.includes(codec) ? list : [...list, codec]);
  if (type === 'failed') return { ...d, failed: add(d.failed), failedOn: codec, failure: 'codec' };
  if (type === 'slow') return codec === 'h264' ? d : { ...d, slow: add(d.slow) };
  if (type === 'unreachable') return { ...d, failedOn: codec, failure: 'network' };
  if (type === 'unanswered') return d.failure === 'network' ? d : { ...d, failedOn: codec, failure: 'path' };
  if (type === 'connected') return { ...d, connected: add(d.connected), failedOn: null, failure: null, watching: true };
  if (type === 'codec' && d.failedOn && d.failedOn !== codec) return { ...d, failedOn: null, failure: null };
  if (type === 'stopped') return { ...d, failedOn: null, failure: null, watching: false };
  if (type === 'lost') return { ...d, watching: false };
  return d;
}

// A codec WHEP refused leaves at once (spec 2026-10-08-auto-codec-by-audience 5): a 400 arrives
// before ICE, so it speaks about the codec, and the declaration now moves the codec on air. It comes
// back if a later attempt on it connects. getCapabilities only says "probably" (H.265 in Chrome needs a GPU).
// A slow codec connects fine, so it stays out until the page reloads.
export function declaredCapabilities(d) {
  const dropped = (c) => (d.failed.includes(c) && !d.connected.includes(c)) || d.slow.includes(c);
  const whepFailed = d.failedOn !== null;
  return {
    codecs: d.supported.filter((c) => !dropped(c)),
    whepFailed,
    ...(whepFailed ? { whepFailure: d.failure ?? 'network' } : {}),
    watching: d.watching,
  };
}

// The overlay when this browser lists no decoder for the codec on air. H.264 is the floor auto falls
// back to, so asking for it would be impossible advice: the viewer is told to change browser instead.
export function undecodableText(codec) {
  if (codec === 'h264') return 'Your browser cannot play this stream. Try another browser.';
  return `Your browser cannot decode ${CODEC_NAMES[codec] ?? codec}. Ask the broadcaster to switch to H.264.`;
}

// The retry line after a WHEP attempt that never connected: the codec when the offer was refused
// (codecFailure), otherwise the path or the network.
export function connectFailureText(error) {
  if (codecFailure(error)) return 'Your browser could not play the stream\'s codec. Trying again…';
  return 'Could not connect. Trying again…';
}
