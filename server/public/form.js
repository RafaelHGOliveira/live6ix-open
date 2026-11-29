// Host form logic, kept pure for test/form.test.js. MAX_EXCLUSIONS is also the server's limit.
export const MAX_EXCLUSIONS = 200;
export const MAX_REPLAY_MINUTES = 10;
export const DEFAULT_REPLAY_MINUTES = 5;
export const DEFAULT_HOTKEY = 'Ctrl+Alt+R';

// What the Replay buffer holds at this Ceiling, video alone: 16 Mbit/s is about 120 MB a minute.
export function replayEstimate(kbps, minutes) {
  const mb = (kbps / 8 / 1000) * 60 * minutes;
  return mb < 1000 ? `${Math.round(mb)} MB` : `${(mb / 1000).toFixed(1)} GB`;
}

// The save button's use: Replay on the config the app runs, and a stream that feeds the buffer.
export const canSaveReplay = (state, connected) => connected && state?.config?.replay === true && state.state !== 'stopped';

// Transmit and Replay, any combination but both off; missing Transmit is on.
export const bothOff = (config) => config?.transmit === false && config.replay !== true;

// While FFmpeg runs the box that is the only one on stays on: both off can't be reached there.
export function lockedBox(config, state) {
  if (!state || ['stopped', 'error'].includes(state.state)) return null;
  if (config?.transmit === false) return 'replay';
  return config?.replay === true ? null : 'transmit';
}

// Why Auto-lower can't run (live-bitrate spec 8), '' when it can. It reads the relay's wait and changes the
// bitrate inside the running encoder (on air, or the one Auto picks). Transmit off counts only with Replay on:
// both off is no mode, and the page says so beside its boxes.
export function lowerBitrateBlock(config, encoder) {
  if (config?.transmit === false && config.replay) return 'Nothing is uploaded in Replay only: the bitrate stays.';
  if (config?.transport === 'direct') return 'No relay in P2P: nothing to measure.';
  return encoder && !encoder.reconfigures ? 'This encoder restarts to change the bitrate.' : '';
}

// One written form, as the app's `hotkey::parse` (both read docs/protocol/hotkey-cases.json).
const HOTKEY = /^(Ctrl\+)?(Alt\+)?(Shift\+)?(Meta\+)?([A-Z0-9]|F[1-9]|F1[0-2])$/;
export const validHotkey = (combo) => typeof combo === 'string' && HOTKEY.test(combo) && /(Ctrl|Alt|Meta)\+/.test(combo);

// A keydown as a combination; null while it isn't one yet (a modifier alone, a key the app doesn't take).
export function hotkeyFromEvent(e) {
  const key = /^Key([A-Z])$/.exec(e.code)?.[1] ?? /^Digit([0-9])$/.exec(e.code)?.[1] ?? /^F([1-9]|1[0-2])$/.exec(e.code)?.[0];
  if (!key) return null;
  const combo = `${e.ctrlKey ? 'Ctrl+' : ''}${e.altKey ? 'Alt+' : ''}${e.shiftKey ? 'Shift+' : ''}${e.metaKey ? 'Meta+' : ''}${key}`;
  return validHotkey(combo) ? combo : null;
}

// How the page shows it: `⌃⌥R` on the Mac, `Win` for Meta elsewhere.
export function hotkeyLabel(combo, mac) {
  if (!mac) return combo.replace('Meta+', 'Win+');
  return combo.replace('Ctrl+', '⌃').replace('Alt+', '⌥').replace('Shift+', '⇧').replace('Meta+', '⌘');
}

export const sourceValue = (source) => (source.type === 'monitor' ? `monitor:${source.index}` : `${source.type}:${source.id}`);

// "monitor:1", "window:0x…" or "game:lol" back to a source; anything else (the "pick a source" placeholder) is null.
export function parseSource(value) {
  const i = value.indexOf(':');
  const type = value.slice(0, i);
  const rest = value.slice(i + 1);
  if (type === 'monitor' && /^\d+$/.test(rest)) return { type: 'monitor', index: Number(rest) };
  if ((type === 'window' || type === 'game') && rest) return { type, id: rest };
  return null;
}

