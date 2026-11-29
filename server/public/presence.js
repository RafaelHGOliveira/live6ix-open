// Who is in the room, for the host page (spec 2026-10-07-host-stats-presence 4.3). Pure, for
// test/presence.test.js.

export const MAX_LOG = 10;

// A change has to last this long to be news. It covers a control socket's reconnection (1 to 2 s),
// every socket dropping at once (a Caddy reload or restart) and the viewers' WHEP coming back after
// the app reconnects (the next MediaMTX poll, then WHEP: 2 to 4 s).
export const GRACE_MS = 8000;

// settled: what the log believes, id → {name, watching}; null until the first list after the page
// loads (the baseline). It survives the host socket's reconnections. since: id → when its current
// state started to differ from settled. back: ids watching when the stream went off air; they come
// back with it by themselves, which is no news.
export const initialPresence = () => ({ settled: null, since: new Map(), back: new Set(), removed: new Set() });

// list: the last `viewers` list ([{id, name, watching}]). live: streaming with the app connected.
// Returns the changes that lasted GRACE_MS, each with the time it happened. Arrivals and departures
// are logged whatever the state; watching changes only while live. chime: what the newest line that
// changes who watches rings, true rising (started) or false falling (stopped or left watching), null
// for none: the chime follows the log, so a blip or the viewers coming back with the stream are silent.
export function settle(p, list, live, now) {
  const entry = (v) => ({ name: v.name, watching: v.watching });
  if (!p.settled) return { presence: { ...p, settled: new Map(list.map((v) => [v.id, entry(v)])) }, lines: [], chime: null };
  const settled = new Map(p.settled);
  const since = new Map(p.since);
  const back = new Set(p.back);
  const gone = new Set(p.removed);
  const lines = [];
  let chime = null;
  let chimeAt = -Infinity;
  const ring = (up, at) => {
    if (at < chimeAt) return;
    chime = up;
    chimeAt = at;
  };
  const current = new Map(list.map((v) => [v.id, v]));
  for (const id of [...current.keys(), ...[...settled.keys()].filter((k) => !current.has(k))]) {
    if (gone.has(id)) continue; // kicked or banned from this page, which logged it already (kick-ban spec 5.2)
    const was = settled.get(id);
    const is = current.get(id);
    if (was && is && was.watching === is.watching) { // unchanged, or back inside the grace; a rename is no news
      settled.set(id, entry(is));
      since.delete(id);
      continue;
    }
    if (!since.has(id)) since.set(id, now);
    const at = since.get(id);
    if (now - at < GRACE_MS) continue;
    since.delete(id);
    if (!is) {
      settled.delete(id);
      back.delete(id);
      lines.push({ name: was.name, action: 'left', at });
      if (was.watching) ring(false, at);
      continue;
    }
    settled.set(id, entry(is));
    if (!was) {
      lines.push({ name: is.name, action: is.watching ? 'started watching' : 'opened the page', at });
      if (is.watching) ring(true, at);
    } else if (live && !(is.watching && back.delete(id))) {
      lines.push({ name: is.name, action: is.watching ? 'started watching' : 'stopped watching', at });
      ring(is.watching, at);
    }
  }
  // A removed tab that has left is forgotten, whether or not it ever settled.
  for (const id of gone) if (!current.has(id)) { settled.delete(id); since.delete(id); back.delete(id); gone.delete(id); }
  return { presence: { settled, since, back, removed: gone }, lines, chime };
}

// The host page kicked or banned this tab: its departure is no news and rings nothing.
export const removed = (p, id) => ({ ...p, removed: new Set([...p.removed, id]) });

const watchingIds = (entries) => [...entries].filter(([, v]) => v.watching).map(([id]) => id);

// The stream went off air: whoever is watching comes back with it, by the last list or by what the
// log still believes (a viewer whose drop came just before the state), and so does whoever was
// still expected from an earlier time (two restarts in a row).
export const offAir = (p, list) => ({
  ...p,
  back: new Set([...p.back, ...watchingIds((list ?? []).map((v) => [v.id, v])), ...watchingIds(p.settled ?? [])]),
});

// Newest first; lines come oldest first.
export const appendLog = (log, lines) => [...[...lines].reverse(), ...log].slice(0, MAX_LOG);
