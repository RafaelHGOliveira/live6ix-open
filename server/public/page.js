import { sourceValue, sourceAvailable, exclusionRows, appSound, listedExclusions, formConfig, bitrateField, startBlocker, advancedFields, replayEstimate, bothOff, lowerBitrateBlock, BOTH_OFF, DEFAULT_HOTKEY, DEFAULT_REPLAY_MINUTES, hotkeyFromEvent, hotkeyLabel, micDeviceView, micDeviceField } from './form.js';
import { codecLabel } from './advice.js';
import { CODECS, CODEC_NAMES, inventoryCodecs } from './codecs.js';
import { MAX_NAME, clientLabel, viewerName, blankName } from './names.js';
import { gateView } from './gate.js';
import { initialDeclaration, nextDeclaration, declaredCapabilities, codecFailure, undecodableText, connectFailureText } from './declared.js';
import { statsParts, serverParts, freezeNote, upstreamLine } from './stats.js';
import { PLAYBACK_EVERY_MS, QUALITY_EVERY_MS, readStats, readQuality, qualityView, playbackReport, tooSlow } from './playback.js';
import { thumbView } from './thumbnail.js';
import { NO_DIRECT, whepPath, iceServers, keepsWhep, directNote } from './transport.js';
import { announceLine, rememberedMode, ANNOUNCE_KEY, linkLine, callLine } from './announce-line.js';
import { NONE, pinch, pan } from './zoom.js';
import { titleWith, CHAT_TONE_GAP_MS, nameColor } from './chat.js';
import { chatPanel } from './chat-panel.js';
import { tabRow, nextLive, chatSeen, chatState, SIDE, COLS, sideLayout, clampSplit, splitAt, SPLIT_MIN, SPLIT_MAX } from './lives.js';
import { partyView, partyStatus, partyUnfolds } from './party.js';
import { createHostModel, gameSuggestion, replayStatus, discordStatus, botInviteShown, discordFoldMove, announceFailed, videoStatus, audioStatus } from './host-model.js';
import { REASONS } from './ended.js';
import { endScreen } from './end-screen.js';
import { foldCard, foldDetails } from './fold.js';

const $ = (id) => document.getElementById(id);
const id = location.pathname.slice(1);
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
// returns false when the close is final. close() stops reconnecting and closes the socket without
// asking onClose (a viewer leaving one live for another).
function control(hello, onMessage, onClose, session = id) {
  const protocol = location.protocol === 'https:' ? 'wss' : 'ws';
  let ws = null;
  let failures = 0;
  let stopped = false;
  let retryTimer = null;
  function open() {
    retryTimer = null;
    const mine = new WebSocket(`${protocol}://${location.host}/api/ws/${session}`);
    ws = mine;
    mine.addEventListener('open', () => mine.send(JSON.stringify({ type: 'hello', ...hello })));
    mine.addEventListener('message', (e) => {
      if (stopped) return;
      const m = JSON.parse(e.data);
      if (m.type === 'hello_ok') failures = 0;
      onMessage(m);
    });
    mine.addEventListener('close', (e) => {
      if (stopped) return;
      if (onClose(e.code)) retryTimer = setTimeout(open, retryDelay(failures++));
    });
  }
  open();
  return {
    send: (m) => { if (ws?.readyState === 1) ws.send(JSON.stringify(m)); },
    isOpen: () => ws?.readyState === 1,
    close() {
      stopped = true;
      clearTimeout(retryTimer);
      ws?.close();
    },
  };
}

// WHEP without trickle: waits to gather candidates and sends the whole offer. Tracks go into the
// shared `stream`; close() takes out only this connection's tracks. The POST, reading the answer and
// applying it have WHEP_DEADLINE_MS together (the deadline aborts `controller`, the caller's fresh
// AbortController), and the caller's stop aborts it at once: a network that died silently would
// otherwise hold the fetch until TCP gives up (~20 s on Windows). Both end as an AbortError, which
// has no `status` and no `answer`: `unreachable`, not the codec.
const WHEP_DEADLINE_MS = 15000;
async function connectWhep(url, stream, onTrack, ice, controller) {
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
    const r = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/sdp' }, body: pc.localDescription.sdp, signal: controller.signal });
    if (!r.ok) {
      const error = new Error(`WHEP ${r.status}`);
      error.status = r.status;
      throw error;
    }
    session = r.headers.get('Location');
    addEventListener('pagehide', leave);
    const answer = await r.text();
    await pc.setRemoteDescription({ type: 'answer', sdp: answer }).catch((e) => { throw Object.assign(e, { answer: true }); });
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
  4429: 'Room full.',
};

// A random id kept in this browser (kick-ban spec 5.1): a ban catches it again after a reload, a new
// name or a Discord login. No storage: none (the ban then has the IP and Discord ID).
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

// The gate (viewer-name-gate spec 3): a typed name or a Discord login before the live. Nothing
// connects before it, so the host sees nobody until a name is chosen.
const NAME_KEY = 'viewer-name';
const ME_WAIT_MS = 2000;