export function sourceAvailable(source, inventory) {
  if (!source || !inventory) return false;
  if (source.type === 'monitor') return inventory.monitors.some((m) => m.index === source.index);
  // A game is listed while one of its windows is open (issue #35); an older app sends no `games`.
  if (source.type === 'game') return (inventory.games ?? []).some((g) => g.id === source.id);
  return inventory.windows.some((w) => w.id === source.id);
}

// Rows of the exclusion list: running apps, then saved exclusions that aren't running now (still
// checked, so the next change doesn't drop them). Exe names compare without case, as on Windows.
export function exclusionRows(apps, exclusions) {
  const seen = new Set(apps.map((a) => a.exe.toLowerCase()));
  const saved = new Set(exclusions.map((e) => e.toLowerCase()));
  const rows = apps.map((a) => ({ exe: a.exe, name: a.name, checked: saved.has(a.exe.toLowerCase()), running: true }));
  for (const exe of exclusions) {
    if (seen.has(exe.toLowerCase())) continue;
    seen.add(exe.toLowerCase());
    rows.push({ exe, name: exe.replace(/\.exe$/i, ''), checked: true, running: false });
  }
  return rows;
}

// The microphone select (spec 2026-10-13-microphone-choice 5): Windows default, the listed
// devices, and a chosen one that isn't plugged in now (kept selected, so a change elsewhere
// doesn't drop it).
export const MIC_DEFAULT = 'Windows default';
export const MIC_DISCONNECTED = 'Chosen microphone (disconnected)';
export function micDeviceOptions(microphones, device) {
  const options = [{ value: '', label: MIC_DEFAULT }, ...microphones.map((m) => ({ value: m.id, label: m.name }))];
  if (device && !microphones.some((m) => m.id === device)) options.push({ value: device, label: MIC_DISCONNECTED });
  return options;
}
// What the page draws: the select shows while the microphone goes to the stream, for an app that
// lists microphones (not the Mac, not an older app).
export function micDeviceView(inventory, config) {
  const microphones = inventory?.microphones;
  return {
    hidden: !microphones || !config.microphone,
    options: micDeviceOptions(microphones ?? [], config.microphoneDevice),
    value: config.microphoneDevice ?? '',
  };
}
// What readForm sends: a hidden select still holds the choice; no list: keep the saved one.
export function micDeviceField(inventory, value) {
  if (!inventory?.microphones) return undefined;
  return value || null;
}

// App sound (spec #38): a window or game Source airs only that app's sound, and the exclusion list
// doesn't apply (disabled, kept saved). The app as { id, line }, named by the window's executable
// or the game's name, or null when the list applies, or isn't shown (no process loopback).
// `previous` is the last result: the app resolved for a Source stays while it is the Source, as the
// app keeps it on air (`OnAir::sound`), so a refresh that drops the window or closes the game, or
// lists the window under another executable, changes nothing.
export function appSound(source, inventory, previous = null) {
  if ((source?.type !== 'window' && source?.type !== 'game') || !inventory?.processLoopback) return null;
  const line = (app) => ({ id: source.id, line: `Only ${app}'s sound goes on air` });
  if (source.type === 'game') {
    // `games` lists open games only; a closed one is App sound too, unnamed until the page sees it
    // open (a reload while it is closed). The app keeps only games it knows as the Source.
    const name = (inventory.games ?? []).find((g) => g.id === source.id)?.name;
    if (name) return line(name);
    return previous?.id === source.id ? previous : line('the game');
  }
  if (previous?.id === source.id) return previous;
  const exe = inventory.windows.find((w) => w.id === source.id)?.exe;
  return exe ? line(exe) : null;
}

// The exclusions the form sends: the list's checked rows while it applies, else null, and
// formConfig keeps the saved list (no list on screen without process loopback; disabled under
// App sound).
export const listedExclusions = (inventory, app, checked) => (inventory?.processLoopback && !app ? checked : null);

export const bitrateField = (kbps) => String(kbps / 1000);
export const parseBitrate = (text) => Math.round(Number(text) * 1000);

