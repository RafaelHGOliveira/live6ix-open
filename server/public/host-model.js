// The host page's model (no DOM, for test/host-model.test.js): the app's state and lists, the form's
// config with Bitrate from table, the Effective codec, the Discord link, the Party and
// the room: what each message changes, what rings the Chime, which line is news and which cards to
// draw again. page.js keeps the DOM, the sockets and the timers, and draws from the state read here.
import { effectiveCodec, autoBitrate, nextBitrate, nextFromTable, validateBitrate } from './bitrate.js';
import { sameConfig, advancedProblem, hotkeyLabel, startBlocker, canSaveReplay, lockedBox, DEFAULT_HOTKEY, DEFAULT_REPLAY_MINUTES } from './form.js';
import { adviceLines, allowedCodecs } from './advice.js';
import { inventoryCodecs, CODEC_NAMES } from './codecs.js';
import { initialPresence, settle, offAir, appendLog, removed, MAX_LOG } from './presence.js';
import { newRequests } from './party.js';
import { REASONS } from './ended.js';

const NOTHING = { chime: null, news: null, draw: [] };
// Every card a `draw` list may name: page.js's `apply` has a drawer for each (test/host-page.test.js).
export const DRAWS = ['announce', 'party', 'room', 'bans', 'form', 'formAgain', 'start', 'encoder', 'status', 'replay', 'replayResult', 'previewToggle', 'groups', 'ended', 'preview', 'stats', 'thumb', 'warnings', 'count', 'codecs'];
// What the page's end draws: the line and badge, the stats and preview gone, Discord's buttons off.
const ENDED = ['ended', 'stats', 'preview', 'announce'];
const RECONNECTING = { badge: 'reconnecting', label: 'Reconnecting', log: null };