function viewerMode() {
  $('gate').hidden = false;
  const field = $('gate-name');
  field.maxLength = MAX_NAME;
  try { field.value = localStorage.getItem(NAME_KEY) ?? ''; } catch {}
  const note = (text) => { $('gate-note').textContent = text; };
  if (new URLSearchParams(location.search).get('discord') === 'failed') {
    note('Discord login failed. Try again or type a name.');
    history.replaceState(null, '', location.pathname);
  }
  let view = null; // what the gate shows; null while /me is out
  let lateMe = null; // a /me that answered after the 2 s: it never swaps the form, but names the socket all the same
  function draw(next) {
    view = next;
    $('gate-loading').hidden = true;
    $('gate-guest').hidden = view.mode !== 'guest';
    $('gate-discord-part').hidden = !view.discord;
    $('gate-user').hidden = view.mode !== 'user';
    $('gate-username').textContent = view.username ?? '';
  }
  // A cookie names the viewer whatever is typed (spec 4.3): no form until /me answers or 2 s pass.
  // A late answer never swaps the form under someone typing.
  const late = setTimeout(() => draw(gateView(null)), ME_WAIT_MS);
  fetch('/api/discord/me', { cache: 'no-store' })
    .then((r) => (r.ok ? r.json() : null))
    .catch(() => null)
    .then((me) => {
      clearTimeout(late);
      if (!view) draw(gateView(me));
      else lateMe = me;
    });

  // Synchronous from the click or Enter: watchLive's video.play() runs inside the gesture (sound).
  let passed = false;
  function pass(name) {
    if (passed) return;
    passed = true;
    $('gate').hidden = true;
    watchLive(name);
  }
  field.addEventListener('input', () => field.setCustomValidity(''));
  $('gate-guest').addEventListener('submit', (e) => {
    e.preventDefault();
    if (blankName(field.value)) {
      field.setCustomValidity('Type your name to watch.');
      field.reportValidity(); // focuses the field and shows why
      return;
    }
    field.value = field.value.trim();
    try { localStorage.setItem(NAME_KEY, field.value); } catch {}
    // The server names the socket after a valid cookie whatever is typed: say that name when /me told us.
    pass(lateMe?.username || viewerName(field.value, clientLabel(navigator.userAgent)));
  });
  $('gate-watch-as').addEventListener('click', () => pass(view.username));
  // Disabled while the request is out: a second click would send a second nonce cookie over the first.
  $('gate-discord').addEventListener('click', async () => {
    const button = $('gate-discord');
    button.disabled = true;
    note('');
    let r = null;
    try {
      r = await fetch('/api/discord/viewer-login', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id }) });
    } catch {}
    if (r?.status !== 200) {
      button.disabled = false;
      return note('Discord login is unavailable right now.');
    }
    location.assign((await r.json()).url);
  });
  // Only a 204 cleared the HttpOnly cookie: a guest form over a live one would confirm a name the
  // server then replaces.
  $('gate-logout').addEventListener('click', async () => {
    note('');
    let r = null;
    try { r = await fetch('/api/discord/logout', { method: 'POST' }); } catch {}
    if (r?.status !== 204) return note('Could not log out. Try again.');
    draw(gateView({ login: view.discord }));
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

// The live itself, once the gate gave a name (viewer-name-gate spec 3.2), and the call's other
// lives as tabs (call-tabs spec 6): one view on the first stage, or every live of the call side by
// side, one stage each. The tab and the browser id are made here, once per page load: switching A to
// B to A counts one viewer in each room.
const LAYOUT_KEY = 'side-layout';
const SPLIT_KEY = 'side-split';
function watchLive(name) {
  $('viewer').hidden = false;
  const stages = $('stages');
  const home = stages.querySelector('.stage'); // the stage single mode always uses
  const template = home.cloneNode(true); // taken before any view touches it: the clones for side by side
  template.querySelectorAll('[id]').forEach((e) => e.removeAttribute('id'));
  template.querySelector('.chat-toasts')?.remove(); // one list of toasts, it follows the sound
  const toasts = $('chat-toasts');
  const decodable = decodableCodecs();
  const tab = crypto.randomUUID?.() ?? String(Math.random()).slice(2);
  const browser = browserMark();
  const row = $('lives');
  const entries = []; // the open views, oldest first: { session, stage, v, lives, count, socket, sounded, ac }
  let sound = null; // the entry with the sound: its list is the call's, its socket takes chat_send
  let side = false;
  let drawn = '';
  // chat_send goes through the view with the sound, or any open one when its socket is down.
  const chat = viewerChat((m) => (sound?.socket.open ? sound : entries.find((e) => e.socket.open))?.v.send(m), name);
  // Every message arrives once per socket: the list, the badge and the toasts see it once (spec 6.3).
  const seen = chatSeen();
  const sharedChat = {
    history(messages) { seen.reset(messages); chat.history(messages); },
    add(m) { if (seen.fresh(m)) chat.add(m); },
  };
  // The chat is online while any view's socket is, and over only when every one is (and one is left).
  function syncChat() {
    const s = chatState(entries.map((e) => e.socket));
    chat.online(s.online, s.final);
  }

  // Redrawn only when it changes: a list that repeats every few seconds must not take the focus.
  function drawRow() {
    const lives = sound?.lives;
    const tabs = lives ? tabRow(lives, side ? SIDE : sound.session) : [];
    const key = JSON.stringify(tabs);
    if (key === drawn) return;
    drawn = key;
    row.hidden = tabs.length === 0;
    row.replaceChildren(...tabs.map((t) => {
      const button = Object.assign(document.createElement('button'), { type: 'button', className: 'ghost', textContent: t.name, dir: 'auto' });
      if (t.open) button.setAttribute('aria-current', 'true');
      button.addEventListener('click', () => { if (!t.open) (t.id === SIDE ? goSide() : switchTo(t.id)); });
      return button;
    }));
  }

  // Side by side's arrangement: columns or rows (the viewer's pick, kept until they click it again;
  // else the window's shape), and with two lives a splitter between them (drag, arrows, Home/End; a
  // double click goes back to half).
  const arrange = $('arrange');
  const portrait = matchMedia('(orientation: portrait)');
  // The tab row's height, for the rows pair's height limit (it wraps on a narrow window).
  const bar = arrange.parentNode;
  new ResizeObserver(() => stages.style.setProperty('--bar', `${bar.offsetHeight}px`)).observe(bar);
  const splitter = Object.assign(document.createElement('div'), { className: 'splitter', tabIndex: 0 });
  splitter.setAttribute('role', 'separator');
  splitter.setAttribute('aria-label', 'Resize the lives');
  splitter.setAttribute('aria-valuemin', String(SPLIT_MIN * 100));
  splitter.setAttribute('aria-valuemax', String(SPLIT_MAX * 100));
  let layout = null; // the viewer's pick, null until they make one
  let split = 0.5;
  try {
    layout = localStorage.getItem(LAYOUT_KEY);
    split = clampSplit(Number(localStorage.getItem(SPLIT_KEY) ?? NaN));
  } catch {}
  function arrangeStages() {
    const shape = sideLayout(layout, portrait.matches);
    const two = side && entries.length === 2;
    stages.classList.toggle('cols', side && shape === COLS);
    stages.classList.toggle('rows', side && shape !== COLS);
    stages.classList.toggle('split', two);
    arrange.hidden = !side;
    for (const b of arrange.querySelectorAll('button')) {
      b.setAttribute('aria-pressed', String(b.dataset.layout === shape));
      const label = b.getAttribute('aria-label');
      b.title = b.dataset.layout === layout ? `${label}, kept. Click again to follow the window's shape.` : label;
    }
    const first = stages.querySelector('.stage');
    // moved only when out of place: moving it drops its focus and a drag's pointer capture
    if (two && first.nextElementSibling !== splitter) first.after(splitter);
    if (!two) {
      splitter.remove();
      stages.classList.remove('dragging'); // a drag cut short: its lostpointercapture went to the document
    }
    splitter.setAttribute('aria-orientation', shape === COLS ? 'vertical' : 'horizontal');
    drawSplit();
  }
  function drawSplit() {
    stages.style.setProperty('--a', `${split}fr`);
    stages.style.setProperty('--b', `${1 - split}fr`);
    splitter.setAttribute('aria-valuenow', String(Math.round(split * 100)));
  }
  function setSplit(to) {
    split = clampSplit(Math.round(to * 100) / 100);
    drawSplit();
    try { localStorage.setItem(SPLIT_KEY, String(split)); } catch {}
  }
  for (const b of arrange.querySelectorAll('button')) {
    b.addEventListener('click', () => {
      layout = layout === b.dataset.layout ? null : b.dataset.layout;
      try {
        if (layout) localStorage.setItem(LAYOUT_KEY, layout);
        else localStorage.removeItem(LAYOUT_KEY);
      } catch {}
      arrangeStages();
    });
  }
  portrait.addEventListener('change', () => { if (side && !layout) arrangeStages(); });
  splitter.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    splitter.setPointerCapture(e.pointerId);
    stages.classList.add('dragging');
  });
  splitter.addEventListener('pointermove', (e) => {
    if (!splitter.hasPointerCapture(e.pointerId)) return;
    const r = stages.getBoundingClientRect();
    split = stages.classList.contains('cols')
      ? splitAt(e.clientX, r.left, r.width, splitter.offsetWidth)
      : splitAt(e.clientY, r.top, r.height, splitter.offsetHeight);
    drawSplit();
  });
  splitter.addEventListener('lostpointercapture', () => { stages.classList.remove('dragging'); setSplit(split); });
  splitter.addEventListener('dblclick', () => setSplit(0.5));
  splitter.addEventListener('keydown', (e) => {
    const step = { ArrowLeft: -0.05, ArrowUp: -0.05, ArrowRight: 0.05, ArrowDown: 0.05 }[e.key];
    const to = e.key === 'Home' ? SPLIT_MIN : e.key === 'End' ? SPLIT_MAX : step === undefined ? null : split + step;
    if (to === null) return;
    e.preventDefault();
    setSplit(to);
  });

  // The sound, its mark, the "N watching" line, the toasts and (through `sound`) the lives source and
  // chat_send all follow one entry.
  function setSound(entry) {
    sound = entry;
    for (const e of entries) {
      const on = e === entry;
      if (e.sounded !== on) { e.sounded = on; e.v.sound(on); }
      e.stage.classList.toggle('sounded', on);
    }
    if (toasts.parentNode !== entry.stage) entry.stage.append(toasts);
    drawCount();
    drawRow();
  }

  // "N watching" and who (LIMITS.md, "Viewer `count`"), of the live with the sound. The page
  // itself first; each name in its chat color.
  const watchers = $('watching-list');
  const watchingToggle = $('watching-toggle');
  let drawnWatchers = '';
  function drawCount() {
    $('count').textContent = sound.count ?? 0;
    const list = sound.viewers ?? [];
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

  // A view on a stage. Its callbacks are ignored once it left `entries`. `previous`: the list of the
  // view it replaces, for a live that refuses the viewer before it ever sends its own (a ban): without
  // it the tab row would go and the viewer could not leave that tab.
  function openEntry(session, stage, previous = null) {
    const ac = new AbortController();
    const entry = { session, stage, v: null, lives: null, heard: false, count: null, socket: { open: false, final: false }, sounded: true, ac };
    const alive = () => entries.includes(entry);
    entry.v = liveView(session, stage, {
      name, tab, browser, decodable, chat: sharedChat,
      judged: () => !side, // decoding several streams at once must not take a codec out for everybody
      onLives: (lives) => {
        if (!alive()) return;
        entry.lives = lives;
        if (lives) { entry.heard = true; entry.lastLives = lives; }
        if (lives?.length === 0 && entries.length > 1) return leave(entry); // its live is alone: it leaves the grid
        if (sound === entry) drawRow();
      },
      onCount: (n, viewers) => {
        if (!alive()) return;
        entry.count = n;
        entry.viewers = viewers;
        if (sound === entry) drawCount();
      },
      onEnded: (end) => {
        if (!alive()) return;
        if (entries.length > 1) return leave(entry);
        // only a list this view's own socket sent: the borrowed `previous` one would bounce A and B forever
        const next = entry.heard && entry.lives ? nextLive(entry.lives, entry.session) : null;
        if (next) return switchTo(next);
        // with none: a Live that is alone gets the End screen; with others listed, the ended message stays
        const s = endScreen(end, entry.lastLives ?? null, entry.session); // only lists this view's own socket sent
        if (s) showEnd(entry, s);
      },
      onRemoved: () => { if (alive() && entries.length > 1) leave(entry); }, // kicked or banned
      onUnmuted: () => { if (alive() && sound !== entry) setSound(entry); },
      onSocket: (s) => {
        if (!alive()) return;
        entry.socket = s;
        if (s.final && !entry.lives && !entry.ended && previous) { entry.lives = previous; if (sound === entry) drawRow(); }
        syncChat();
        // a view closed for good (ended, kicked, banned, refused) leaves the grid, and with it the sound
        if (side && s.final && entries.length > 1) leave(entry);
      },
    });
    // The sound goes where the viewer clicks (side by side only).
    stage.querySelector('video').addEventListener('click', () => { if (side && alive() && sound !== entry) setSound(entry); }, { signal: ac.signal });
    entries.push(entry);
    return entry;
  }
  // The End screen replaces the player; the chat stays beside it and closes as today.
  function showEnd(entry, s) {
    $('end-headline').textContent = s.headline;
    $('end-reason').textContent = s.reason;
    $('end-reason').hidden = !s.reason;
    for (const id of ['stages', 'quality', 'lives', 'arrange']) $(id).hidden = true;
    $('end-screen').hidden = false;
    entry.ended = true; // a borrowed tab list must not bring the row back over it
    entry.v.unzoom();
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    const video = entry.stage.querySelector('video');
    if (video?.webkitDisplayingFullscreen) video.webkitExitFullscreen?.(); // iPhone: no fullscreenElement
    chat.retitle(s.title);
  }
  function closeEntry(entry) {
    entry.v.close();
    entry.ac.abort();
    entry.stage.classList.remove('sounded');
    entry.stage.remove();
  }
  // A view leaves the grid (never the last one: with one left it is single mode on that live).
  function leave(entry) {
    entries.splice(entries.indexOf(entry), 1);
    if (sound === entry) setSound(entries[0]); // before its stage goes, with the toasts in it
    closeEntry(entry);
    if (side && entries.length === 1) single(entries[0]);
    arrangeStages(); // three down to two: the splitter comes in
    syncChat();
    drawRow();
  }
  // Single mode on a live: always on the home stage (the one with the page's ids). A view that is on a
  // clone is opened again on home.
  function single(entry) {
    side = false;
    stages.classList.remove('side');
    arrangeStages();
    history.replaceState(null, '', `/${entry.session}`);
    if (entry.stage === home) return;
    const { session, lives, count, viewers } = entry;
    for (const e of entries.splice(0)) closeEntry(e);
    stages.replaceChildren(home);
    const again = openEntry(session, home, lives);
    again.lives = lives;
    again.count = count;
    again.viewers = viewers;
    setSound(again);
    chat.online(false); // the new socket says when it is up
    chat.reopen();
  }
  function goSide() {
    const lives = sound?.lives;
    if (side || !lives || lives.length < 2) return;
    side = true;
    stages.classList.add('side');
    const dead = entries.filter((e) => e.socket.final); // kicked, banned or refused: not carried into the grid
    for (const l of lives) {
      if (entries.some((e) => e.session === l.id)) continue;
      const stage = template.cloneNode(true);
      stages.append(stage);
      openEntry(l.id, stage);
    }
    for (const e of dead) leave(e);
    arrangeStages();
    setSound(sound); // the new views start without it
    if (dead.length) chat.reopen(); // the closed view's final close latched the chat shut
    syncChat();
  }
  function switchTo(session) {
    side = false;
    stages.classList.remove('side');
    arrangeStages();
    history.replaceState(null, '', `/${session}`);
    // from side by side: that live stays as it is, when it is healthy and on the home stage
    const keep = entries.find((e) => e.session === session && e.stage === home && !e.socket.final);
    if (keep) {
      for (const e of entries.splice(0)) if (e !== keep) closeEntry(e);
      entries.push(keep);
      setSound(keep);
      syncChat();
      return;
    }
    const previous = sound?.lives ?? null;
    for (const e of entries.splice(0)) closeEntry(e);
    stages.replaceChildren(home);
    const entry = openEntry(session, home, previous);
    setSound(entry);
    chat.online(false); // the new socket says when it is up
    chat.reopen();
  }
  setSound(openEntry(id, home));
}

// One live in one stage: its socket, its WHEP, its overlay, its reports. Nothing is module-level,
// and every listener takes the view's signal, so close() leaves the stage as it found it.
// Options: name, tab and browser id (made once by the controller), decodable codecs, the chat panel,
// `judged()` (whether this view's playback may count as `slow`: never in side by side) and the
// callbacks (onLives(list | null), onCount(n, viewers), onEnded({ reason } | { code }), onRemoved(), onUnmuted(), onSocket({ open, final })).
function liveView(session, stage, { name, tab, browser, decodable, chat, judged, onLives, onCount, onEnded, onRemoved, onUnmuted, onSocket }) {
  const aborter = new AbortController();
  const { signal } = aborter;
  const video = stage.querySelector('video');
  const overlay = stage.querySelector('.overlay');
  const message = stage.querySelector('.message');
  const unmute = stage.querySelector('.unmute');
  const stream = new MediaStream();
  video.srcObject = stream; // same <video> and same stream on all reconnections
  video.muted = false;
  unmute.hidden = true;
  const unzoom = zoomable(stage, video, signal);
  show('Connecting…'); // a previous view's ban or end text must not linger on this stage
  video.play().catch(() => {}); // still inside the gate's or the tab's click: enables sound
  let dead = false;
  let ctl = null;
  let whep = null;
  let connecting = false;
  let attempt = null; // the AbortController of the connectWhep in flight: stopWhep ends it instead of waiting for the fetch
  let epoch = 0; // bumped by stopWhep: a connection still negotiating from before is discarded
  let retryTimer = null;
  // The playback report (live-diagnostics spec 4.2): every 10 s while this WHEP plays. Two windows
  // in a row too slow to decode `codec` take it out of the declaration (auto-codec-by-audience spec 5);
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
    let slow = 0;
    playbackTimer = setInterval(async () => {
      if (whep !== conn) return stopPlayback();
      let snap;
      try { snap = readStats(await conn.pc.getStats()); } catch { return; }
      const m = playbackReport(last, snap);
      slow = last && !document.hidden && judged() && tooSlow(last, snap) ? slow + 1 : 0;
      last = snap;
      if (m) ctl?.send(m);
      if (slow === 2) report({ type: 'slow', codec });
    }, PLAYBACK_EVERY_MS);
  }
  let failures = 0;
  let declaration = initialDeclaration(decodable);
  let sent = null; // last capabilities sent on this socket; unchanged ones are not repeated
  let ended = false;
  let state = { state: 'waiting' };
  let transport = 'server'; // of the last streaming state, kept through 'reconnecting'
  let token = ''; // this socket's, from hello_ok: every WHEP carries it (Direct spec 5, kick-ban spec 4.2)

  // After a reconnection the stream had no tracks for a moment and the <video> may have paused.
  // After a reconnection the browser may still refuse sound: play muted, and offer it back.
  const play = () => {
    video.play().catch((e) => {
      if (e.name !== 'NotAllowedError' || video.muted) return;
      video.muted = true;
      unmute.hidden = false;
      video.play().catch(() => {});
    });
  };
  unmute.addEventListener('click', () => { video.muted = false; }, { signal });
  video.addEventListener('volumechange', () => { if (!video.muted) { unmute.hidden = true; onUnmuted(); } }, { signal }); // unmuting by the native controls or the button takes the sound
  // A live has nothing to pause: the button, a click on the picture, the space bar all play again.
  // Not a stream without tracks (between WHEPs, after the end): it would end and pause again.
  // The system's pause (media keys, AirPods out of the ear on the Mac) never reaches the <video>.
  video.addEventListener('pause', () => { if (stream.active) play(); }, { signal });
  try { navigator.mediaSession?.setActionHandler('pause', () => {}); } catch {}
  const wanted = () => !dead && !ended && state.state === 'streaming' && decodable.includes(state.codec);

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
    show('Connecting…');
    let current = null;
    let error = null;
    const url = `${whepPath(session, transport)}?token=${encodeURIComponent(token)}`;
    attempt = new AbortController();
    try { current = await connectWhep(url, stream, play, iceServers(transport), attempt); } catch (e) { error = e; }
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
      if (error.status === 403) return retry('Could not connect. Trying again…');
      // never connected: a refused offer is the codec, anything else the path or the network
      report({ type: codecFailure(error) ? 'failed' : 'unreachable', codec });
      return retry(connectFailureText(error));
    }
    whep = current;
    let connected = false;
    current.pc.addEventListener('connectionstatechange', () => {
      if (whep !== current) return;
      const c = current.pc.connectionState;
      if (c === 'connected') {
        connected = true;
        failures = 0;
        show('');
        play();
        report({ type: 'connected', codec });
        startPlayback(current, codec);
      } else if (c === 'failed') {
        stopWhep();
        if (connected) return retry('Connection lost. Reconnecting…'); // the network, not the codec
        report({ type: 'unreachable', codec }); // the codec was accepted: ICE is the network
        retry('Could not connect. Trying again…');
      }
    });
  }
  function applyState() {
    if (ended) return;
    const e = state.state;
    if (!keepsWhep(e, transport)) stopWhep();
    if (e === 'waiting') return show('Waiting for the stream to start.');
    if (e === 'restarting') return show('The stream is starting…');
    // Direct mode keeps a connected WHEP (keepsWhep): no overlay over a playing video.
    if (e === 'reconnecting') return whep ? undefined : show('The broadcaster lost connection. Waiting…');
    if (!decodable.includes(state.codec)) {
      stopWhep();
      return show(undecodableText(state.codec));
    }
    watch();
  }

  let hellos = 0;
  ctl = control({ role: 'viewer', ...(browser ? { browser } : {}) }, (m) => {
    if (m.type === 'hello_ok') {
      token = m.token ?? '';
      sendCapabilities(true);
      onSocket({ open: true, final: false });
      if (hellos++) onLives(null); // a reconnect: the list is unknown until the next `lives`
    } else if (m.type === 'lives') onLives(m.lives);
    else if (m.type === 'state') {
      state = m;
      if (m.state === 'streaming') {
        const next = m.transport ?? 'server';
        if (whep && next !== transport) stopWhep(); // that WHEP goes to the other transport's endpoint
        transport = next;
        report({ type: 'codec', codec: m.codec });
      } else if (!(whep && keepsWhep(m.state, transport))) {
        report({ type: 'stopped' }); // still watching while a Direct WHEP outlives the app's socket
      }
      applyState();
    }
    else if (m.type === 'count') onCount(m.watching, m.viewers ?? []);
    else if (m.type === 'chat_history') chat.history(m.messages);
    else if (m.type === 'chat') chat.add(m);
    else if (m.type === 'ended') {
      ended = true; stopWhep(); show(REASONS[m.reason] ?? 'Stream ended.');
      onEnded({ reason: m.reason });
    } else if (m.type === 'removed') { ended = true; stopWhep(); show(m.banned ? BANNED : KICKED); onRemoved(); }
  }, (code) => {
    const already = ended; // the stream's end (or removal) already reached the controller as a message
    const again = viewerClosed(code);
    onSocket({ open: false, final: !again }); // a page that won't reconnect closes its chat for good (spec 5.2)
    if (!again && (code === 1000 || code === 4404) && !already) onEnded({ code });
    return again;
  }, session);

  // Whether the page reconnects after this close (the control socket's close callback).
  function viewerClosed(code) {
    if (ended) return false;
    if (Object.hasOwn(VIEWER_FINAL, code)) {
      ended = true;
      stopWhep();
      show(VIEWER_FINAL[code]);
      if (code === 4403) onRemoved(); // banned: a side-by-side grid drops this view
      return false;
    }
    // The video keeps playing: only a state or ended from the server stops it.
    if (!whep) show('Connection lost. Reconnecting…');
    return true;
  }

  return {
    close() {
      dead = true;
      stopWhep();
      ctl.close();
      aborter.abort();
    },
    sound(on) {
      video.muted = !on;
      unmute.hidden = true; // a view without the sound has nothing to turn on
    },
    send: (m) => ctl.send(m),
    unzoom,
  };
}

