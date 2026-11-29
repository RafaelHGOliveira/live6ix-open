// The Viewer page's End screen: what a Live that is alone shows once it ends (glossary "End screen").
// Pure: page.js asks, then draws. The lines live apart from ended.js, which the Host page also reads.

export const END_REASONS = {
  grace_expired: 'The app lost connection.',
  replaced: 'The broadcaster opened a new one.',
  server_stopped: 'The server restarted.',
  ended_by_admin: 'Ended by the server admin.',
  update_required: "The broadcaster's app needs an update.",
};

export const ENDED_TITLE = 'Live ended · Live6ix';
export const GONE_TITLE = 'No live · Live6ix';

// end: { reason } (the `ended` message) or { code } (the control socket's close). lives: the last list
// of the call (null when none arrived), session: this view's Live. Returns { headline, reason, title },
// or null when today's overlay line stays (others are listed, or the end is a kick, ban, 4429, 4400...).
export function endScreen(end, lives, session) {
  if (end.code === 4404) return { headline: "This Live is over or the link doesn't exist", reason: '', title: GONE_TITLE };
  if (end.code !== undefined && end.code !== 1000) return null;
  if (lives?.some((l) => l.id !== session)) return null;
  const reason = Object.hasOwn(END_REASONS, end.reason) ? END_REASONS[end.reason] : '';
  return { headline: 'Live ended', reason, title: ENDED_TITLE };
}
