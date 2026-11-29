// Pure logic for the viewer page's call tabs (call-tabs spec 6).
export const SIDE = 'side';

// The tab row: nothing for fewer than two lives; otherwise a tab per live and "Side by side" last.
// A name used before gets " 2", " 3" (one person live from two invites).
export function tabRow(lives, open) {
  if (lives.length < 2) return [];
  const used = new Map();
  const tabs = lives.map(({ id, name }) => {
    const n = (used.get(name) ?? 0) + 1;
    used.set(name, n);
    return { id, name: n === 1 ? name : `${name} ${n}`, open: id === open };
  });
  tabs.push({ id: SIDE, name: 'Side by side', open: open === SIDE });
  return tabs;
}

// Side by side's arrangement: the viewer's choice, else the window's shape (a portrait window stacks).
export const COLS = 'cols';
export const ROWS = 'rows';
export const sideLayout = (saved, portrait) => (saved === COLS || saved === ROWS ? saved : portrait ? ROWS : COLS);

// The first live's share of a split of two, kept where both stay watchable.
export const SPLIT_MIN = 0.2;
export const SPLIT_MAX = 0.8;
export const clampSplit = (s) => (Number.isFinite(s) ? Math.min(SPLIT_MAX, Math.max(SPLIT_MIN, s)) : 0.5);
// The split under the pointer: `start` and `size` are the stages' box along the split, `bar` the splitter's width.
export const splitAt = (pos, start, size, bar) => clampSplit((pos - start - bar / 2) / (size - bar));

// Where to go when a live ends: the oldest one left.
export const nextLive = (lives, endedId) => lives.find((l) => l.id !== endedId)?.id ?? null;

// A message id seen since the last reset is not fresh (the same message arrives on every socket).
export function chatSeen() {
  let seen = new Set();
  return {
    fresh(m) {
      if (seen.has(m.id)) return false;
      seen.add(m.id);
      return true;
    },
    reset(messages) {
      seen = new Set(messages.map((m) => m.id));
    },
  };
}

// The chat is online while any socket is open, and over only when every one is.
export function chatState(sockets) {
  return {
    online: sockets.some((s) => s.open),
    final: sockets.length > 0 && sockets.every((s) => s.final),
  };
}
