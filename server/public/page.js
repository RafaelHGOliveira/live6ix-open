import { sourceValue, sourceAvailable, exclusionRows, appSound, listedExclusions, formConfig, bitrateField, startBlocker, advancedFields, replayEstimate, bothOff, lowerBitrateBlock, BOTH_OFF, DEFAULT_HOTKEY, DEFAULT_REPLAY_MINUTES, hotkeyFromEvent, hotkeyLabel, micDeviceView, micDeviceField, encodeOnView, encodeOnField } from './form.js';
import { codecLabel } from './advice.js';
import { CODECS, CODEC_NAMES } from './codecs.js';
import { MAX_NAME, clientLabel, viewerName, blankName } from './names.js';
import { initialDeclaration, nextDeclaration, declaredCapabilities, codecFailure, undecodableText, connectFailureText } from './declared.js';
import { statsParts, freezeNote, upstreamLine } from './stats.js';
import { PLAYBACK_EVERY_MS, SLOW_WINDOW_MS, QUALITY_EVERY_MS, readStats, readQuality, qualityView, playbackReport, tooSlow } from './playback.js';
import { thumbView } from './thumbnail.js';
import { whepPath, ICE_SERVERS, keepsWhep, validId, followConnection, UNREACHABLE_TEXT } from './whep.js';
import { NONE, pinch, pan } from './zoom.js';
import { SOUND_KEY, rememberedSound, chosenSound } from './player-sound.js';
import { titleWith, CHAT_TONE_GAP_MS, nameColor } from './chat.js';
import { chatPanel } from './chat-panel.js';
import { createHostModel, replayStatus, videoStatus, audioStatus, reachLines, roomGroups, previewAwayMs } from './host-model.js';
import { REASONS } from './ended.js';
import { endScreen } from './end-screen.js';
import { foldCard, foldDetails } from './fold.js';

const $ = (id) => document.getElementById(id);
// The Rendezvous page (issue #33): the same page built static for GitHub Pages
// (scripts/build-rendezvous.mjs marks <html data-rendezvous>). Its link carries the Link secret and
// the room key in the fragment, and rendezvous.js stands in for the Viewer socket and the WHEP POST:
// one WebRTC connection to the App carries the data channel and the media.
const punched = document.documentElement.hasAttribute('data-rendezvous') ? await import('./rendezvous.js') : null;
const room = punched?.takeFragment() ?? null;
const oldLink = room?.old ?? false;
const id = punched ? room?.secret ?? '' : location.pathname.slice(1);
const STORED_KEY = `key:${id}`;
const RETRY_MS = [1000, 2000, 4000, 8000, 15000];
const retryDelay = (n) => RETRY_MS[Math.min(n, RETRY_MS.length - 1)];

// The key comes in the fragment, leaves the address bar, and stays only in this tab.
function readKey() {
  if (location.hash.length > 1) {
    let key = null;
    try { key = decodeURIComponent(location.hash.slice(1)); } catch {} // malformed: as if there were no key
    history.replaceState(null, '', location.pathname);
    if (key) {
      try { sessionStorage.setItem(STORED_KEY, key); } catch {}
      return key;
    }
  }
  try { return sessionStorage.getItem(STORED_KEY); } catch { return null; }
}

function forgetKey() {
  try { sessionStorage.removeItem(STORED_KEY); } catch {}
}

// Control socket. A drop (Caddy reload, network) reconnects with growing waits; onClose(code)
// returns false when the close is final.
function control(hello, onMessage, onClose) {
  const protocol = location.protocol === 'https:' ? 'wss' : 'ws';
  let ws = null;
  let failures = 0;
  function open() {
    const mine = new WebSocket(`${protocol}://${location.host}/api/ws/${id}`);
    ws = mine;
    mine.addEventListener('open', () => mine.send(JSON.stringify({ type: 'hello', ...hello })));
    mine.addEventListener('message', (e) => {
      const m = JSON.parse(e.data);
      if (m.type === 'hello_ok') failures = 0;
      onMessage(m);
    });
    mine.addEventListener('close', (e) => {
      if (onClose(e.code)) setTimeout(open, retryDelay(failures++));
    });
  }
  open();
  return {
    send: (m) => { if (ws?.readyState === 1) ws.send(JSON.stringify(m)); },
    isOpen: () => ws?.readyState === 1,
  };
}

// WHEP's POST to the App's network listener: the answer and its session, or the status that refused it.
const httpPost = (url) => async (sdp, signal) => {
  const r = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/sdp' }, body: sdp, signal });
  if (!r.ok) return { status: r.status };
  return { status: r.status, session: r.headers.get('Location'), sdp: await r.text() };
};

// WHEP without trickle: waits to gather candidates and sends the whole offer through `post` (the
// POST, or on the Rendezvous page the relays: rendezvous.js mediaPost). Tracks go into the
// shared `stream`; close() takes out only this connection's tracks. The POST, reading the answer and
// applying it have WHEP_DEADLINE_MS together (the deadline aborts `controller`, the caller's fresh
// AbortController), and the caller's stop aborts it at once: a network that died silently would
// otherwise hold the fetch until TCP gives up (~20 s on Windows). Both end as an AbortError, which
// has no `status` and no `answer`: `unanswered`, not the codec.
const WHEP_DEADLINE_MS = 15000;
async function connectWhep(post, stream, onTrack, ice, controller) {
  const pc = new RTCPeerConnection({ iceServers: ice });
  const tracks = [];
  let session = null;
  // Tab closed without DELETE leaves the session listed for ~30 s (measured in R3) and inflates the count.
  const leave = () => {
    if (session) fetch(new URL(session, location.href), { method: 'DELETE', keepalive: true }).catch(() => {});
  };
  const close = () => {
    removeEventListener('pagehide', leave);
    pc.close();
    for (const t of tracks) { stream.removeTrack(t); t.stop(); }
    leave();
  };
  pc.addTransceiver('video', { direction: 'recvonly' });
  pc.addTransceiver('audio', { direction: 'recvonly' });
  pc.addEventListener('track', (e) => {
    tracks.push(e.track);
    stream.addTrack(e.track);
    onTrack();
  });
  let deadline = null;
  try {
    await pc.setLocalDescription(await pc.createOffer());
    await new Promise((ready) => {
      if (pc.iceGatheringState === 'complete') return ready();
      pc.addEventListener('icegatheringstatechange', () => {
        if (pc.iceGatheringState === 'complete') ready();
      });
      setTimeout(ready, 2000);
    });
    deadline = setTimeout(() => controller.abort(), WHEP_DEADLINE_MS);
    const r = await post(pc.localDescription.sdp, controller.signal);
    if (!(r.status >= 200 && r.status < 300)) {
      const error = new Error(`WHEP ${r.status}`);
      error.status = r.status;
      throw error;
    }
    session = r.session ?? null;
    if (session) addEventListener('pagehide', leave);
    await pc.setRemoteDescription({ type: 'answer', sdp: r.sdp }).catch((e) => { throw Object.assign(e, { answer: true }); });
  } catch (e) {
    close();
    throw e;
  } finally {
    clearTimeout(deadline);
  }
  return { pc, close };
}

function decodableCodecs() {
  const list = RTCRtpReceiver.getCapabilities?.('video')?.codecs ?? [];
  const types = new Set(list.map((c) => c.mimeType.toLowerCase()));
  return CODECS.filter((c) => types.has(`video/${c}`));
}

// ---------------------------------------------------------------- viewer
// kick-ban spec 1.2: what the viewer sees when the host takes them out.
const KICKED = 'The broadcaster removed you from this live. Reload the page to come back.';
const BANNED = 'You were banned from this live.';
const VIEWER_FINAL = {
  1000: 'Stream ended.',
  4400: 'Could not join. Reload the page.',
  4403: KICKED,
  4404: 'Stream ended or invalid link.',
  4429: 'This live is full: 15 viewers at most. Reload the page later to try again.',
  // The Rendezvous page met an App that speaks another version (rendezvous.js VERSION_CODE).
  4426: 'This live runs another version of Live6ix, which this page can\'t join. Ask the broadcaster to update the app.',
  // The App's version is newer than this page's (rendezvous.js VERSION_NEWER_CODE): this page is the old one.
  4427: 'This page is out of date for this live. Reload it (Ctrl+F5) to join.',
};