// ---------------------------------------------------------------- pinch zoom (viewer)
// Touch only: two fingers zoom, one finger drags the zoomed picture, a double tap goes back to the
// whole picture. While zoomed the native controls are off: they would be scaled with the picture.
function zoomable(stage, video, signal) {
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
  signal.addEventListener('abort', () => apply(NONE)); // the next view on this stage starts whole

  video.addEventListener('pointerdown', (e) => {
    // In the native full screen the browser ignores the transform, and a pinch would only turn the controls off.
    if (e.pointerType !== 'touch' || document.fullscreenElement) return;
    fingers.set(e.pointerId, point(e));
    tap = fingers.size === 1 ? { at: e.timeStamp, from: point(e) } : null;
    rebase();
  }, { signal });
  video.addEventListener('pointermove', (e) => {
    if (!fingers.has(e.pointerId)) return;
    const p = point(e);
    fingers.set(e.pointerId, p);
    if (tap && Math.hypot(p.x - tap.from.x, p.y - tap.from.y) > 10) tap = null;
    const [a, b] = fingers.values();
    const [a0, b0] = start.fingers;
    const w = video.offsetWidth, h = video.offsetHeight;
    apply(b ? pinch(start.view, a0, b0, a, b, w, h) : pan(start.view, a.x - a0.x, a.y - a0.y, w, h));
  }, { signal });
  const lift = (e) => {
    if (!fingers.delete(e.pointerId)) return;
    rebase();
    if (e.type !== 'pointerup' || !tap || e.timeStamp - tap.at > 300) return;
    if (view.s > 1 && tap.at - lastTap < 350) apply(NONE);
    lastTap = tap.at;
    tap = null;
  };
  video.addEventListener('pointerup', lift, { signal });
  video.addEventListener('pointercancel', lift, { signal }); // the browser took the touch to scroll the page
  addEventListener('resize', () => apply(NONE), { signal }); // turning the phone or full screen: a new box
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
  const ADVANCED_NOTE = $('advanced-note').textContent;
  const ADVANCED_NOTE_MAC = 'These options apply to NVIDIA encoders; this encoder ignores them.';
  $('link').value = `${location.origin}/${id}`;
  const previewVideo = $('preview');
  const previewStream = new MediaStream();
  previewVideo.srcObject = previewStream;
  const playPreview = () => previewVideo.play().catch(() => {});
  // The host can turn the preview off (it costs a viewer's download and a decode); this browser
  // remembers it.
  const PREVIEW_KEY = 'preview';
  // Hidden this long, the preview goes (the VPS's stream and the GPU's decode); a quick alt-tab keeps it.
  const PREVIEW_AWAY_MS = 5000;
  let previewOn = true;
  try { previewOn = localStorage.getItem(PREVIEW_KEY) !== 'off'; } catch {}
  let previewAway = false;
  let awayTimer = null;
  const LOWER_HELP = $('lower-bitrate-help').textContent;
  const REPLAY_HELP = $('replay-help').textContent;
  const fields = ['source', 'codec', 'resolution', 'fps', 'bitrate', 'lower-bitrate', 'mic-out', 'mic-device', 'transport', 'adv-preset', 'adv-tune', 'adv-multipass', 'adv-keyframe', 'adv-aq', 'transmit', 'replay', 'replay-minutes'];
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
  // The app's state and lists, the form's config, the Discord link, the Party and the room, the control
  // socket, which controls are on and the state line (host-model.js); kept across reconnections.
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
  // reaches a game, at most once per CHAT_TONE_GAP_MS: a burst rings once.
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
  // The Replay settings fold (issue #87); Save replay is on the Start row, never folded.
  const replayFold = foldCard($('replay-toggle'), $('replay-body'), 'host-replay');
  let replayAlert = false; // both off or the hotkey refused: the folded settings open once, not remembered
  // Video and Audio fold too, open until folded (issue #91). Each fold is the host's own: opening one
  // never folds another (the owner, 2026-11-15; they used to fold each other like an accordion).
  const videoFold = foldCard($('video-toggle'), $('video-body'), 'host-video');
  const audioFold = foldCard($('audio-toggle'), $('audio-body'), 'host-audio');
  // Advanced encoder settings: opens by itself with non-default values until the host opens or folds it.
  const advancedFold = foldDetails($('advanced'), 'host-advanced');
  // Discord and Party fold too (issue #88): discordFoldMove and partyUnfolds say when.
  const discordFold = foldCard($('discord-toggle'), $('discord-body'), 'host-discord');
  let discordDrawn = null; // { linked, failed } as last drawn
  const partyFold = foldCard($('party-toggle'), $('party-body'), 'host-party');
  let partyDrawn = null; // the `party` last drawn, for newRequests
  // The Video and Audio headings' status texts, shown while a group is folded.
  function drawGroupStatus() {
    videoFold.status(videoStatus(host.config));
    audioFold.status(audioStatus(host.config));
  }

  let drawn = null; // the warning lines last drawn: #warnings is aria-live, unchanged lines aren't redrawn
  const approved = () => inventoryCodecs(host.inventory);

  // Option text of the Codec select, with how many viewers can't decode it (the names are in the warnings).
  function codecOption(value) {
    if (value !== 'auto') return codecLabel(CODEC_NAMES[value], host.advice, value);
    return codecLabel('Auto', host.advice, host.autoCodec());
  }
  // Option text only: the selection is untouched, so a focused select is updated too.
  function annotateCodecs() {
    for (const o of $('codec').options) {
      const text = codecOption(o.value);
      if (o.text !== text) o.text = text;
    }
  }

  // The Game the app found running, one click from the Source (issue #94); never picks on its own.
  function drawGameChip() {
    const chip = $('game-chip');
    const suggestion = gameSuggestion(host.inventory, host.config, host.state);
    chip.hidden = !suggestion;
    if (!suggestion) return;
    chip.dataset.game = suggestion.id;
    if (chip.textContent !== suggestion.text) chip.textContent = suggestion.text;
    chip.title = suggestion.name;
  }

  function populate() {
    const { inventory, config } = host;
    if (!inventory) return;
    updateStart();
    drawGroupStatus();
    drawTransportHelp();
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
        const missing = new Option({ window: 'Window closed: pick a source', game: 'Game not open: pick a source' }[config.source.type] ?? 'Screen not found: pick a source', '', true, true);
        missing.disabled = true;
        source.append(missing);
      }
      for (const m of inventory.monitors) source.append(new Option(`Monitor ${m.index + 1}: ${m.name} (${m.width}×${m.height})`, `monitor:${m.index}`));
      for (const g of inventory.games ?? []) source.append(new Option(`${g.name} (game)`, `game:${g.id}`));
      for (const j of inventory.windows) source.append(new Option(`${j.exe} — ${j.title}`, `window:${j.id}`));
      source.value = available ? sourceValue(config.source) : '';
    }

    const codec = $('codec');
    if (free(codec)) {
      codec.replaceChildren(new Option(codecOption('auto'), 'auto'));
      for (const c of approved()) codec.append(new Option(codecOption(c), c));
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
    if (free($('transport'))) $('transport').value = config.transport ?? 'server';
    $('transport').disabled = inventory.direct !== true;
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
    // A window or game Source airs only its app: the list stays, disabled, and keeps what was saved.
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
      transport: inventory?.direct === true ? $('transport').value : 'server', // a disabled select still has a value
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
    const mac = navigator.platform.startsWith('Mac');
    replayFold.status(replayStatus(config, mac));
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
    const label = hotkeyLabel(hotkey, mac);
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

  // Spec 2026-10-08-direct-mode 3.3: why Direct is off, or what it costs while chosen.
  function drawTransportHelp() {
    const { inventory, config } = host;
    const text = inventory?.direct !== true ? NO_DIRECT : config?.transport === 'direct' ? directNote(config.bitrateKbps) : '';
    $('transport-help').textContent = text;
    $('transport-help').hidden = !text;
    // The Direct note is an explanation (desktop shows it as the field's title); the refusal stays a line.
    const explains = text !== NO_DIRECT;
    $('transport-help').classList.toggle('static', explains);
    $('transport-field').title = explains ? text : '';
  }

  // Only NVIDIA encoders take the section's first four options; the encoder on air, or the one Auto picks.
  function drawAdvancedNote() {
    const onAir = host.currentCodec();
    const encoder = host.inventory.encoders.find((e) => e.codec === onAir)?.encoder ?? '';
    // The Mac app ignores the whole section; the other non-NVIDIA Windows encoders use the keyframe interval.
    $('advanced-note').textContent = encoder.endsWith('_videotoolbox') ? ADVANCED_NOTE_MAC : ADVANCED_NOTE;
    $('advanced-note').hidden = encoder.endsWith('_nvenc');
  }

  function drawLowerBitrate() {
    const onAir = host.currentCodec();
    const encoder = host.inventory.encoders.find((e) => e.codec === onAir);
    const why = lowerBitrateBlock(host.config, encoder);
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
    drawGameChip();
    const can = host.controls();
    $('start').disabled = !can.start;
    $('start').querySelector('span').textContent = host.startLabel();
    $('stop').disabled = !can.stop;
    // An app from before `quit` ignores it: only an app that announces it gets the button.
    $('quit').hidden = inventory?.quit !== true;
    $('quit').disabled = !can.quit;
  }

  // Where the announce goes (discord-text-channel spec 3.3): the call chat first, then the text
  // channels the bot lists for the call's server. Never redrawn under the host's focus; blur redraws.
  function drawChannels() {
    const call = host.announce?.call;
    const field = $('announce-channel-field');
    field.hidden = call?.status !== 'in' || !call.guildId;
    const select = $('announce-channel');
    select.disabled = host.ended;
    if (field.hidden || document.activeElement === select) return;
    const drawing = JSON.stringify([call.guildId, call.channels, call.chosen]);
    if (select.dataset.drawn === drawing) return;
    select.dataset.drawn = drawing;
    select.dataset.guild = call.guildId; // the server these options belong to, whatever the page shows later
    select.replaceChildren(new Option('call chat', ''), ...call.channels.map((c) => new Option(`#${c.name}`, c.id)));
    select.value = call.chosen ?? '';
  }

  function drawAnnounce() {
    const { announce, link, ended } = host;
    $('discord').hidden = !announce?.configured;
    if (!announce) return;
    const linkedView = announce.available && !link.changing;
    $('discord-form').hidden = linkedView;
    $('discord-linked').hidden = !linkedView;
    $('discord-login-row').hidden = !announce.login;
    $('discord-change').hidden = !announce.login; // Change only leads to the login
    $('discord-no-login').hidden = !!announce.login;
    $('discord-invite').hidden = $('discord-invite-button').hidden = !botInviteShown(announce, link.changing);
    // Linked, the desktop has it as a ghost link beside Unlink; otherwise the line stays.
    $('discord-invite').classList.toggle('static', linkedView);
    for (const b of ['discord-login', 'discord-unlink', 'discord-change']) $(b).disabled = ended;
    $('discord-result').textContent = link.note ?? linkLine(announce.link);
    const parts = (list) => list.map((p) => (typeof p === 'string' ? p
      : Object.assign(document.createElement('span'), { className: `discord-${p.kind}`, textContent: p.name })));
    const call = callLine(announce.call);
    $('discord-call').replaceChildren(...parts(call));
    discordFold.status(parts(discordStatus(announce, announce.call)));
    const now = { linked: linkedView, failed: !ended && announceFailed(announce) };
    const move = discordFoldMove(discordDrawn, now, discordFold.chosen);
    if (move) discordFold.set(move === 'open', false);
    discordDrawn = now;
    $('discord-call').hidden = !call.length;
    drawChannels();
    $('announce').hidden = $('announce-switch').hidden = !announce.available;
    const toggle = $('announce-mode');
    toggle.checked = announce.mode === 'chat';
    toggle.disabled = ended || announce.status === 'pending' || announce.status === 'sent';
    $('announce-result').textContent = announceLine(announce);
    $('announce-retry').hidden = ended || announce.status !== 'failed';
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
    drawParts($('host-stats'), statsParts(host.stats, live, Date.now(), state?.config?.fps, state?.config?.bitrateKbps));
    drawParts($('host-server'), serverParts(host.serverInfo, live));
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
    for (const card of r.draw) ({ announce: drawAnnounce, party: drawParty, room: drawRoom, bans: drawBans, form: populate, formAgain: populateAgain, start: updateStart, encoder: drawEncoderNotes, status: drawStatus, replay: drawReplay, replayResult: drawReplayResult, previewToggle: drawPreviewToggle, groups: drawGroupStatus, ended: endHost, preview: updatePreview, stats: drawStats, thumb: drawThumb, warnings: drawWarnings, count: drawCount, codecs: annotateCodecs })[card]();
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
  // A Discord login's mark after the name (viewer-name-gate spec 4.3): only the room list shows it.
  function discordMark() {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('class', 'icon discord-mark');
    svg.setAttribute('role', 'img');
    svg.setAttribute('aria-label', 'Discord');
    const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
    use.setAttribute('href', '#i-discord');
    svg.append(use);
    return svg;
  }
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
      if (b.discord === true) li.append(discordMark());
      li.append(Object.assign(document.createElement('time'), { textContent: hhmm(b.at) }));
      li.append(actions(small('Unban', b.name, () => ctl.send({ type: 'unban', id: b.id }))));
      return li;
    }));
  }
  // The Party card (Party spec #12, 5), drawn from the last `party`; the buttons only send, the next
  // `party` says what happened.
  function drawParty() {
    const v = partyView(host.party);
    partyFold.status(partyStatus(v));
    if (partyUnfolds(partyDrawn, host.party)) partyFold.set(true, false);
    partyDrawn = host.party;
    $('party-help').hidden = !v.help;
    $('party-form').hidden = !v.form;
    $('party-sent').hidden = !v.sent;
    $('party-sent-text').textContent = v.sent?.text ?? '';
    if (v.sent) $('party-link').value = ''; // it went out; a refused link stays in the field to fix
    $('party-notice').textContent = v.notice ?? '';
    $('party-received').replaceChildren(...v.received.map((r) => {
      const li = document.createElement('li');
      const who = Object.assign(document.createElement('div'), { className: 'party-who' });
      who.append(Object.assign(document.createElement('span'), { textContent: r.text }),
        Object.assign(document.createElement('a'), { href: r.link, target: '_blank', rel: 'noopener', textContent: r.link }));
      const accept = small('Accept', r.name, () => ctl.send({ type: 'party_answer', from: r.id, accept: true }));
      accept.classList.remove('ghost'); // the request's main action
      li.append(who, actions(accept, small('Decline', r.name, () => ctl.send({ type: 'party_answer', from: r.id, accept: false }))));
      return li;
    }));
    $('party-members').hidden = v.members.length === 0;
    $('party-members').querySelector('ul').replaceChildren(...v.members.map((p) => {
      const li = document.createElement('li');
      const open = Object.assign(document.createElement('a'), { href: p.link, target: '_blank', rel: 'noopener', className: 'help', textContent: 'Open live' });
      open.setAttribute('aria-label', `Open ${p.name}'s live`);
      li.append(chip(p.name), ' ', open);
      return li;
    }));
  }
  function drawRoom() {
    const list = host.room ?? [];
    $('room-empty').hidden = list.length > 0;
    for (const [group, watchingGroup] of [['room-watching', true], ['room-page', false]]) {
      const names = list.filter((v) => v.watching === watchingGroup);
      $(group).hidden = names.length === 0;
      $(group).querySelector('ul').replaceChildren(...names.map((v) => {
        const li = document.createElement('li');
        li.append(chip(v.name));
        if (v.discord === true) li.append(discordMark());
        const note = freezeNote(v, host.upstream);
        if (note) li.append(' ', Object.assign(document.createElement('span'), { className: 'freeze', textContent: note }));
        // The click only sends: the line comes with `kicked`, so a kick live-control didn't do (the tab
        // already left, a double click, a message lost with the socket) logs nothing.
        li.append(actions(small('Kick', v.name, () => ctl.send({ type: 'kick', id: v.id, ban: false })), small('Ban', v.name, () => {
          if (confirm(`Ban ${v.name} from this live? Anyone on the same internet connection is blocked too.`)) ctl.send({ type: 'kick', id: v.id, ban: true });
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
  // also draws the stats, the preview and the Discord card).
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
    $('preview-off').hidden = (previewOn && !previewAway) || ended;
    $('preview-off').querySelector('span').textContent = previewOn ? 'Preview paused while this tab is in the background' : 'Preview hidden';
    const button = $('preview-toggle');
    button.hidden = ended;
    button.querySelector('use').setAttribute('href', previewOn ? '#i-eye-off' : '#i-eye');
    button.querySelector('span').textContent = previewOn ? 'Hide preview' : 'Show preview';
  }
  function watchAway() {
    if (document.hidden) {
      if (awayTimer) return;
      awayTimer = setTimeout(() => { awayTimer = null; previewAway = true; drawPreviewToggle(); updatePreview(); }, PREVIEW_AWAY_MS);
      return;
    }
    clearTimeout(awayTimer);
    awayTimer = null;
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
    const transport = state?.config?.transport ?? 'server';
    // Direct: a preview already up outlives the app's socket, as a viewer does (spec 3.3).
    const live = !ended && state?.state === 'streaming' && (state.connected || (!!preview && keepsWhep('reconnecting', transport)));
    if (!live || !previewOn || previewAway) return closePreview();
    if (preview || previewConnecting || !previewToken) return;
    clearTimeout(previewTimer);
    previewTimer = null;
    previewConnecting = true;
    const mine = previewEpoch;
    let current = null;
    previewAttempt = new AbortController();
    try {
      current = await connectWhep(`${whepPath(id, transport)}?preview=${encodeURIComponent(previewToken)}`, previewStream, playPreview, iceServers(transport), previewAttempt);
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
  $('announce-mode').addEventListener('change', () => {
    const mode = $('announce-mode').checked ? 'chat' : 'off';
    try { localStorage.setItem(ANNOUNCE_KEY, mode); } catch {}
    ctl.send({ type: 'announce', mode });
  });
  $('party-form').addEventListener('submit', (e) => {
    e.preventDefault();
    const link = $('party-link').value.trim();
    if (link) ctl.send({ type: 'party_request', link });
  });
  $('party-cancel').addEventListener('click', () => ctl.send({ type: 'party_cancel' }));
  $('party-leave').addEventListener('click', () => ctl.send({ type: 'party_leave' }));
  $('announce-retry').addEventListener('click', () => ctl.send({ type: 'announce', mode: $('announce-mode').checked ? 'chat' : 'off' }));
  $('announce-channel').addEventListener('change', () => {
    const guild = $('announce-channel').dataset.guild;
    if (guild) ctl.send({ type: 'discord_channel', guild, channel: $('announce-channel').value || null });
  });
  // A pick the server refused (or one whose answer came while focused) goes back to the last state.
  $('announce-channel').addEventListener('blur', () => {
    delete $('announce-channel').dataset.drawn;
    drawChannels();
  });
  $('discord-change').addEventListener('click', () => { host.changeLink(); drawAnnounce(); });
  $('discord-unlink').addEventListener('click', () => ctl.send({ type: 'discord_link', username: null }));
  // The tab opens on the click itself (a pop-up blocker allows that), then goes to Discord.
  $('discord-login').addEventListener('click', async () => {
    const tab = window.open('about:blank', '_blank');
    if (!tab) { host.linkProblem('Allow pop-ups for this site to log in with Discord.'); drawAnnounce(); return; }
    tab.opener = null;
    try {
      const r = await fetch('/api/discord/login', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id, key }) });
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      tab.location.href = (await r.json()).url;
      host.loginOpened();
    } catch {
      tab.close();
      host.linkProblem('Discord login unavailable.');
    }
    drawAnnounce();
  });
  // The same path as picking the game in the list: the select's change.
  $('game-chip').addEventListener('click', (e) => {
    if (!gameSuggestion(host.inventory, host.config, host.state)) return; // a stale chip never sends
    $('source').value = `game:${e.currentTarget.dataset.game}`;
    $('source').dispatchEvent(new Event('change', { bubbles: true }));
  });
  $('refresh').addEventListener('click', () => ctl.send({ type: 'refresh_inventory' }));
  // Windows and apps come and go while the host picks; a hidden tab doesn't need the lists.
  setInterval(() => { if (!document.hidden) ctl.send({ type: 'refresh_inventory' }); }, 2000);
  // A hidden tab doesn't keep the app capturing thumbnails (spec 2026-10-09-host-thumbnail 3).
  document.addEventListener('visibilitychange', () => ctl.send({ type: 'visible', visible: !document.hidden }));
  $('copy').addEventListener('click', async () => {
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
    const held = host.receive(m, facts()); // hello_ok, state, inventory, rejected, count, announce_state, party, viewers, bans, kicked, stats, thumbnail, ended, replay_result
    if (held) apply(held);
    if (m.type === 'hello_ok') {
      chat.online(true);
      // On every connection: the server ignores it once this session has a choice. With none saved
      // the session's default, On, stands (discord-mentions spec).
      let storage = null;
      try { storage = localStorage; } catch {}
      const mode = rememberedMode(storage);
      if (mode) ctl.send({ type: 'announce', mode, remembered: true });
      if (document.hidden) ctl.send({ type: 'visible', visible: false }); // the server starts every host as visible
    } else if (m.type === 'preview') previewToken = m.token;
    else if (m.type === 'chat_history') {
      chat.history(m.messages);
    } else if (m.type === 'chat') {
      chat.add(m);
    } else if (m.type === 'ended' && host.closesTab) {
      // The app closed, or opened a new tab for its new live: this tab has nothing left to do. Only a
      // tab with one history entry may close itself (the app's); elsewhere the ended line stays.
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
if (!/^[a-z2-7]{10}$/.test(id)) {
  document.querySelector('main').replaceChildren(Object.assign(document.createElement('p'), { textContent: 'Invalid link.' }));
} else {
  const key = readKey();
  if (key) hostMode(key);
  else viewerMode();
}
