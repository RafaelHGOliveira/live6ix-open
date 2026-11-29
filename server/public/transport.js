// Direct mode (spec 2026-10-08-direct-mode). Shared by the server (src/protocol.js, src/rooms.js)
// and the pages.
export const TRANSPORTS = ['server', 'direct'];
export const NO_DIRECT = 'This app version can\'t stream directly.';

export const STUN = 'stun:stun.cloudflare.com:3478';

// The WHEP endpoint for a transport: the VPS MediaMTX (Caddy's @whep) or live-control's relay to the app.
export const whepPath = (id, transport) => `/${id}/${transport === 'direct' ? 'direct' : 'whep'}`;

// Direct needs the browser's public address (STUN) to reach the broadcaster's PC; Server doesn't.
export const iceServers = (transport) => (transport === 'direct' ? [{ urls: STUN }] : []);

// Whether a state keeps a WHEP connection already up (spec 3.3, control lost). In Direct mode the
// media doesn't pass through live-control, so the app's socket dropping (`reconnecting`) doesn't stop it.
export const keepsWhep = (state, transport) => state === 'streaming' || (state === 'reconnecting' && transport === 'direct');

// Under the Transport field while Direct is chosen. 1.5: R5's measured 1.46 on the wire, rounded up.
export const directNote = (bitrateKbps) => `Media goes from this PC to each viewer: each one uses about ${Math.round((bitrateKbps * 1.5) / 1000)} Mbit/s of your upload and sees your IP address. Viewers behind some networks can't connect; switch to Server for them.`;
