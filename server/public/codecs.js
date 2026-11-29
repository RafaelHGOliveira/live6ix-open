// The codecs, best first (spec 3.2). Used by the page and by the server (src/protocol.js,
// src/count.js), like bitrate.js: one order for bestCommon, blocked and the advice sentences.
export const CODECS = ['av1', 'h265', 'h264'];
export const CODEC_NAMES = { av1: 'AV1', h265: 'H.265', h264: 'H.264' };

// The codecs the app's inventory passed, best first (CODECS order); none before the inventory.
export function inventoryCodecs(inventory) {
  const have = new Set((inventory?.encoders ?? []).map((e) => e.codec));
  return CODECS.filter((c) => have.has(c));
}
