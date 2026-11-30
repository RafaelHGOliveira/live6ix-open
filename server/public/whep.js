// The media path of the pages: WHEP to the app's own MediaMTX, through live-control's relay to it.
export const STUN = 'stun:stun.cloudflare.com:3478';

// The WHEP endpoint of a live.
export const whepPath = (id) => `/${id}/direct`;

// The browser needs its public address (STUN) to reach the broadcaster's PC.
export const ICE_SERVERS = [{ urls: STUN }];

// Whether a state keeps a WHEP connection already up (spec 3.3, control lost): the media doesn't pass
// through live-control, so the app's socket dropping (`reconnecting`) doesn't stop it.
export const keepsWhep = (state) => state === 'streaming' || state === 'reconnecting';