// A random id kept in this browser (kick-ban spec 5.1): a ban catches it again after a reload or a
// new name. No storage: none (the ban then has the IP).
const BROWSER_KEY = 'viewer-browser';
function browserMark() {
  try {
    let mark = localStorage.getItem(BROWSER_KEY);
    if (!mark) {
      mark = crypto.randomUUID?.() ?? `${Date.now().toString(36)}${String(Math.random()).slice(2)}`;
      localStorage.setItem(BROWSER_KEY, mark);
    }
    return mark;
  } catch {
    return null;
  }
}

// The gate (viewer-name-gate spec 3): a typed name before the live. Nothing connects before it, so
// the host sees nobody until a name is chosen.
const NAME_KEY = 'viewer-name';

function viewerMode() {
  $('gate').hidden = false;
  const field = $('gate-name');
  field.maxLength = MAX_NAME;
  try { field.value = localStorage.getItem(NAME_KEY) ?? ''; } catch {}

  // Synchronous from the click or Enter: watchLive's video.play() runs inside the gesture (sound).
  let passed = false;
  function pass(name) {
    if (passed) return;
    passed = true;
    $('gate').hidden = true;
    watchLive(name);
  }
  field.addEventListener('input', () => field.setCustomValidity(''));
  $('gate-form').addEventListener('submit', (e) => {
    e.preventDefault();
    if (blankName(field.value)) {
      field.setCustomValidity('Type your name to watch.');
      field.reportValidity(); // focuses the field and shows why
      return;
    }
    field.value = field.value.trim();
    try { localStorage.setItem(NAME_KEY, field.value); } catch {}
    pass(viewerName(field.value, clientLabel(navigator.userAgent)));
  });
}

// The side chat (live-chat spec 5). Seen: open, at least half on screen, not under a full-screen
// stage, in a visible tab; a message that arrives unseen counts on the Chat button and pops up over
// the picture. Open or closed stays in this browser. name: what the gate gave, shown as "You chat as".
const CHAT_KEY = 'chat';
function viewerChat(send, name) {
  const panel = $('chat');
  const button = $('chat-toggle');
  let title = document.title;
  let open = true;
  try { open = localStorage.getItem(CHAT_KEY) !== 'closed'; } catch {}
  let inView = false;
  let unread = 0;
  const drawTitle = () => { document.title = titleWith(document.hidden ? unread : 0, title); };
  const chat = chatPanel($('chat-body'), {
    send, badge: $('chat-unread'), toasts: $('chat-toasts'), who: name,
    onUnread: (n) => { unread = n; drawTitle(); },
  });
  const update = () => chat.seen(open && inView && !document.fullscreenElement && !document.hidden);
  function draw() {
    panel.hidden = !open;
    button.setAttribute('aria-expanded', String(open));
    update();
  }
  function setOpen(next) {
    open = next;
    try { localStorage.setItem(CHAT_KEY, open ? 'open' : 'closed'); } catch {}
    draw();
  }
  // Half of the list and field, not the panel's edge: a header peeking at the bottom of a phone isn't "seen".
  // (isIntersecting is true for any overlap: the ratio is what the threshold is about.)
  new IntersectionObserver((entries) => { inView = entries.at(-1).intersectionRatio >= 0.5; update(); }, { threshold: [0, 0.5] }).observe($('chat-body'));
  button.addEventListener('click', () => setOpen(!open));
  $('chat-close').addEventListener('click', () => setOpen(false));
  document.addEventListener('fullscreenchange', update);
  document.addEventListener('visibilitychange', () => { update(); drawTitle(); });
  draw();
  chat.retitle = (t) => { title = t; drawTitle(); }; // the End screen's tab title
  return chat;
}

// The live itself, once the gate gave a name (viewer-name-gate spec 3.2). The tab and the browser
// id are made here, once per page load.
function watchLive(name) {
  $('viewer').hidden = false;
  const stage = $('stage');

  // "N watching" and who (LIMITS.md, "Viewer `count`"). The page itself first; each name in its
  // chat color.
  const watchers = $('watching-list');
  const watchingToggle = $('watching-toggle');
  let drawnWatchers = '';
  function drawCount(count, list) {
    $('count').textContent = count ?? 0;
    const rows = [...list.filter((v) => v.you), ...list.filter((v) => !v.you)];
    const key = JSON.stringify(rows);
    if (key === drawnWatchers) return;
    drawnWatchers = key;
    watchers.querySelector('.names').replaceChildren(...(rows.length === 0
      ? [Object.assign(document.createElement('span'), { className: 'empty', textContent: 'Nobody yet.' })]
      : rows.map((v) => {
        const row = document.createElement('span');
        row.setAttribute('role', 'listitem');
        const name = Object.assign(document.createElement('span'), { className: 'watcher', textContent: v.name, dir: 'auto' });
        name.style.color = `var(--chat-${nameColor(v.name)})`;
        row.append(name);
        if (v.you) row.append(' ', Object.assign(document.createElement('span'), { className: 'you', textContent: '(you)' }));
        return row;
      })));
  }
  function showWatchers(open) {
    watchers.hidden = !open;
    watchingToggle.setAttribute('aria-expanded', String(open));
  }
  watchingToggle.addEventListener('click', () => showWatchers(watchers.hidden));
  document.addEventListener('click', (e) => { if (!watchers.hidden && !e.target.closest('.watching')) showWatchers(false); });
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || watchers.hidden) return;
    showWatchers(false);
    watchingToggle.focus();
  });

  // The End screen replaces the player; the chat stays beside it and closes as today.
  function showEnd(s) {
    $('end-headline').textContent = s.headline;
    $('end-reason').textContent = s.reason;
    $('end-reason').hidden = !s.reason;
    stage.hidden = $('quality').hidden = true;
    $('end-screen').hidden = false;
    view.unzoom();
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    const video = stage.querySelector('video');
    if (video?.webkitDisplayingFullscreen) video.webkitExitFullscreen?.(); // iPhone: no fullscreenElement
    chat.retitle(s.title);
  }

  const chat = viewerChat((m) => view.send(m), name);
  const view = liveView(stage, {
    name,
    tab: crypto.randomUUID?.() ?? String(Math.random()).slice(2),
    browser: browserMark(),
    decodable: decodableCodecs(),
    chat,
    onCount: drawCount,
    onEnded: (end) => {
      const s = endScreen(end);
      if (s) showEnd(s);
    },
    onSocket: (s) => chat.online(s.open, s.final),
  });
}

