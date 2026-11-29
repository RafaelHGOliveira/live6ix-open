// The live chat's limits and pure logic (spec 2026-10-14-live-chat), shared by the pages
// (chat-panel.js, page.js) and the server (src/protocol.js, src/rooms.js), like names.js.

export const MAX_CHAT = 300; // UTF-16 code units, as protocol.js measures every text
export const CHAT_HISTORY = 100; // what the server keeps and sends a joining socket
export const CHAT_KEEP = 200; // what a page's list keeps
export const CHAT_BURST = 5; // messages per CHAT_WINDOW_MS: per IP for viewers, per socket for host pages
export const CHAT_WINDOW_MS = 5000; // the server's window, over arrival times
// The page's window, over send times: one second more, so a first message delayed on the way
// never puts a later one inside the server's window (spec 3.5).
export const CHAT_PAGE_WINDOW_MS = 6000;
export const CHAT_TONE_GAP_MS = 3000; // the host's chat tone rings at most this often (spec 6)
export const TOAST_MS = 5000; // how long a message unseen stays over the picture
export const TOASTS = 3; // at most this many at once; the oldest leaves
export const NAME_COLORS = 8; // style.css --chat-0 … --chat-7

// What names.js strips from a name (Cc, Cf, Z*, the letters that draw as blank) becomes a space,
// except the zero-width non-joiner and joiner and the tag characters: emoji sequences (families,
// the rainbow flag, the flags of Scotland or Wales) need them, and in a chat they are everyday text.
// A lookahead, not `v`-flag set subtraction: iOS Safari before 17 can't parse that.
const STRIP = /(?![\u200C\u200D\u{E0020}-\u{E007F}])[\p{Cc}\p{Cf}\p{Z}\u115F\u1160\u3164\uFFA0\u2800]/gu;
// Kept, but nothing on their own: a text of only these is blank.
const INVISIBLE = /[\u200C\u200D\u{E0020}-\u{E007F}\p{M}]/gu;

// One line of text, then trim. '' for a blank text or anything that isn't a string (spec 3.1).
export function cleanChat(text) {
  if (typeof text !== 'string') return '';
  const out = text.replace(STRIP, ' ').trim();
  return out.replace(INVISIBLE, '').trim() ? out : '';
}

// At most `burst` sends in any `windowMs` (sliding). allow() records a send it lets through;
// freeAt() is when the oldest recorded send leaves the window.
export function rateLimiter(burst = CHAT_BURST, windowMs = CHAT_WINDOW_MS) {
  const times = [];
  const prune = (now) => { while (times.length && times[0] <= now - windowMs) times.shift(); };
  return {
    allow(now) {
      prune(now);
      if (times.length >= burst) return false;
      times.push(now);
      return true;
    },
    freeAt: () => (times.length ? times[0] + windowMs : 0),
  };
}

export const unreadLabel = (n) => (n <= 0 ? '' : n > 9 ? '9+' : String(n));
// The tab's title with the unread count in front, as other chat sites do.
export const titleWith = (unread, title) => (unread > 0 ? `(${unreadLabel(unread)}) ${title}` : title);

// A color per name, the same on every page and every visit.
export function nameColor(name) {
  let h = 0;
  for (const c of String(name)) h = (h * 31 + c.codePointAt(0)) >>> 0;
  return h % NAME_COLORS;
}
