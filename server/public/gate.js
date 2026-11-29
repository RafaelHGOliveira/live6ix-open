// What the viewer's gate shows (viewer-name-gate spec 3.1), from GET /api/discord/me's answer, or
// null when it failed or came too late. A username shows the logged-in card even with the login off:
// a valid cookie needs only the server's key.
export function gateView(me) {
  const username = typeof me?.username === 'string' && me.username ? me.username : null;
  const discord = me?.login === true;
  return username ? { mode: 'user', username, discord } : { mode: 'guest', username: null, discord };
}