// One live in one stage: its socket, its WHEP, its overlay, its reports.
// Options: name, tab and browser id (made once by watchLive), decodable codecs, the chat panel and
// the callbacks (onCount(n, viewers), onEnded({ reason } | { code }), onSocket({ open, final })).
function liveView(stage, { name, tab, browser, decodable, chat, onCount, onEnded, onSocket }) {
  const video = stage.querySelector('video');
  const overlay = stage.querySelector('.overlay');
  const message = stage.querySelector('.message');
  const unmute = stage.querySelector('.unmute');
  const stream = new MediaStream();
  video.srcObject = stream; // same <video> and same stream on all reconnections
  // The viewer's volume and mute stay in this browser (player-sound.js).
  let chosen = rememberedSound(null);
  try { chosen = rememberedSound(localStorage.getItem(SOUND_KEY)); } catch {}
  const soundNow = () => ({ muted: video.muted, volume: video.volume });
  let soundSet; // what the page set, or last read: a `volumechange` away from it is the viewer's
  function putSound(muted) {
    video.muted = muted;
    video.volume = chosen.volume;
    soundSet = soundNow();
  }
  putSound(chosen.muted);
  unmute.hidden = true;
  const unzoom = zoomable(stage, video);
  video.play().catch(() => {}); // still inside the gate's click: enables sound
  let ctl = null;
  let whep = null;
  let connecting = false;
  let attempt = null; // the AbortController of the connectWhep in flight: stopWhep ends it instead of waiting for the fetch
  let epoch = 0; // bumped by stopWhep: a connection still negotiating from before is discarded
  let retryTimer = null;
  let unfollow = null; // ends followConnection on the current WHEP
  // This page's connection failed or timed out on the network and hasn't played since (issue #34):
  // its message stays through the retries until the video plays.
  let cantReach = false;
  // The playback report (live-diagnostics spec 4.2): every 2 s while this WHEP plays (issue #29). Two
  // windows of 10 s in a row too slow to decode `codec` take it out of the declaration (auto-codec-by-audience spec 5);
  // a hidden tab isn't judged: its drops cost nobody a frame, and must not move the room's codec.
  let playbackTimer = null;
  let qualityTimer = null;
  function stopPlayback() {
    clearInterval(playbackTimer);
    playbackTimer = null;
    clearInterval(qualityTimer);
    qualityTimer = null;
    $('quality').hidden = true;
  }
  // The line under the picture: size, frame rate and bitrate, redrawn every 2 s (a hidden tab skips it).
  function startQuality(conn) {
    let last = null;
    qualityTimer = setInterval(async () => {
      if (whep !== conn) return;
      if (document.hidden) { last = null; return; }
      let snap;
      try { snap = readQuality(await conn.pc.getStats()); } catch { return; }
      const v = qualityView(last, snap);
      last = snap;
      $('quality').hidden = !v;
      $('q-res').textContent = v?.res ?? '';
      $('q-fps').textContent = v?.fps ? `${v.fps} fps` : '';
      $('q-rate').textContent = v?.rate ?? '';
    }, QUALITY_EVERY_MS);
  }
  function startPlayback(conn, codec) {
    stopPlayback();
    startQuality(conn);
    let last = null;
    let judged = null; // the snapshot the current `tooSlow` window starts at
    let slow = 0;
    playbackTimer = setInterval(async () => {
      if (whep !== conn) return stopPlayback();
      let snap;
      try { snap = readStats(await conn.pc.getStats()); } catch { return; }
      const m = playbackReport(last, snap);
      last = snap;
      if (!judged) judged = snap;
      else if (!(snap.at - judged.at < SLOW_WINDOW_MS)) {
        slow = !document.hidden && tooSlow(judged, snap) ? slow + 1 : 0;
        judged = snap;
      }
      if (m) ctl?.send(m);
      if (slow === 2) report({ type: 'slow', codec });
    }, PLAYBACK_EVERY_MS);
  }
  let failures = 0;
  let declaration = initialDeclaration(decodable);
  let sent = null; // last capabilities sent on this socket; unchanged ones are not repeated
  let ended = false;
  let state = { state: 'waiting' };
  let token = ''; // this socket's, from hello_ok: every WHEP carries it (kick-ban spec 4.2)
  // On the Rendezvous page: the relays, once the gate let this Viewer in (nothing connects before it).
  const connected = punched?.loadRelays().then((relays) => punched.rendezvous({ relays, ...room }));

  // After a reconnection the stream had no tracks for a moment and the <video> may have paused.
  // After a reconnection the browser may still refuse sound: play muted, and offer it back.
  const play = () => {
    video.play().catch((e) => {
      if (e.name !== 'NotAllowedError' || video.muted) return;
      putSound(true);
      unmute.hidden = false;
      video.play().catch(() => {});
    });
  };
  unmute.addEventListener('click', () => { video.muted = false; });
  video.addEventListener('volumechange', () => {
    const now = soundNow();
    const next = chosenSound(chosen, soundSet, now);
    soundSet = now;
    if (next) {
      chosen = next;
      try { localStorage.setItem(SOUND_KEY, JSON.stringify(next)); } catch {}
    }
    if (!video.muted) unmute.hidden = true; // unmuted by the native controls or the button
  });
  // A live has nothing to pause: the button, a click on the picture, the space bar all play again.
  // Not a stream without tracks (between WHEPs, after the end): it would end and pause again.
  // The system's pause (media keys, AirPods out of the ear on the Mac) never reaches the <video>.
  video.addEventListener('pause', () => { if (stream.active) play(); });
  try { navigator.mediaSession?.setActionHandler('pause', () => {}); } catch {}
  const wanted = () => !ended && state.state === 'streaming' && decodable.includes(state.codec);

  // The native controls go with the message: under it they can't be clicked, and their loading
  // spinner showed through the dimmed overlay on top of the text.
  function show(text) {
    message.textContent = text;
    overlay.hidden = !text;
    video.controls = !text && !stage.classList.contains('zoomed');
  }
  // force: after hello_ok the server knows nothing about this socket, so send even if unchanged.
  function sendCapabilities(force = false) {
    const m = { type: 'capabilities', ...declaredCapabilities(declaration), name, tab };
    const text = JSON.stringify(m);
    if (!force && text === sent) return;
    sent = text;
    ctl?.send(m);
  }
  function report(event) {
    declaration = nextDeclaration(declaration, event);
    sendCapabilities();
  }
  function stopWhep() {
    stopPlayback();
    unfollow?.();
    unfollow = null;
    epoch++;
    attempt?.abort();
    clearTimeout(retryTimer);
    retryTimer = null;
    whep?.close();
    whep = null;
    report({ type: 'lost' }); // also the `failed` path, which comes through here before retry
  }
  function retry(text) {
    show(text);
    clearTimeout(retryTimer);
    retryTimer = setTimeout(() => { retryTimer = null; watch(); }, retryDelay(failures++));
  }
  async function watch() {
    if (!wanted() || whep || connecting) return;
    clearTimeout(retryTimer);
    retryTimer = null;
    connecting = true;
    const mine = epoch;
    const codec = state.codec;
    show(cantReach ? UNREACHABLE_TEXT : 'Connecting…');
    let current = null;
    let error = null;
    attempt = new AbortController();
    try {
      // On the Rendezvous page the media already rides the data channel's connection: nothing to negotiate.
      // The data channel dropping takes the connection, and so the media, with it: `whep` is let go, or the
      // next `streaming` would find it set and never attach the new connection's tracks.
      current = punched ? punched.attachMedia(ctl, stream, play, () => { if (whep === current) stopWhep(); }) : await connectWhep(httpPost(`${whepPath(id)}?token=${encodeURIComponent(token)}`), stream, play, ICE_SERVERS, attempt);
    } catch (e) { error = e; }
    attempt = null;
    connecting = false;
    if (mine !== epoch || !wanted()) { // the state changed meanwhile: start over for the current one
      current?.close();
      watch();
      return;
    }
    if (error) {
      if (error.status === 401) return retry('Room full. Trying again…');
      // the control socket reconnected meanwhile: the next try carries the new token
      if (error.status === 403) return retry(cantReach ? UNREACHABLE_TEXT : 'Could not connect. Trying again…');
      // never answered: a refused offer is the codec, anything else the path or the request
      // (`unanswered`): the host's advice names it, but only the connection after the answer says
      // the network can't be reached (issue #34).
      report({ type: codecFailure(error) ? 'failed' : 'unanswered', codec });
      return retry(cantReach && !codecFailure(error) ? UNREACHABLE_TEXT : connectFailureText(error));
    }
    whep = current;
    // The answer is in: from now on the connection is ICE's, which is the network (issue #34).
    unfollow = followConnection(current.pc, {
      connected: () => {
        if (whep !== current) return;
        cantReach = false;
        failures = 0;
        show('');
        play();
        report({ type: 'connected', codec });
        startPlayback(current, codec);
      },
      // failed, or not connected 15 s after the answer: the codec was accepted, so the network
      // can't be reached directly. It keeps retrying underneath, under the same message.
      unreachable: () => {
        if (whep !== current) return;
        stopWhep();
        cantReach = true;
        report({ type: 'unreachable', codec });
        retry(UNREACHABLE_TEXT);
      },
      lost: () => {
        if (whep !== current) return;
        stopWhep();
        retry('Connection lost. Reconnecting…'); // the network, not the codec
      },
    });
  }
  function applyState() {
    if (ended) return;
    const e = state.state;
    if (!keepsWhep(e)) stopWhep();
    if (e === 'waiting') return show('Waiting for the stream to start.');
    if (e === 'restarting') return show('The stream is starting…');
    // A connected WHEP stays (keepsWhep): no overlay over a playing video.
    if (e === 'reconnecting') return whep ? undefined : show('The broadcaster lost connection. Waiting…');
    if (!decodable.includes(state.codec)) {
      stopWhep();
      return show(undecodableText(state.codec));
    }
    watch();
  }

  // The Viewer socket, or on the Rendezvous page the data channel to the App's peer.
  const open = punched ? (hello, onMessage, onClose) => punched.channelControl(connected, hello, onMessage, onClose, { ice: ICE_SERVERS, retryDelay }) : control;
  ctl = open({ role: 'viewer', ...(browser ? { browser } : {}) }, (m) => {
    if (m.type === 'hello_ok') {
      token = m.token ?? '';
      sendCapabilities(true);
      onSocket({ open: true, final: false });
    } else if (m.type === 'state') {
      state = m;
      if (m.state === 'streaming') report({ type: 'codec', codec: m.codec });
      else if (!(whep && keepsWhep(m.state))) report({ type: 'stopped' }); // still watching while a WHEP outlives the app's socket
      applyState();
    }
    else if (m.type === 'count') onCount(m.watching, m.viewers ?? []);
    else if (m.type === 'chat_history') chat.history(m.messages);
    else if (m.type === 'chat') chat.add(m);
    else if (m.type === 'ended') {
      ended = true; stopWhep(); show(REASONS[m.reason] ?? 'Stream ended.');
      onEnded({ reason: m.reason });
    } else if (m.type === 'removed') { ended = true; stopWhep(); show(m.banned ? BANNED : KICKED); }
  }, (code) => {
    const already = ended; // the stream's end (or removal) already reached the controller as a message
    const again = viewerClosed(code);
    onSocket({ open: false, final: !again }); // a page that won't reconnect closes its chat for good (spec 5.2)
    if (!again && (code === 1000 || code === 4404) && !already) onEnded({ code });
    return again;
  });

  // Whether the page reconnects after this close (the control socket's close callback).
  function viewerClosed(code) {
    if (ended) return false;
    if (Object.hasOwn(VIEWER_FINAL, code)) {
      ended = true;
      stopWhep();
      show(VIEWER_FINAL[code]);
      return false;
    }
    // The video keeps playing: only a state or ended from the server stops it.
    if (!whep) show('Connection lost. Reconnecting…');
    return true;
  }

  return {
    send: (m) => ctl.send(m),
    unzoom,
  };
}

