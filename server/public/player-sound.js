// The Viewer page's volume and mute, kept in this browser. The page mutes the <video> too (a browser that refuses
// to play with sound): only what the viewer did is a choice, and <video> says nothing about who changed it. So the
// page remembers what it set last. A `sound` is { muted, volume }.
export const SOUND_KEY = 'viewer-sound';

/** The choice of an earlier visit, from its stored text; with none, or one that makes no sense, full volume. */
export function rememberedSound(text) {
  try {
    const { muted, volume } = JSON.parse(text);
    if (typeof muted === 'boolean' && volume > 0 && volume <= 1) return { muted, volume };
  } catch {}
  return { muted: false, volume: 1 };
}

const silent = (sound) => sound.muted || sound.volume === 0;

/**
 * The choice after a `volumechange`, or null when the viewer changed nothing. The volume slid down to zero is a
 * mute: the choice keeps the last volume that could be heard, or unmuting on the next visit would bring no sound.
 * @param kept the choice until now
 * @param set what the <video> had when the page last set or read it
 * @param now what it has
 */
export function chosenSound(kept, set, now) {
  const muted = silent(now) === silent(set) ? kept.muted : silent(now);
  const volume = now.volume === set.volume || now.volume === 0 ? kept.volume : now.volume;
  return muted === kept.muted && volume === kept.volume ? null : { muted, volume };
}
