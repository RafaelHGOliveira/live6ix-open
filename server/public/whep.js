// The media path of the pages: WHEP to the App's own MediaMTX, through the App's network listener.
export const STUN = 'stun:stun.cloudflare.com:3478';

// The ids a page's path names: the Host page's (10 characters, the App's local listener) or the Link
// secret of a Viewer link (26, 130 bits: the network listener, issue #27).
export const validId = (id) => /^(?:[a-z2-7]{10}|[a-z2-7]{26})$/.test(id);

// The WHEP endpoint of a live.
export const whepPath = (id) => `/${id}/direct`;

// The browser needs its public address (STUN) to reach the broadcaster's PC.
export const ICE_SERVERS = [{ urls: STUN }];

// Whether a state keeps a WHEP connection already up (spec 3.3, control lost): the media doesn't pass
// through live-control, so the app's socket dropping (`reconnecting`) doesn't stop it.
export const keepsWhep = (state) => state === 'streaming' || state === 'reconnecting';