// ---------------------------------------------------------------- pinch zoom (viewer)
// Touch only: two fingers zoom, one finger drags the zoomed picture, a double tap goes back to the
// whole picture. While zoomed the native controls are off: they would be scaled with the picture.
function zoomable(stage, video) {
  const fingers = new Map(); // pointerId -> point in the stage, in the order they touched
  let view = NONE;
  let start = null; // view and fingers when the current gesture began or last changed fingers
  let tap = null; // a touch that may still be a tap
  let lastTap = 0;
  const point = (e) => {
    const r = stage.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  };
  function apply(v) {
    view = v;
    const zoomed = v.s > 1;
    video.style.transform = zoomed ? `translate(${v.x}px, ${v.y}px) scale(${v.s})` : '';
    video.controls = !zoomed && stage.querySelector('.overlay').hidden; // show() keeps them off under a message
    stage.classList.toggle('zoomed', zoomed);
  }
  const rebase = () => { start = { view, fingers: [...fingers.values()] }; };

  video.addEventListener('pointerdown', (e) => {
    // In the native full screen the browser ignores the transform, and a pinch would only turn the controls off.
    if (e.pointerType !== 'touch' || document.fullscreenElement) return;
    fingers.set(e.pointerId, point(e));
    tap = fingers.size === 1 ? { at: e.timeStamp, from: point(e) } : null;
    rebase();
  });
  video.addEventListener('pointermove', (e) => {
    if (!fingers.has(e.pointerId)) return;
    const p = point(e);
    fingers.set(e.pointerId, p);
    if (tap && Math.hypot(p.x - tap.from.x, p.y - tap.from.y) > 10) tap = null;
    const [a, b] = fingers.values();
    const [a0, b0] = start.fingers;
    const w = video.offsetWidth, h = video.offsetHeight;
    apply(b ? pinch(start.view, a0, b0, a, b, w, h) : pan(start.view, a.x - a0.x, a.y - a0.y, w, h));
  });
  const lift = (e) => {
    if (!fingers.delete(e.pointerId)) return;
    rebase();
    if (e.type !== 'pointerup' || !tap || e.timeStamp - tap.at > 300) return;
    if (view.s > 1 && tap.at - lastTap < 350) apply(NONE);
    lastTap = tap.at;
    tap = null;
  };
  video.addEventListener('pointerup', lift);
  video.addEventListener('pointercancel', lift); // the browser took the touch to scroll the page
  addEventListener('resize', () => apply(NONE)); // turning the phone or full screen: a new box
  return () => apply(NONE);
}

// ---------------------------------------------------------------- join/leave chime
// Short tones: rising when someone joins, falling when someone leaves, one high note for chat
// messages the host didn't see, at most one per CHAT_TONE_GAP_MS (live-chat spec 6). The choice and
// the volume stay in this browser; without storage the chime just starts on at half volume.
const CHIME_KEY = 'chime';
const JOINED = [660, 880];
const LEFT = [880, 660];
const CHAT_NOTE = [1175];
let audio = null;

function chimePrefs() {
  try {
    const saved = JSON.parse(localStorage.getItem(CHIME_KEY));
    if (typeof saved?.on === 'boolean' && saved.volume >= 0 && saved.volume <= 1) return saved;
  } catch {}
  return { on: true, volume: 0.5 };
}

function saveChimePrefs(prefs) {
  try { localStorage.setItem(CHIME_KEY, JSON.stringify(prefs)); } catch {}
}

function playChime(notes, volume) {
  if (volume <= 0) return;
  try {
    audio ??= new AudioContext();
    audio.resume().catch(() => {}); // stays silent until the host has clicked something on the page
    const peak = 0.3 * volume * volume; // squared: the slider feels even to the ear
    notes.forEach((frequency, i) => {
      const at = audio.currentTime + i * 0.12;
      const oscillator = new OscillatorNode(audio, { frequency });
      const gain = new GainNode(audio, { gain: 0 });
      gain.gain.setValueAtTime(0, at); // anchors the ramp at the note, not at the context's start
      gain.gain.linearRampToValueAtTime(peak, at + 0.01);
      gain.gain.exponentialRampToValueAtTime(0.0001, at + 0.25);
      oscillator.connect(gain).connect(audio.destination);
      oscillator.start(at);
      oscillator.stop(at + 0.26);
    });
  } catch {} // no Web Audio: no chime
}

function setupChime() {
  const prefs = chimePrefs();
  const button = $('chime');
  const slider = $('chime-volume');
  const draw = () => {
    button.setAttribute('aria-pressed', String(prefs.on));
    button.querySelector('use').setAttribute('href', prefs.on ? '#i-bell' : '#i-bell-off');
    slider.disabled = !prefs.on;
    slider.value = prefs.volume;
  };
  draw();
  button.addEventListener('click', () => {
    prefs.on = !prefs.on;
    saveChimePrefs(prefs);
    draw();
    if (prefs.on) playChime(JOINED, prefs.volume);
  });
  slider.addEventListener('input', () => { prefs.volume = Number(slider.value); saveChimePrefs(prefs); });
  slider.addEventListener('change', () => playChime(JOINED, prefs.volume)); // hear the new level
  return (notes) => { if (prefs.on) playChime(notes, prefs.volume); };
}

