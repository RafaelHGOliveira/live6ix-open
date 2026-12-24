// The Viewer page's volume and mute, kept in this browser. The page mutes the <video> too (a browser that refuses
// to play with sound): only what the viewer did is a choice, and <video> says nothing about who changed it. So the
// page remembers what it set last. A `sound` is { muted, volume }.
export const SOUND_KEY = 'viewer-sound';

// Firefox's volume key steps by 0.1 and stops at 1.4e-16, not at zero.
const isZero = (volume) => volume < 0.01;
// The least that comes back after a volume turned down to zero.
const BACK_FROM_ZERO = 0.25;

/** The choice of an earlier visit, from its stored text; with none, or one that makes no sense, full volume. */
export function rememberedSound(text) {
  try {
    const { muted, volume } = JSON.parse(text);
    if (typeof muted === 'boolean' && !isZero(volume) && volume <= 1) return { muted, volume };
  } catch {}
  return { muted: false, volume: 1 };
}

const silent = (sound) => sound.muted || isZero(sound.volume);

/**
 * The choice after a `volumechange`, or null when the viewer changed nothing. A volume turned down to zero is a
 * mute. The controls walk there step by step, so the last step before zero is no level anyone listened at: the
 * choice keeps one that can be heard, or unmuting on the next visit would bring no sound.
 * @param kept the choice until now
 * @param set what the <video> had when the page last set or read it
 * @param now what it has
 */
export function chosenSound(kept, set, now) {
  const muted = silent(now) === silent(set) ? kept.muted : silent(now);
  let volume = kept.volume;
  if (isZero(now.volume)) {
    if (!isZero(set.volume)) volume = Math.max(volume, BACK_FROM_ZERO);
  } else if (now.volume !== set.volume) volume = now.volume;
  return muted === kept.muted && volume === kept.volume ? null : { muted, volume };
}
