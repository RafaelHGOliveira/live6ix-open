// The Viewer page's End screen: what a Live shows once it ends (glossary "End screen").
// Pure: page.js asks, then draws. The lines live apart from ended.js, which the Host page also reads.

export const END_REASONS = {
  grace_expired: 'The app lost connection.',
  server_stopped: 'The server restarted.',
  update_required: "The broadcaster's app needs an update.",
};

export const ENDED_TITLE = 'Live ended · Live6ix';
export const GONE_TITLE = 'No live · Live6ix';

// end: { reason } (the `ended` message) or { code } (the control socket's close). Returns
// { headline, reason, title }, or null when today's overlay line stays (a kick, ban, 4429, 4400...).
export function endScreen(end) {
  if (end.code === 4404) return { headline: "This Live is over or the link doesn't exist", reason: '', title: GONE_TITLE };
  if (end.code !== undefined && end.code !== 1000) return null;
  const reason = Object.hasOwn(END_REASONS, end.reason) ? END_REASONS[end.reason] : '';
  return { headline: 'Live ended', reason, title: ENDED_TITLE };
}