// ---------------------------------------------------------------- host
function hostMode(key) {
  $('host').hidden = false;
  const TITLE = document.title;
  // The tab says how the live is doing, for a host who keeps it in the background.
  let chatUnread = 0; // the chat card's unread count, for the tab title (live-chat spec 6)
  const drawTitle = () => { document.title = titleWith(document.hidden ? chatUnread : 0, `${$('badge').textContent} · ${$('host-count').textContent} watching — ${TITLE}`); };
  drawTitle();
  const BITRATE_HELP = $('bitrate-help').textContent; // index.html's note, put back after a warning
  const KEYFRAME_HELP = $('adv-keyframe-help').textContent;
  $('link').value = ''; // the App's `reach` (reach.json) fills it: the network listener's, not this one's
  const previewVideo = $('preview');
  const previewStream = new MediaStream();
  previewVideo.srcObject = previewStream;
  const playPreview = () => previewVideo.play().catch(() => {});
  // The host can turn the preview off (it costs a viewer's download and a decode); this browser
  // remembers it.
  const PREVIEW_KEY = 'preview';
  let previewOn = true;
  try { previewOn = localStorage.getItem(PREVIEW_KEY) !== 'off'; } catch {}
  let previewAway = false;
  let awayTimer = null;
  const LOWER_HELP = $('lower-bitrate-help').textContent;
  const REPLAY_HELP = $('replay-help').textContent;
  const fields = ['source', 'encode-on', 'codec', 'resolution', 'fps', 'bitrate', 'lower-bitrate', 'mic-out', 'mic-device', 'adv-preset', 'adv-tune', 'adv-multipass', 'adv-keyframe', 'adv-aq', 'transmit', 'replay', 'replay-minutes'];
  let ctl = null;
  let hotkey = DEFAULT_HOTKEY; // the combination on the form
  let hotkeyCapture = false; // the next combination pressed on its button replaces it
  let rendered = null; // what populate() last drew; the same config and lists are not redrawn
  let skipped = false; // populate() left a focused field alone; redraw when focus leaves
  let soundApp = null; // appSound() as populate() last drew it; null while the Exclusions apply
  let previewToken = null;
  let preview = null;
  let previewConnecting = false;
  let previewAttempt = null; // closePreview ends the connectWhep in flight (see `attempt` in the viewer)
  let previewEpoch = 0;
  let previewTimer = null;
  let previewFailures = 0;
  let thumbShown = null; // the host.thumb whose image #thumb holds
  // The app's state and lists, the form's config and the room, the control socket, which controls are
  // on and the state line (host-model.js); kept across reconnections.
  const host = createHostModel();
  // A reload (F5) of this tab keeps what host.saved() says until the live ends (Rafael 2026-11-19).
  // The path names one live: another live in this tab starts fresh.
  const KEPT_KEY = `host:${id}`;
  let kept = null; // the JSON last written, so an unchanged model writes nothing
  try { host.restore(JSON.parse(sessionStorage.getItem(KEPT_KEY))); } catch {}
  function keep() {
    const now = JSON.stringify(host.saved());
    if (host.ended || now === kept) return;
    kept = now;
    try { sessionStorage.setItem(KEPT_KEY, now); } catch {}
  }
  const chime = setupChime();

  // The chat card (live-chat spec 6): seen while expanded, at least half on screen and in a visible
  // tab. A viewer's message the host didn't see rings the chime's chat note, the one cue that
  // reaches a host in another window, at most once per CHAT_TONE_GAP_MS: a burst rings once.
  let chatInView = false;
  let chatToneAt = -Infinity;
  const chat = chatPanel($('host-chat-body'), {
    send: (m) => ctl?.send(m), badge: $('host-chat-unread'),
    onUnread: (n) => { chatUnread = n; drawTitle(); },
    onArrive: (m, seen) => {
      if (m.host || seen || Date.now() - chatToneAt < CHAT_TONE_GAP_MS) return;
      chatToneAt = Date.now();
      chime(CHAT_NOTE);
    },
  });
  let chatOpen = true;
  const seeChat = () => chat.seen(chatOpen && chatInView && !document.hidden);
  foldCard($('host-chat-toggle'), $('host-chat-body'), 'host-chat', { onChange: (open) => { chatOpen = open; seeChat(); } });
  new IntersectionObserver((entries) => { chatInView = entries.at(-1).intersectionRatio >= 0.5; seeChat(); }, { threshold: [0, 0.5] }).observe($('host-chat'));
  const onVisible = () => { seeChat(); drawTitle(); watchAway(); };
  document.addEventListener('visibilitychange', onVisible);
  window.addEventListener('focus', watchAway);
  window.addEventListener('blur', watchAway);
  // The Replay settings fold (issue #87); Save replay is on the Start row, never folded.
  const replayFold = foldCard($('replay-toggle'), $('replay-body'), 'host-replay');
  let replayAlert = false; // both off or the hotkey refused: the folded settings open once, not remembered
  // Video and Audio fold too, open until folded (issue #91). Each fold is the host's own: opening one
  // never folds another (the owner, 2026-11-15; they used to fold each other like an accordion).
  const videoFold = foldCard($('video-toggle'), $('video-body'), 'host-video');
  const audioFold = foldCard($('audio-toggle'), $('audio-body'), 'host-audio');
  // Advanced encoder settings: opens by itself with non-default values until the host opens or folds it.
  const advancedFold = foldDetails($('advanced'), 'host-advanced');
  // The Video and Audio headings' status texts, shown while a group is folded.
  function drawGroupStatus() {
    videoFold.status(videoStatus(host.config, host.inventory));
    audioFold.status(audioStatus(host.config));
  }

  let drawn = null; // the warning lines last drawn: #warnings is aria-live, unchanged lines aren't redrawn

  // Option text of the Codec select, with how many viewers can't decode it (the names are in the warnings).
  function codecOption(codec) {
    if (codec !== 'auto') return codecLabel(CODEC_NAMES[codec], host.advice, codec);
    return codecLabel('Auto', host.advice, host.autoCodec());
  }
  // Option text only: the selection is untouched, so a focused select is updated too. An option's codec
  // isn't always its value (host.codecOptions).
  function annotateCodecs() {
    for (const o of $('codec').options) {
      const text = codecOption(o.dataset.codec);
      if (o.text !== text) o.text = text;
    }
  }

  function populate() {
    const { inventory, config } = host;
    if (!inventory) return;
    updateStart();
    drawGroupStatus();
    drawAdvancedNote();
    drawLowerBitrate();
    const drawing = JSON.stringify([config, inventory]);
    if (drawing === rendered) return;
    rendered = drawing;
    skipped = false;
    // Never overwrite what the host is editing right now.
    const focused = document.activeElement;
    const free = (el) => {
      const busy = !!focused && focused !== document.body && el.contains(focused);
      if (busy) skipped = true;
      return !busy;
    };

    const source = $('source');
    if (free(source)) {
      source.replaceChildren();
      const available = sourceAvailable(config.source, inventory);
      if (!available) {
        const missing = new Option(config.source.type === 'window' ? 'Window closed: pick a source' : 'Screen not found: pick a source', '', true, true);
        missing.disabled = true;
        source.append(missing);
      }
      for (const m of inventory.monitors) source.append(new Option(`Monitor ${m.index + 1}: ${m.name} (${m.width}×${m.height})`, `monitor:${m.index}`));
      for (const j of inventory.windows) source.append(new Option(`${j.exe} — ${j.title}`, `window:${j.id}`));
      source.value = available ? sourceValue(config.source) : '';
    }

    const encodeOn = encodeOnView(inventory, config);
    $('encode-on-field').hidden = encodeOn.hidden; // #encode-on-field[hidden] in style.css makes it stick
    if (encodeOn.why || free($('encode-on'))) $('encode-on').value = encodeOn.value; // locked: nobody is editing it, focused or not
    $('encode-on').disabled = !!encodeOn.why;
    $('encode-on-why').textContent = encodeOn.why;
    $('encode-on-why').hidden = encodeOn.hidden || !encodeOn.why;
    $('encode-on-help').classList.toggle('static', !host.onCpu); // the CPU's limits stay a line while it is in use
    const codec = $('codec');
    if (free(codec)) {
      codec.replaceChildren(...host.codecOptions().map((o) => {
        const option = new Option(codecOption(o.codec), o.value);
        option.dataset.codec = o.codec;
        return option;
      }));
      codec.value = config.codec;
    }

    if (free($('resolution'))) $('resolution').value = String(config.resolution);
    if (free($('fps'))) $('fps').value = String(config.fps);
    if (free($('bitrate'))) $('bitrate').value = bitrateField(config.bitrateKbps);
    if (free($('lower-bitrate'))) $('lower-bitrate').checked = config.lowerBitrate !== false;
    if (free($('mic-out'))) $('mic-out').checked = !config.microphone; // checked: the mic stays out, like an app
    $('mic-out').disabled = !inventory.microphone;
    // Which microphone (spec 2026-10-13-microphone-choice 5; the rules are form.js's).
    const micDevice = $('mic-device');
    const mic = micDeviceView(inventory, config);
    $('mic-device-field').hidden = mic.hidden; // the label wraps the select, so hiding the label hides both; #mic-device-field[hidden] in style.css makes it stick
    if (free(micDevice)) {
      micDevice.replaceChildren(...mic.options.map((o) => new Option(o.label, o.value)));
      micDevice.value = mic.value;
    }
    const adv = advancedFields(config.advanced);
    for (const [id, key] of [['adv-preset', 'preset'], ['adv-tune', 'tune'], ['adv-multipass', 'multipass'], ['adv-keyframe', 'keyframeSec']]) {
      if (free($(id))) $(id).value = adv[key];
    }
    if (free($('adv-aq'))) $('adv-aq').checked = adv.spatialAq;
    if (config.advanced) advancedFold.suggest(true); // non-default values: show them, unless the host folded them
    if (free($('transmit'))) $('transmit').checked = config.transmit !== false;
    if (free($('replay'))) $('replay').checked = config.replay === true;
    if (free($('replay-minutes'))) $('replay-minutes').value = String(config.replayMinutes ?? DEFAULT_REPLAY_MINUTES);
    if (free($('replay-hotkey'))) hotkey = config.replayHotkey ?? DEFAULT_HOTKEY;
    drawReplay();

    const list = $('app-list');
    $('no-exclusion').hidden = inventory.processLoopback;
    // A window Source airs only its app: the list stays, disabled, and keeps what was saved.
    soundApp = appSound(config.source, inventory, soundApp);
    $('app-sound').textContent = soundApp?.line ?? '';
    $('app-sound').hidden = !soundApp;
    list.classList.toggle('off', !!soundApp);
    if (free(list)) {
      list.replaceChildren();
      if (inventory.processLoopback) {
        for (const a of exclusionRows(inventory.apps, config.exclusions)) {
          const checkbox = document.createElement('input');
          checkbox.type = 'checkbox';
          checkbox.checked = a.checked;
          checkbox.disabled = !!soundApp;
          checkbox.dataset.exe = a.exe;
          checkbox.addEventListener('change', changed);
          const exe = Object.assign(document.createElement('span'), { className: 'exe', textContent: a.running ? a.exe : `${a.exe}, not running` });
          const label = document.createElement('label');
          label.className = 'check';
          label.title = exe.textContent; // the id may be cut with an ellipsis
          label.append(checkbox, `${a.name} `, exe);
          list.append(label);
        }
      }
    }
  }

  function readForm() {
    const { inventory, config } = host;
    return formConfig({
      source: $('source').value,
      encodeOn: encodeOnField(inventory, $('encode-on').value),
      codec: $('codec').value,
      resolution: $('resolution').value,
      fps: $('fps').value,
      bitrate: $('bitrate').value,
      lowerBitrate: $('lower-bitrate').checked,
      replay: inventory?.replay === true && $('replay').checked,
      transmit: inventory?.replay !== true || $('transmit').checked,
      replayMinutes: $('replay-minutes').value,
      replayHotkey: hotkey,
      microphone: !$('mic-out').checked,
      microphoneDevice: micDeviceField(inventory, $('mic-device').value),
      advanced: { preset: $('adv-preset').value, tune: $('adv-tune').value, spatialAq: $('adv-aq').checked, multipass: $('adv-multipass').value, keyframeSec: $('adv-keyframe').value },
      exclusions: listedExclusions(inventory, soundApp, [...$('app-list').querySelectorAll('input:checked')].map((c) => c.dataset.exe)),
    }, config);
  }

  function changed(e) {
    if (!host.config) return;
    const r = host.edit(readForm(), e?.target?.id === 'bitrate');
    if (r.refused === 'keyframe') {
      $('adv-keyframe').value = advancedFields(host.config.advanced).keyframeSec;
      $('adv-keyframe-help').textContent = r.note;
      $('adv-keyframe-help').classList.add('warn');
      $('adv-keyframe-help').classList.remove('static');
      return;
    }
    if ($('adv-keyframe-help').classList.contains('warn')) {
      $('adv-keyframe-help').textContent = KEYFRAME_HELP;
      $('adv-keyframe-help').classList.remove('warn');
      $('adv-keyframe-help').classList.add('static');
    }
    if (r.refused === 'bitrate') {
      $('bitrate').value = bitrateField(host.config.bitrateKbps);
      $('bitrate-help').textContent = r.note;
      $('bitrate-help').classList.add('warn');
      $('bitrate-help').classList.remove('static');
      return;
    }
    if ($('bitrate-help').classList.contains('warn')) {
      $('bitrate-help').textContent = BITRATE_HELP;
      $('bitrate-help').classList.remove('warn');
      $('bitrate-help').classList.add('static');
    }
    $('bitrate').value = bitrateField(r.configure.bitrateKbps);
    ctl.send({ type: 'configure', config: r.configure });
    populate();
    drawWarnings();
    drawThumb();
  }
  // What a refused config leaves: the form drawn again from the config, whatever it last drew.
  function populateAgain() {
    rendered = null;
    populate();
  }
  function drawEncoderNotes() {
    drawAdvancedNote();
    drawLowerBitrate();
  }
  function drawCount() {
    $('host-count').textContent = host.watching;
    drawTitle();
    $('ingest').textContent = host.ingest;
  }

  const REPLAY_ONLY_HELP = 'Replay only: nothing leaves this PC, and Viewers see the Live hasn\'t started. Turning on Transmit restarts the stream.';
  // Only an app that can (not older apps); the estimate follows the Ceiling on the field.
  function drawReplay() {
    const { inventory, config, state } = host;
    $('replay-group').hidden = $('replay-save').hidden = $('replay-result').hidden = inventory?.replay !== true;
    replayFold.status(replayStatus(config));
    if (config) $('replay-estimate').textContent = `Up to about ${replayEstimate(config.bitrateKbps, Number($('replay-minutes').value))} of memory at this bitrate.`;
    $('replay-minutes').disabled = !$('replay').checked;
    const can = host.controls();
    $('replay-save').disabled = !can.saveReplay;
    $('transmit').disabled = !can.transmit;
    $('replay').disabled = !can.replay;
    const off = bothOff(config);
    $('replay-help').textContent = off ? BOTH_OFF : config?.transmit === false ? REPLAY_ONLY_HELP : REPLAY_HELP;
    $('replay-help').classList.toggle('warn', off);
    // Static unless it says why Start is blocked; its text is also the boxes' title (desktop hides the line).
    $('replay-help').classList.toggle('static', !off);
    $('transmit-field').title = $('replay-field').title = $('replay-help').textContent;
    $('clips-choose').disabled = !can.clipsFolder;
    const label = hotkeyLabel(hotkey);
    $('replay-hotkey').textContent = hotkeyCapture ? 'Press a combination…' : label;
    $('replay-hotkey').disabled = !$('replay').checked;
    const taken = state?.hotkeyTaken === true && !hotkeyCapture;
    $('replay-hotkey-help').textContent = hotkeyCapture ? 'With Ctrl, Alt or the system key, plus a letter, digit or F1 to F12. Esc cancels.'
      : taken ? `${label} isn't available: another app may hold it. Save replay still works; choose another combination.` : '';
    $('replay-hotkey-help').classList.toggle('warn', taken);
    // A warning never folds (#83, decision 10): it opens the settings the first time it shows.
    const alert = inventory?.replay === true && (off || taken);
    if (alert && !replayAlert && !replayFold.open) replayFold.set(true, false);
    replayAlert = alert;
  }

  // Only NVIDIA encoders take the section's first four options; the encoder on air, or the one Auto picks.
  function drawAdvancedNote() {
    const encoder = host.encoder()?.encoder ?? '';
    // The other encoders use the keyframe interval only: the note says so.
    $('advanced-note').hidden = encoder.endsWith('_nvenc');
  }

  function drawLowerBitrate() {
    const why = lowerBitrateBlock(host.config, host.encoder());
    $('lower-bitrate').disabled = !!why;
    $('lower-bitrate-help').textContent = why || LOWER_HELP;
    $('lower-bitrate-help').classList.toggle('static', !why); // why it is off stays a line
  }

  // The Start row: Start (Resume once the Stream has run), Pause and End stream, as host.controls() says.
  function updateStart() {
    const { inventory, config } = host;
    const blocker = startBlocker(config, inventory);
    // Before the lists arrive, the state line already explains; both off is said beside its boxes.
    const why = inventory && !bothOff(config) ? blocker : null;
    $('source-help').textContent = why ?? '';
    $('source-help').hidden = !why;
    const can = host.controls();
    $('start').disabled = !can.start;
    $('start').querySelector('span').textContent = host.startLabel();
    $('stop').disabled = !can.stop;
    // An app from before `quit` ignores it: only an app that announces it gets the button.
    $('quit').hidden = inventory?.quit !== true;
    $('quit').disabled = !can.quit;
  }

  function drawWarnings() {
    const lines = host.warningLines();
    const shown = JSON.stringify(lines);
    if (shown === drawn) return;
    drawn = shown;
    $('warnings').replaceChildren(...lines.map((parts) => {
      const li = document.createElement('li');
      li.innerHTML = '<svg class="icon" aria-hidden="true"><use href="#i-alert"/></svg>';
      const span = document.createElement('span');
      // Names come from viewers: text only, each in its own chip, isolated (dir=auto) so a
      // right-to-left name can't reorder the commas and the page's words around it.
      span.append(...parts.map((p) => (typeof p === 'string' ? p : Object.assign(document.createElement('span'), { className: 'name', dir: 'auto', textContent: p.name }))));
      li.append(span);
      return li;
    }));
  }

  // Encoder line (spec 2026-10-07-host-stats-presence 3.5): hidden when the last sample is stale.
  // Each part in its own span; data-level colors it (style.css) and the text says the same.
  function drawParts(el, parts) {
    el.hidden = !parts;
    el.replaceChildren(...(parts ?? []).flatMap((p, i) => {
      const span = Object.assign(document.createElement('span'), { textContent: p.text });
      if (p.level) span.dataset.level = p.level;
      return [...(i ? [' · '] : []), ...(p.lead ? [p.lead] : []), span, ...(p.tail ? [p.tail] : [])];
    }));
  }
  function drawStats() {
    const { live, state } = host;
    drawParts($('host-stats'), statsParts(host.stats, live, Date.now(), state?.config?.fps, state?.config?.bitrateKbps, host.watching));
    const line = upstreamLine(host.upstream, live);
    $('host-upstream').hidden = !line;
    $('host-upstream').textContent = line ?? '';
  }

  // The still before the live: the form's source only, fresh, while stopped or errored.
  function drawThumb() {
    const view = host.ended || !previewOn ? null : thumbView(host.thumb, host.state, host.config?.source, Date.now());
    if (view?.jpeg && thumbShown !== host.thumb) {
      $('thumb').src = `data:image/jpeg;base64,${view.jpeg}`;
      thumbShown = host.thumb;
    }
    $('thumb').hidden = !view?.jpeg;
    $('thumb-note').hidden = !view?.minimized;
  }

  const hhmm = (at) => new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
  const facts = () => ({ now: Date.now() });
  // What the model says after a message or a tick: the Chime, the news line (the log itself is rebuilt,
  // not announced), the cards to draw again.
  function apply(r) {
    if (r.chime) chime(r.chime === 'joined' ? JOINED : LEFT);
    if (r.news) $('room-news').textContent = r.news;
    keep();
    for (const card of r.draw) ({ room: drawRoom, bans: drawBans, form: populate, formAgain: populateAgain, start: updateStart, encoder: drawEncoderNotes, status: drawStatus, replay: drawReplay, replayResult: drawReplayResult, previewToggle: drawPreviewToggle, groups: drawGroupStatus, ended: endHost, preview: updatePreview, stats: drawStats, thumb: drawThumb, warnings: drawWarnings, count: drawCount, codecs: annotateCodecs })[card]();
  }
  // Every second too, so a room change nobody followed up still lands once it lasted the grace.
  const ticker = setInterval(() => {
    drawStats();
    drawThumb();
    apply(host.tick(facts()));
  }, 1000);

  // The log's color per action (style.css .room-log [data-kind]).
  const LOG_KINDS = { 'started watching': 'watching', 'opened the page': 'page', 'stopped watching': 'stopped', left: 'left', 'was kicked': 'left', 'was banned': 'left' };
  // Names are viewer text: textContent only, each in its own chip, isolated with dir=auto.
  const chip = (name) => Object.assign(document.createElement('span'), { className: 'name', dir: 'auto', textContent: name });
  // Kick, Ban and Unban (kick-ban spec 5.2): labelled with the name, and off while the control socket
  // is down, so a click never vanishes silently.
  function small(label, name, onclick, extra = '') {
    const b = Object.assign(document.createElement('button'), { type: 'button', className: `ghost${extra}`, textContent: label, onclick, disabled: !host.controls().rowActions });
    b.setAttribute('aria-label', `${label} ${name}`);
    return b;
  }
  function actions(...buttons) {
    const span = Object.assign(document.createElement('span'), { className: 'row-actions' });
    span.append(...buttons);
    return span;
  }
  function drawReplayResult() {
    $('replay-result').textContent = host.replay?.message ?? '';
    $('replay-result').classList.toggle('warn', host.replay?.ok === false);
  }
  function drawBans() {
    const { bans } = host;
    $('room-banned').hidden = bans.length === 0;
    $('room-banned').querySelector('ul').replaceChildren(...bans.map((b) => {
      const li = document.createElement('li');
      li.append(chip(b.name));
      li.append(Object.assign(document.createElement('time'), { textContent: hhmm(b.at) }));
      li.append(actions(small('Unban', b.name, () => ctl.send({ type: 'unban', id: b.id }))));
      return li;
    }));
  }
  function drawRoom() {
    const list = host.room ?? [];
    $('room-empty').hidden = list.length > 0;
    const groups = roomGroups(list);
    for (const [group, names] of [['room-watching', groups.watching], ['room-connecting', groups.connecting], ['room-unreachable', groups.unreachable]]) {
      $(group).hidden = names.length === 0;
      $(group).querySelector('ul').replaceChildren(...names.map((v) => {
        const li = document.createElement('li');
        li.append(chip(v.name));
        const note = freezeNote(v, host.upstream);
        if (note) li.append(' ', Object.assign(document.createElement('span'), { className: 'freeze', textContent: note }));
        // The click only sends: the line comes with `kicked`, so a kick live-control didn't do (the tab
        // already left, a double click, a message lost with the socket) logs nothing.
        li.append(actions(small('Kick', v.name, () => ctl.send({ type: 'kick', id: v.id, ban: false })), small('Ban', v.name, () => {
          if (confirm(`Ban ${v.name} from this live? Anyone on the same internet connection is blocked too, and changing network or browser gets past it.`)) ctl.send({ type: 'kick', id: v.id, ban: true });
        }, ' danger')));
        return li;
      }));
    }
    $('room-log').replaceChildren(...host.log.map((l) => {
      const li = document.createElement('li');
      li.dataset.kind = LOG_KINDS[l.action];
      li.append(Object.assign(document.createElement('time'), { textContent: hhmm(l.at) }), chip(l.name), ' ',
        Object.assign(document.createElement('span'), { className: 'action', textContent: l.action }));
      return li;
    }));
  }

  function setBadge(badgeState, text) {
    $('badge').dataset.state = badgeState;
    $('badge').textContent = text;
    drawTitle();
  }

  // The state line and the badge, as host.status() says.
  function drawStatus() {
    const s = host.status();
    if (!s) return;
    $('host-state').textContent = s.text;
    drawErrorLog(s.log);
    setBadge(s.badge, s.label);
  }

  // Folded by default; a new log keeps the fold the host chose, none hides it.
  function drawErrorLog(log) {
    $('host-error').hidden = !log;
    if ($('host-error-log').textContent !== (log ?? '')) $('host-error-log').textContent = log ?? '';
  }

  function closePreview() {
    previewEpoch++;
    previewAttempt?.abort();
    clearTimeout(previewTimer);
    previewTimer = null;
    preview?.close();
    preview = null;
  }
  // A video keeps its last frame and the settings no longer reach anything: both go (the model's end
  // also draws the stats and the preview).
  function endHost() {
    try { sessionStorage.removeItem(KEPT_KEY); } catch {}
    clearInterval(ticker);
    drawPreviewToggle();
    $('config').hidden = $('live-controls').hidden = true;
    drawStatus();
  }
  function drawPreviewToggle() {
    // Replay only has no Stream to show: no stage either, so nothing looks like being on air.
    const ended = host.ended || host.state?.state === 'replay';
    previewVideo.parentElement.hidden = ended;
    // Off, the stage stays black: a closed connection would leave the last frame up.
    const source = previewOn && !previewAway ? previewStream : null;
    if (previewVideo.srcObject !== source) previewVideo.srcObject = source;
    // Paused is said only on air: before Start the stage has the Thumbnail, which this would cover.
    $('preview-off').hidden = (previewOn && !(previewAway && host.state?.state === 'streaming')) || ended;
    $('preview-off').querySelector('span').textContent = previewOn ? 'Preview paused. Click the page to resume.' : 'Preview hidden';
    const button = $('preview-toggle');
    button.hidden = ended;
    button.querySelector('use').setAttribute('href', previewOn ? '#i-eye-off' : '#i-eye');
    button.querySelector('span').textContent = previewOn ? 'Hide preview' : 'Show preview';
  }
  function watchAway() {
    clearTimeout(awayTimer);
    const wait = previewAwayMs(document.hidden, document.hasFocus());
    if (wait !== null) {
      if (!previewAway) awayTimer = setTimeout(() => { previewAway = true; drawPreviewToggle(); updatePreview(); }, wait);
      return;
    }
    if (!previewAway) return;
    previewAway = false;
    drawPreviewToggle();
    updatePreview();
  }
  drawPreviewToggle();
  watchAway();
  $('preview-toggle').addEventListener('click', () => {
    previewOn = !previewOn;
    try { localStorage.setItem(PREVIEW_KEY, previewOn ? 'on' : 'off'); } catch {}
    drawPreviewToggle();
    drawThumb();
    updatePreview();
  });
  function retryPreview() {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(() => { previewTimer = null; updatePreview(); }, retryDelay(previewFailures++));
  }
  async function updatePreview() {
    const { state, ended } = host;
    // A preview already up outlives the app's socket, as a viewer does (spec 3.3).
    const live = !ended && state?.state === 'streaming' && (state.connected || !!preview);
    if (!live || !previewOn || previewAway) return closePreview();
    if (preview || previewConnecting || !previewToken) return;
    clearTimeout(previewTimer);
    previewTimer = null;
    previewConnecting = true;
    const mine = previewEpoch;
    let current = null;
    previewAttempt = new AbortController();
    try {
      current = await connectWhep(httpPost(`${whepPath(id)}?preview=${encodeURIComponent(previewToken)}`), previewStream, playPreview, ICE_SERVERS, previewAttempt);
    } catch {}
    previewAttempt = null;
    previewConnecting = false;
    if (mine !== previewEpoch) { // stopped or restarted meanwhile
      current?.close();
      updatePreview();
      return;
    }
    if (!current) return retryPreview(); // the path may not be ready yet
    preview = current;
    current.pc.addEventListener('connectionstatechange', () => {
      if (preview !== current) return;
      if (current.pc.connectionState === 'connected') { previewFailures = 0; playPreview(); }
      if (current.pc.connectionState === 'failed') { closePreview(); retryPreview(); }
    });
  }

  // Enter in Bitrate, the form's only text-like field, would submit it and reload the page.
  $('config').addEventListener('submit', (e) => e.preventDefault());
  for (const el of fields) $(el).addEventListener('change', changed);
  $('adv-reset').addEventListener('click', () => {
    const d = advancedFields(undefined);
    $('adv-preset').value = d.preset; $('adv-tune').value = d.tune; $('adv-multipass').value = d.multipass;
    $('adv-keyframe').value = d.keyframeSec; $('adv-aq').checked = d.spatialAq;
    changed();
  });
  // A redraw skipped while the host was editing happens once focus leaves the form field.
  $('config').addEventListener('focusout', () => setTimeout(() => {
    if (skipped) { rendered = null; populate(); }
  }));
  $('start').addEventListener('click', () => {
    if (!host.controls().start) return updateStart();
    ctl.send({ type: 'configure', config: host.config });
    ctl.send({ type: 'start' });
  });
  $('stop').addEventListener('click', () => ctl.send({ type: 'stop' }));
  $('replay-save').addEventListener('click', () => ctl.send({ type: 'save_replay' }));
  $('clips-choose').addEventListener('click', () => ctl.send({ type: 'choose_clips_folder' }));
  const captureHotkey = (on) => { hotkeyCapture = on; drawReplay(); };
  $('replay-hotkey').addEventListener('click', () => captureHotkey(!hotkeyCapture));
  $('replay-hotkey').addEventListener('blur', () => captureHotkey(false));
  $('replay-hotkey').addEventListener('keydown', (e) => {
    if (!hotkeyCapture) return;
    e.preventDefault();
    if (e.key === 'Escape') return captureHotkey(false);
    const combo = hotkeyFromEvent(e);
    if (!combo) return;
    hotkey = combo;
    captureHotkey(false);
    changed(e);
  });
  // Ending the stream closes the app and cannot be undone from here: a modal asks first. Esc, Cancel
  // and a click on the backdrop close it without sending; the focus starts on Cancel.
  const quitDialog = $('quit-dialog');
  $('quit').addEventListener('click', () => {
    quitDialog.returnValue = ''; // it keeps the last one between openings
    quitDialog.showModal();
  });
  quitDialog.addEventListener('click', (e) => { if (e.target === quitDialog) quitDialog.close(); });
  quitDialog.addEventListener('close', () => {
    if (quitDialog.returnValue === 'quit' && host.controls().quit) ctl.send({ type: 'quit' });
  });
  $('refresh').addEventListener('click', () => ctl.send({ type: 'refresh_inventory' }));
  // Windows and apps come and go while the host picks; a hidden tab doesn't need the lists.
  setInterval(() => { if (!document.hidden) ctl.send({ type: 'refresh_inventory' }); }, 2000);
  // A hidden tab doesn't keep the app capturing thumbnails (spec 2026-10-09-host-thumbnail 3).
  document.addEventListener('visibilitychange', () => ctl.send({ type: 'visible', visible: !document.hidden }));
  $('copy').addEventListener('click', async () => {
    if (!$('link').value) return; // no link while the checks run
    try { await navigator.clipboard.writeText($('link').value); } catch { $('link').select(); return; }
    const button = $('copy');
    button.classList.add('done');
    button.querySelector('use').setAttribute('href', '#i-check');
    button.querySelector('span').textContent = 'Copied';
    clearTimeout(button.timer);
    button.timer = setTimeout(() => {
      button.classList.remove('done');
      button.querySelector('use').setAttribute('href', '#i-copy');
      button.querySelector('span').textContent = 'Copy';
    }, 2000);
  });

  // What a reload kept, before the socket's first messages.
  drawRoom();
  drawReplayResult();
  ctl = control({ role: 'host', secret: key }, (m) => {
    const held = host.receive(m, facts()); // hello_ok, state, inventory, rejected, count, viewers, bans, kicked, stats, thumbnail, ended, replay_result
    if (held) apply(held);
    if (m.type === 'hello_ok') {
      chat.online(true);
      if (document.hidden) ctl.send({ type: 'visible', visible: false }); // the server starts every host as visible
    } else if (m.type === 'reach') { // who can watch (reach.json) and the link field, its only source: none while the checks run
      const lines = reachLines(m);
      $('link').value = lines.link;
      $('reach').textContent = lines.text;
      $('reach-step').textContent = lines.step;
    }
    else if (m.type === 'preview') previewToken = m.token;
    else if (m.type === 'chat_history') {
      chat.history(m.messages);
    } else if (m.type === 'chat') {
      chat.add(m);
    } else if (m.type === 'ended' && host.closesTab) {
      // The app closed: this tab has nothing left to do. Only a tab with one history entry may close
      // itself (the app's); elsewhere the ended line stays.
      window.close();
    }
  }, (code) => {
    const again = hostClosed(code);
    chat.online(false, !again); // ended, invalid link, or the key refused (viewer mode): closed for good
    return again;
  });

  // Whether the page reconnects after this close (the control socket's close callback).
  function hostClosed(code) {
    if (code === 4401 || code === 4400) { // wrong, old or malformed key: become viewer
      forgetKey();
      try { sessionStorage.removeItem(KEPT_KEY); } catch {}
      clearInterval(ticker);
      closePreview();
      $('host').hidden = true;
      clearTimeout(awayTimer);
      document.removeEventListener('visibilitychange', onVisible); // or a hide at the gate would write the host's title
      window.removeEventListener('focus', watchAway);
      window.removeEventListener('blur', watchAway);
      document.title = TITLE;
      viewerMode();
      return false;
    }
    // The buttons that send turn off (also after `ended`, which arrives with the socket still open).
    const r = host.closed(code);
    apply(r);
    return r.reconnect;
  }
}

// ---------------------------------------------------------------- init
if (oldLink || !validId(id)) {
  document.querySelector('main').replaceChildren(Object.assign(document.createElement('p'), { textContent: oldLink ? VIEWER_FINAL[punched.VERSION_CODE] : 'Invalid link.' }));
} else if (punched) {
  viewerMode(); // the Rendezvous page has no Host page
} else {
  const key = readKey();
  if (key) hostMode(key);
  else viewerMode();
}
