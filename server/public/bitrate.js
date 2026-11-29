// Automatic bitrate by resolution, fps and codec, in kbit/s (spec 3.1). Used by the host page
// and by the server (config validation).
export const TABLE = {
  1440: {
    120: { av1: 16000, h265: 16000, h264: 16000 }, 90: { av1: 13500, h265: 15500, h264: 16000 },
    60: { av1: 10500, h265: 12000, h264: 16000 }, 30: { av1: 7000, h265: 8000, h264: 10000 },
  },
  1080: {
    120: { av1: 11500, h265: 14000, h264: 16000 }, 90: { av1: 9500, h265: 10000, h264: 13000 },
    60: { av1: 7000, h265: 8000, h264: 10000 }, 30: { av1: 6500, h265: 7000, h264: 9000 },
  },
  720: {
    120: { av1: 6500, h265: 7000, h264: 10000 }, 90: { av1: 5500, h265: 6000, h264: 8000 },
    60: { av1: 4000, h265: 4500, h264: 6000 }, 30: { av1: 3000, h265: 3000, h264: 4000 },
  },
};

export const MIN_KBPS = 1000;
export const MAX_KBPS = 16000;

// H.265 before H.264 (Rafael, 2026-10-13): a viewer whose browser can't decode it drops it from
// `capabilities`, and auto follows the audience down to H.264.
const AUTO_ORDER = ['av1', 'h265', 'h264'];

export function effectiveCodec(codec, approved) {
  if (codec !== 'auto') return codec;
  return AUTO_ORDER.find((c) => approved.includes(c)) ?? 'h264';
}

export function autoBitrate(codec, resolution, fps) {
  return TABLE[resolution][fps][codec];
}

export function validateBitrate(kbps) {
  return Number.isInteger(kbps) && kbps >= MIN_KBPS && kbps <= MAX_KBPS;
}

// Whether a change refills the bitrate from the table: the effective codec, resolution or fps changed.
export function refillsBitrate(before, after, approved) {
  return effectiveCodec(before.codec, approved) !== effectiveCodec(after.codec, approved)
    || before.resolution !== after.resolution || before.fps !== after.fps;
}

// Changing effective codec, resolution or fps overrides the manual value with the one from the table.
// A bitrate from the table is refilled on any change: the audience may have moved what auto picks
// since it was filled.
export function nextBitrate(before, after, currentKbps, approved) {
  const refill = refillsBitrate(before, after, approved) || before.bitrateFromTable === true;
  return refill ? autoBitrate(effectiveCodec(after.codec, approved), after.resolution, after.fps) : currentKbps;
}

// bitrateFromTable after a form change (spec 2026-10-08-auto-codec-by-audience 5): a typed bitrate is
// the broadcaster's, even when it equals a table value; a refill is the table's; anything else keeps it.
export function nextFromTable(before, after, typed, approved) {
  if (typed) return false;
  return refillsBitrate(before, after, approved) || before.bitrateFromTable === true;
}