// The folded Discord card's heading (issue #88), as parts: text, or { name, kind } for the call's
// channel and server in their Discord look (as callLine). Nothing while the card is hidden.
export function discordStatus(announce, call) {
  if (!announce?.configured) return [];
  if (!announce.available) return [announce.login ? 'Not linked' : 'Login isn\'t set up'];
  const parts = ['Linked'];
  if (call?.status === 'in') parts.push(' · in ', { name: `#${call.channel}`, kind: 'channel' }, ' on ', { name: call.guild, kind: 'guild' });
  if (announce.mode === 'chat') {
    const chosen = call?.status === 'in' && call.chosen ? call.channels?.find((c) => c.id === call.chosen) : null;
    parts.push(` · announcing in ${chosen ? `#${chosen.name}` : 'Call chat'}`);
  }
  return parts;
}

// "Add the bot to a server" (the button beside Unlink, the line under the card): it needs the client
// ID, and once the bot sees the broadcaster in a call it is already in that server, so it is offered
// only while it sees them in none (not linked, no call, the bot unreachable), or while "Change" shows
// the login (the call is the old account's).
export const botInviteShown = (announce, changing = false) => !!announce?.login && (changing || announce.call?.status !== 'in');

// What the Discord card's fold does on a drawing (issue #88): `before` and `now` are { linked, failed }
// as drawn (before: null on the first), `chosen` whether the host ever clicked its heading. A failure
// (the bot couldn't announce, or Discord refused it) opens it once; until the host chooses, it is open
// while not linked and folds once linked, only when that changes. 'open', 'fold' or null.
export function discordFoldMove(before, now, chosen) {
  if (now.failed && !before?.failed) return 'open';
  if (chosen || before?.linked === now.linked) return null;
  return now.linked ? 'fold' : 'open';
}
export const announceFailed = (announce) => announce?.status === 'failed' || (announce?.status === 'sent' && !!announce.chat?.error);

// The folded Replay settings' heading (issue #87): "Off", or the minutes kept and the Save hotkey.
export function replayStatus(config, mac) {
  if (config?.replay !== true) return 'Off';
  return `${config.replayMinutes ?? DEFAULT_REPLAY_MINUTES} min · ${hotkeyLabel(config.replayHotkey ?? DEFAULT_HOTKEY, mac)}`;
}

// The folded Video and Audio groups' headings before Start (issue #91): "1440p60 AV1 · 8 Mbit/s · Server",
// "Mic off · 2 apps left out".
export function videoStatus(config) {
  if (!config) return '';
  const codec = config.codec === 'auto' ? '' : ` ${CODEC_NAMES[config.codec] ?? ''}`;
  return [`${config.resolution}p${config.fps}${codec}`.trimEnd(), `${Number((config.bitrateKbps / 1000).toFixed(1))} Mbit/s`,
    config.transport === 'direct' ? 'P2P' : 'Server'].join(' · ');
}

export function audioStatus(config) {
  if (!config) return '';
  const n = config.exclusions?.length ?? 0;
  return [config.microphone ? 'Mic on' : 'Mic off', ...(n ? [`${n} app${n === 1 ? '' : 's'} left out`] : [])].join(' · ');
}

// The state line's text for the app's error message, and the FFmpeg log behind it (null when there
// is none). The app sends "FFmpeg failed: <its last stderr lines>" for a failure it doesn't know:
// the headline says what happened in a few words, the log stays one click away.
const FFMPEG_FAILED = 'FFmpeg failed:';
export function errorView(message) {
  if (!message?.startsWith(FFMPEG_FAILED)) return { text: message ?? '', log: null };
  const log = message.slice(FFMPEG_FAILED.length).trim();
  // An app from before the fix sends a window that closed since its list as a failure.
  if (/Failed to setup graphics capture for window/.test(log)) return { text: 'The captured window is gone. Pick another source.', log };
  if (/Could not open encoder|Error while opening encoder|OpenEncodeSessionEx failed|No capable devices found/.test(log)) {
    const encoder = log.match(/\[(?:enc:)?(\w+_(?:nvenc|amf|qsv)|libx264)\b/)?.[1];
    return { text: `The video encoder${encoder ? ` (${encoder})` : ''} could not start. Pick another codec, or close what else uses the GPU encoder.`, log };
  }
  return { text: 'FFmpeg stopped with an error. See the FFmpeg log below.', log };
}

// The chip next to Source (issue #94): the Game the app lists first (`games[0]`, the one started
// last), as { id, name, text }; null when there is none, anything is on air or restarting, or the
// Source already is that game or one of its windows. It only offers: the click is the host's.
const CHIP_CHARS = 24;
export function gameSuggestion(inventory, config, state) {
  const game = inventory?.games?.[0];
  if (!game || !config || !['stopped', 'error'].includes(state?.state)) return null;
  const source = config.source;
  if (source?.type === 'game' && source.id === game.id) return null;
  if (source?.type === 'window') {
    const exe = inventory.windows?.find((w) => w.id === source.id)?.exe?.toLowerCase();
    if (exe && (game.exes ?? []).some((x) => x.toLowerCase() === exe)) return null;
  }
  const name = [...game.name];
  const shown = name.length > CHIP_CHARS ? `${name.slice(0, CHIP_CHARS - 1).join('')}…` : game.name;
  return { id: game.id, name: game.name, text: `Stream ${shown}?` };
}

export function createHostModel() {
  let announce = null; // the last announce_state (discord-announce spec 3.4)
  const link = {
    changing: false, // "Change" pressed: the link form shows although an ID is linked
    loggingIn: false, // a Discord login tab was sent to Discord and hasn't answered yet
    note: null, // a local problem with the link form, shown instead of the server's line
  };
  let party = null; // the last `party` (Party spec #12, 4); kept across reconnections, so a resent one rings nothing
  let room = null; // the last viewers list, drawn as it is; kept across reconnections
  let bans = []; // this live's bans (kick-ban spec 3), as the server sends them
  let presence = initialPresence(); // what the log believes; changes become lines once they last
  let log = []; // newest first, { name, action, at }
  let inventory = null;
  let state = null;
  let config = null;
  let ended = false;
  let endedBy = null; // { label, text, closeTab }: the badge and line the end left
  let streamed = false; // this page has seen the live on air: Paused, not Ready, and Start reads Resume (kept on reload)
  let warnings = [];
  let rejected = null;
  let advice = null; // the last host count
  let ingest = null; // the host count's ingest as its line
  let serverInfo = null; // the host count's server part (live-diagnostics spec 5.3)
  let upstream = null; // the host count's upstream (freeze-causes spec 5); the room's notes defer to it
  let replay = null; // the last replay_result, { message, ok }
  const replayLine = (r) => ({ message: r.message, ok: r.ok === true });
  let online = false; // the page's control socket: open from hello_ok to its close; a click while down would vanish
  let stats = null; // the last stats message with its arrival time; forgotten off air and with the socket
  let thumb = null; // the last thumbnail with its arrival time (spec 2026-10-09-host-thumbnail 6); forgotten with the socket

  // The cards whose buttons send (Kick, Ban, Unban; Accept, Decline once a party arrived), drawn again when the socket opens or closes.
  const rows = () => ['room', 'bans', ...(party ? ['party'] : [])];
  // The page is over: never live again, whatever arrives.
  function finish(label, text, closeTab = false) {
    ended = true;
    endedBy = { label, text, closeTab };
  }

  const isLive = () => !ended && !!state?.connected && state.state === 'streaming';
  // Auto skips a codec some viewer can't decode, as the app does (spec 2026-10-08-auto-codec-by-audience 5).
  // Replay only has no Audience, whoever has the page open (`OnAir::target`).
  const heard = () => (config?.transmit === false ? null : advice);
  const allowed = () => allowedCodecs(inventoryCodecs(inventory), heard());
  // What Auto resolves to with this audience, for the form and the Auto option's label and advice. What goes on air the App decides (ADR 0001): currentCodec reads state.codec then.
  const autoCodec = () => effectiveCodec('auto', allowed());
  // While streaming the advice is about the codec on air; before Start, about the form's codec.
  function currentCodec() {
    if ((state?.state === 'streaming' || state?.state === 'replay') && state.codec) return state.codec;
    return config ? effectiveCodec(config.codec, allowed()) : null;
  }

  // With the lists in hand there is always a config, and its codec is one they offer.
  function settleConfig() {
    if (!inventory) return;
    if (!config) {
      config = {
        source: { type: 'monitor', index: 0 }, codec: 'auto', resolution: 1080, fps: 60,
        bitrateKbps: autoBitrate(autoCodec(), 1080, 60), bitrateFromTable: true, lowerBitrate: true, microphone: false, exclusions: [], transport: 'server',
      };
    }
    if (!['auto', ...inventoryCodecs(inventory)].includes(config.codec)) {
      config = { ...config, codec: 'auto', bitrateKbps: autoBitrate(autoCodec(), config.resolution, config.fps), bitrateFromTable: true };
    }
  }

  function receiveState(m) {
    const wasLive = isLive();
    state = m;
    if (m.state === 'streaming') streamed = true;
    // The stream went off air: whoever watches comes back with it, which is no news.
    if (wasLive && !isLive()) presence = offAir(presence, room);
    if (!isLive()) stats = null;
    rejected = null;
    warnings = m.warnings ?? [];
    const form = !!m.config && !sameConfig(m.config, config);
    if (form) {
      config = m.config;
      settleConfig();
    }
    return { ...NOTHING, draw: [...(form ? ['form'] : []), ...(config && inventory ? ['encoder'] : []), 'status', 'start', 'warnings', 'replay', 'previewToggle', 'groups', 'preview', 'stats', 'thumb'] };
  }

  function receiveCount(m) {
    ingest = m.ingestMbps == null ? '—' : `${m.ingestMbps.toFixed(1)} Mbit/s`;
    serverInfo = m.server;
    const blamed = !!upstream; // the room's notes only depend on whether one is set
    upstream = m.upstream ?? null; // an older live-control sends none
    advice = m;
    return { ...NOTHING, draw: ['count', ...(!!upstream !== blamed ? ['room'] : []), 'stats', 'codecs', 'warnings'] };
  }

  // A room change becomes a log line once it lasted presence.js GRACE_MS: on each list and every second
  // (tick), so a change nobody followed up still lands.
  function settleRoom(now) {
    if (!room) return NOTHING;
    const r = settle(presence, room, isLive(), now);
    presence = r.presence;
    const chime = r.chime == null ? null : r.chime ? 'joined' : 'left';
    if (r.lines.length === 0) return { ...NOTHING, chime };
    log = appendLog(log, r.lines);
    const newest = r.lines.at(-1);
    return { chime, news: `${newest.name} ${newest.action}`, draw: ['room'] }; // the log itself is rebuilt, not announced
  }

  function receiveAnnounce(m) {
    // A message that differs only in `call` is no link event: it must not close "Change" or wipe a note.
    // One identical to the last still is (a login again with the same account).
    const callOnly = !!announce && JSON.stringify(m.call) !== JSON.stringify(announce.call)
      && JSON.stringify({ ...m, call: null }) === JSON.stringify({ ...announce, call: null });
    if (!callOnly) {
      if (m.link?.status === 'linked') link.note = null;
      // After "Change", a login's `linked` follows the old one.
      if (m.link?.status === 'linked' && (announce?.link?.status !== 'linked' || link.loggingIn)) link.changing = link.loggingIn = false;
      if (m.link?.status === 'failed') link.loggingIn = false;
    }
    announce = m;
  }

  return {
    get announce() { return announce; },
    link,
    get party() { return party; },
    get room() { return room; },
    get bans() { return bans; },
    get log() { return log; },
    get inventory() { return inventory; },
    get state() { return state; },
    get config() { return config; },
    get ended() { return ended; },
    get streamed() { return streamed; },
    get warnings() { return warnings; },
    get rejected() { return rejected; },
    get advice() { return advice; },
    get watching() { return advice?.watching; },
    get ingest() { return ingest; },
    get serverInfo() { return serverInfo; },
    get upstream() { return upstream; },
    get replay() { return replay; },
    get live() { return isLive(); }, // streaming with the app connected
    get stats() { return stats; },
    get thumb() { return thumb; },
    get closesTab() { return endedBy?.closeTab === true; }, // the app closed, or opened a new tab for its new live
    autoCodec,
    currentCodec,

    // The warning lines, each a list of parts as adviceLines makes them: the refusal, the app's, the advice.
    warningLines() {
      const streaming = state?.state === 'streaming' && !!state.codec;
      return [
        ...(rejected ? [[rejected]] : []),
        ...warnings.map((w) => [w]),
        ...adviceLines(heard(), currentCodec(), streaming, config?.codec === 'auto' ? autoCodec() : null, state?.config?.transport ?? 'server'),
      ];
    },

    // The state line and the badge, { badge, label, text, log }: badge is the badge's data-state (style.css),
    // log the FFmpeg log behind an error (errorView). null before the first state.
    status() {
      if (ended) return { badge: 'ended', label: endedBy.label, text: endedBy.text, log: null };
      if (!online) return { ...RECONNECTING, text: 'Server connection lost. Reconnecting…' };
      if (!state) return null;
      if (!state.connected) return { ...RECONNECTING, text: 'The app lost connection. Waiting for it to return…' };
      // Before the first Start the session is `stopped` too: Ready, not Paused.
      const stopped = streamed ? 'Paused. Click Resume.' : 'Ready. Click Start.';
      let text = { stopped, replay: 'Replay active', streaming: 'Streaming', restarting: 'Restarting…', error: 'Error' }[state.state];
      if (state.state === 'streaming' && state.codec) text += ` in ${CODEC_NAMES[state.codec]}`;
      const error = errorView(state.message);
      if (error.text) text += `: ${error.text}`;
      const label = { streaming: 'Live', replay: 'Replay active', stopped: streamed ? 'Paused' : 'Ready', restarting: 'Restarting', error: 'Error' }[state.state];
      return { badge: state.state === 'streaming' ? 'live' : state.state, label, text, log: error.log };
    },

    // The start button's label: Start until the Stream first ran in this Live, Resume from then on
    // (the `stop` button reads Pause: it ends the Stream and keeps the Live and its link).
    startLabel() {
      return streamed ? 'Resume' : 'Start';
    },

    // Which host controls are enabled, from the socket, the app and its state, the form and the lists.
    // page.js only sets `.disabled` from it.
    controls() {
      const connected = !ended && !!state?.connected; // ended: the Start row is gone with the form
      const running = state?.state === 'streaming' || state?.state === 'replay';
      const locked = lockedBox(config, state);
      return {
        start: online && connected && !running && !startBlocker(config, inventory),
        stop: online && connected && !!state && state.state !== 'stopped',
        quit: online && connected, // End stream
        saveReplay: canSaveReplay(state, connected),
        clipsFolder: connected,
        transmit: locked !== 'transmit', // the Transmit and Replay boxes: the only one on stays on while FFmpeg runs
        replay: locked !== 'replay',
        rowActions: online, // Kick, Ban, Unban, Accept and Decline (kick-ban spec 5.2)
      };
    },

    // A control message, { chime, news, draw }; null for a type this model doesn't hold.
    receive(m, { now }) {
      if (m.type === 'hello_ok') {
        online = true;
        // The rows' buttons come back now; the session's state follows and draws the Start row.
        return { ...NOTHING, draw: rows() };
      }
      if (m.type === 'state') return receiveState(m);
      if (m.type === 'count') return receiveCount(m);
      if (m.type === 'inventory') {
        inventory = m;
        settleConfig();
        return { ...NOTHING, draw: ['form', 'warnings'] };
      }
      if (m.type === 'rejected') {
        rejected = m.message;
        if (state?.config) config = state.config; // the app never saw it: show what it has
        settleConfig();
        return { ...NOTHING, draw: ['formAgain', 'warnings'] };
      }
      if (m.type === 'announce_state') {
        receiveAnnounce(m);
        return { ...NOTHING, draw: ['announce'] };
      }
      if (m.type === 'party') {
        // A request that wasn't there before rings the Chime (Party spec #12, Q16).
        const ring = newRequests(party, m).length > 0;
        party = m;
        return { ...NOTHING, chime: ring ? 'joined' : null, draw: ['party'] };
      }
      if (m.type === 'viewers') {
        room = m.viewers;
        return { ...settleRoom(now), draw: ['room'] };
      }
      if (m.type === 'replay_result') {
        replay = replayLine(m);
        return { ...NOTHING, draw: ['replayResult'] };
      }
      if (m.type === 'bans') {
        bans = m.bans;
        return { ...NOTHING, draw: ['bans'] };
      }
      if (m.type === 'stats') {
        stats = { message: m, at: now };
        return { ...NOTHING, draw: ['stats'] };
      }
      if (m.type === 'thumbnail') {
        thumb = { message: m, at: now };
        return { ...NOTHING, draw: ['thumb'] };
      }
      if (m.type === 'ended') {
        if (ended) return NOTHING;
        const closeTab = m.reason === 'app_closed' || m.reason === 'replaced';
        finish('Ended', closeTab ? `${REASONS[m.reason]} You can close this tab.` : REASONS[m.reason] ?? 'Stream ended.', closeTab);
        return { ...NOTHING, draw: ENDED };
      }
      if (m.type === 'kicked') {
        // kick-ban spec 5.2: live-control did it, on every host page; the tabs leaving is no news afterwards.
        for (const tab of m.ids) presence = removed(presence, tab);
        const action = m.ban ? 'was banned' : 'was kicked';
        log = appendLog(log, [{ name: m.name, action, at: now }]);
        return { ...NOTHING, news: `${m.name} ${action}`, draw: ['room'] };
      }
      return null;
    },

    // The control socket closed with `code` (page.js handles a refused key first): every control that sends
    // is off. { reconnect } says whether the page tries again: not once it ended, nor for a live that's gone.
    closed(code) {
      online = false;
      stats = thumb = null; // room and presence stay: viewers reconnecting too are no news (presence.js)
      if (ended) return { ...NOTHING, draw: rows(), reconnect: false };
      if (code === 1000 || code === 4404) {
        finish('Offline', 'Stream ended or invalid link.');
        return { ...NOTHING, draw: [...rows(), ...ENDED], reconnect: false };
      }
      return { ...NOTHING, draw: [...rows(), 'start', 'status', 'stats', 'thumb'], reconnect: true };
    },

    tick({ now }) {
      return settleRoom(now);
    },

    // The host changed the form (`updated`: what it reads now; typed: the change was to Bitrate).
    // { refused, note } leaves the config alone; { refused: null, configure } is what goes to the app:
    // the form as it was, even when its codec just left the lists and the config went back to Auto.
    edit(updated, typed) {
      if (updated.advanced && advancedProblem(updated.advanced)) return { refused: 'keyframe', note: 'Only 1 to 10 s: kept the previous value.' };
      const next = { ...updated, bitrateKbps: typed ? updated.bitrateKbps : nextBitrate(config, updated, config.bitrateKbps, allowed()), bitrateFromTable: nextFromTable(config, updated, typed, allowed()) };
      if (!validateBitrate(next.bitrateKbps)) return { refused: 'bitrate', note: 'Only 1 to 16 Mbit/s: kept the previous value.' };
      config = next;
      settleConfig();
      return { refused: null, configure: next };
    },

    // What a reload of this tab keeps until the live ends (Rafael 2026-11-19): the log, that it went
    // on air, the last replay line, who comes back with the stream (off air everyone reads not
    // watching, so the first list can't tell) and the tabs kicked whose socket may still linger (their
    // leaving is no news). The rest of the presence isn't kept: that first list is its baseline again.
    saved() {
      return { log, streamed, replay, back: [...presence.back], removed: [...presence.removed] };
    },
    restore(saved) {
      const line = (l) => typeof l?.name === 'string' && typeof l.action === 'string' && Number.isFinite(l.at);
      if (Array.isArray(saved?.log)) log = saved.log.filter(line).slice(0, MAX_LOG);
      streamed = saved?.streamed === true;
      if (typeof saved?.replay?.message === 'string') replay = replayLine(saved.replay);
      const ids = (list) => new Set(Array.isArray(list) ? list.filter((id) => typeof id === 'string') : []);
      presence = { ...presence, back: ids(saved?.back), removed: ids(saved?.removed) };
    },

    changeLink() {
      link.changing = true;
    },
    loginOpened() {
      link.note = null;
      link.loggingIn = true;
    },
    linkProblem(note) {
      link.note = note;
    },
  };
}
