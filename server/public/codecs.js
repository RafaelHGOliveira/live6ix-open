// The codecs, best first (spec 3.2). Used by the page and by the server (src/protocol.js,
// src/count.js), like bitrate.js: one order for bestCommon, blocked and the advice sentences.
export const CODECS = ['av1', 'h265', 'h264'];
export const CODEC_NAMES = { av1: 'AV1', h265: 'H.265', h264: 'H.264' };

const codecsOf = (encoders) => CODECS.filter((c) => encoders.some((e) => e.codec === c));
const onSide = (inventory, side) => (inventory?.encoders ?? []).filter((e) => (e.cpu === true) === (side === 'cpu'));

// The codecs the app's inventory passed on either side, best first (CODECS order); none before the
// inventory. What goes on air reads codecsInUse.
export const inventoryCodecs = (inventory) => codecsOf(inventory?.encoders ?? []);

// The side in use (GLOSSARY "Encode on"): the one `config.encodeOn` asks for (missing: the GPU) when it
// has an approved encoder, else the other. As the core's `encoders::in_use`;
// docs/protocol/encode-on-cases.json holds both to it.
export function sideInUse(inventory, encodeOn) {
  const [chosen, other] = encodeOn === 'cpu' ? ['cpu', 'gpu'] : ['gpu', 'cpu'];
  return !onSide(inventory, chosen).length && onSide(inventory, other).length ? other : chosen;
}
// The one side with an approved encoder, in use whatever is chosen; null with both, or neither (no lists yet).
export function onlySide(inventory) {
  const side = sideInUse(inventory, 'gpu');
  return side === sideInUse(inventory, 'cpu') ? side : null;
}
export const encodersInUse = (inventory, encodeOn) => onSide(inventory, sideInUse(inventory, encodeOn));
export const codecsInUse = (inventory, encodeOn) => codecsOf(encodersInUse(inventory, encodeOn));
