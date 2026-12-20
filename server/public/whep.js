// The media path of the pages: WHEP to the App's own media hub, through the App's network listener.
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

// Issue #34, with no relay (ADR 0001): a WHEP connection that reaches `failed` before connecting,
// or isn't `connected` this long after the WHEP answer, can't reach this Viewer's network directly.
export const CONNECT_TIMEOUT_MS = 15000;
export const UNREACHABLE_TEXT = 'This stream can\'t reach your network directly. Try another network: Wi-Fi instead of mobile data, or the reverse.';

// Follows `pc` (an RTCPeerConnection whose WHEP answer was just applied): `connected` each time it
// connects, `unreachable` once if it fails or times out before ever connecting, `lost` when it fails
// after it once connected. The returned stop() ends the following.
export function followConnection(pc, { connected, unreachable, lost }, timeoutMs = CONNECT_TIMEOUT_MS) {
  let ever = false;
  let told = false;
  const giveUp = () => {
    if (ever || told) return;
    told = true;
    unreachable();
  };
  const timer = setTimeout(giveUp, timeoutMs);
  const onChange = () => {
    const c = pc.connectionState;
    if (c === 'connected') {
      ever = true;
      clearTimeout(timer);
      connected();
    } else if (c === 'failed') {
      clearTimeout(timer);
      if (ever) lost();
      else giveUp();
    }
  };
  pc.addEventListener('connectionstatechange', onChange);
  // The Rendezvous page's connection is up before the media is attached to it.
  onChange();
  return () => {
    clearTimeout(timer);
    pc.removeEventListener('connectionstatechange', onChange);
  };
}