// Config from the form's raw values. A source that isn't a valid choice keeps the current one, and
// `exclusions: null` (the list not in use) the current list.
export function formConfig(fields, current) {
  const advanced = advancedFromFields(fields.advanced);
  // No select (an app that lists no microphones): the device stays as it was.
  const device = fields.microphoneDevice === undefined ? current.microphoneDevice : fields.microphoneDevice;
  return {
    source: parseSource(fields.source) ?? current.source,
    codec: fields.codec,
    resolution: Number(fields.resolution),
    fps: Number(fields.fps),
    bitrateKbps: parseBitrate(fields.bitrate),
    lowerBitrate: fields.lowerBitrate !== false,
    microphone: fields.microphone,
    ...(device ? { microphoneDevice: device } : {}),
    exclusions: (fields.exclusions ?? current.exclusions).slice(0, MAX_EXCLUSIONS),
    transport: fields.transport === 'direct' ? 'direct' : 'server',
    ...(advanced ? { advanced } : {}),
    // Off and 5 minutes aren't written, as the app doesn't: an app without Replay never hears of them.
    ...(fields.replay ? { replay: true } : {}),
    ...(fields.transmit === false ? { transmit: false } : {}), // on isn't written either
    ...(Number(fields.replayMinutes ?? DEFAULT_REPLAY_MINUTES) !== DEFAULT_REPLAY_MINUTES ? { replayMinutes: Number(fields.replayMinutes) } : {}),
    ...((fields.replayHotkey ?? DEFAULT_HOTKEY) !== DEFAULT_HOTKEY ? { replayHotkey: fields.replayHotkey } : {}),
  };
}

export const BOTH_OFF = 'Turn on Transmit or Replay to start.';

// Why Start can't be pressed with this config, or null.
export function startBlocker(config, inventory) {
  if (!config || !inventory) return 'Waiting for the app\'s lists.';
  if (bothOff(config)) return BOTH_OFF;
  if (sourceAvailable(config.source, inventory)) return null;
  return {
    window: 'The selected window is no longer open. Pick a screen or window.',
    game: 'The selected game is not open. Open it, or pick a screen or window.',
  }[config.source.type] ?? 'The selected screen is not connected. Pick a screen or window.';
}

const canonical = (c) => JSON.stringify([
  c.source.type, c.source.index ?? c.source.id, c.codec, c.resolution, c.fps, c.bitrateKbps, c.bitrateFromTable === true, c.microphone, c.exclusions, c.transport ?? 'server', advancedFromFields(advancedFields(c.advanced)) ?? null,
  c.lowerBitrate !== false, // missing (an older app or saved config) is on
  c.replay === true, c.replayMinutes ?? DEFAULT_REPLAY_MINUTES, c.replayHotkey ?? DEFAULT_HOTKEY, // missing: off, 5 minutes, the default
  c.transmit !== false, // missing is on
  c.microphoneDevice || null,
]);

export const sameConfig = (a, b) => !!a && !!b && canonical(a) === canonical(b);

// The Advanced section (spec 2026-10-11-advanced-encoder 3): defaults are today's flags.
export const ADVANCED_DEFAULTS = Object.freeze({ preset: 'p4', tune: 'll', spatialAq: false, multipass: 'off', keyframeSec: 2 });
const PRESETS = ['p1', 'p2', 'p3', 'p4', 'p5', 'p6', 'p7'];

// null when valid; every field required.
export function advancedProblem(a) {
  const ok = !!a && typeof a === 'object' && PRESETS.includes(a.preset) && ['ll', 'ull'].includes(a.tune)
    && typeof a.spatialAq === 'boolean' && ['off', 'qres', 'fullres'].includes(a.multipass)
    && Number.isInteger(a.keyframeSec) && a.keyframeSec >= 1 && a.keyframeSec <= 10;
  return ok ? null : 'invalid advanced settings';
}

// The section's controls as raw values (select strings, checkbox boolean), defaults when missing.
export function advancedFields(advanced) {
  const a = advanced ?? ADVANCED_DEFAULTS;
  return { preset: a.preset, tune: a.tune, spatialAq: a.spatialAq, multipass: a.multipass, keyframeSec: String(a.keyframeSec) };
}

// The controls back to config.advanced; undefined when every value is the default (nothing to send).
export function advancedFromFields(raw) {
  if (!raw) return undefined;
  const a = { preset: raw.preset, tune: raw.tune, spatialAq: raw.spatialAq === true, multipass: raw.multipass, keyframeSec: Number(raw.keyframeSec) };
  return Object.keys(ADVANCED_DEFAULTS).every((k) => a[k] === ADVANCED_DEFAULTS[k]) ? undefined : a;
}
