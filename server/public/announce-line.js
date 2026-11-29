// The Discord announce on the host page (discord-announce spec 3.4, discord-mentions spec). Shared
// with the server (src/protocol.js), like names.js. `chat` is On.
export const ANNOUNCE_MODES = ['off', 'chat'];
export const ANNOUNCE_KEY = 'announce';

// The browser's saved choice, or null when it has none (nothing saved, unreadable, or a `dm`/`both`
// from before the discord-mentions spec): the page then sends nothing and the session's default,
// On, stands; a browser that never picked must not lock out another's saved Off (spec 3.4).
export function rememberedMode(storage) {
  try {
    const mode = storage?.getItem(ANNOUNCE_KEY);
    return ANNOUNCE_MODES.includes(mode) ? mode : null;
  } catch {
    return null;
  }
}

// The saved text channel's name when the bot lists it (discord-text-channel spec 3.3), else null.
const chosenName = (call) => call?.channels?.find((c) => c.id === call.chosen)?.name ?? null;

// The line under the selector, from announce_state. Channel names are Discord text: textContent only.
export function announceLine(a) {
  if (!a || a.mode === 'off') return '';
  if (a.status === 'idle') {
    const name = chosenName(a.call);
    return name
      ? `Announces in #${name} when the live starts, mentioning everyone in the call.`
      : "Announces in your call's chat when the live starts, mentioning everyone in the call.";
  }
  if (a.status === 'pending') return 'Announcing…';
  if (a.error === 'not_in_call') return 'You were not in a Discord call when it tried. Join one, then Try again.';
  if (a.error === 'bot_unavailable' || !a.chat) return 'Discord bot unavailable.';
  const text = a.chat.error === 'refused' ? `Discord refused the announce in #${a.chat.channel}`
    : a.chat.error ? `No permission to write in #${a.chat.channel}`
      : a.chat.in === 'text' ? `Announced in #${a.chat.channel}` : `Announced in #${a.chat.channel} chat`;
  return a.paused ? `${text} (paused)` : text;
}

// The line under the link form, from announce_state.link (spec 3.5).
export function linkLine(link) {
  if (!link) return '';
  if (link.status === 'linked') return `Linked as @${link.username}.`;
  if (link.error === 'login_failed') return 'Discord login failed.';
  return 'Discord bot unavailable.';
}

// The call the bot sees the broadcaster in (discord-call-status spec 3.3), from announce_state.call;
// as parts: strings, and { name, kind } for a name the page colors; [] hides the line. Channel and
// server names are Discord text: textContent only.
export function callLine(call) {
  if (!call) return [];
  if (call.status === 'in') return ['The bot sees you in ', { name: call.channel, kind: 'channel' }, ' (', { name: call.guild, kind: 'guild' }, ').'];
  if (call.status === 'none') return ['The bot doesn\'t see you in a call. Join a voice channel in a server the bot is in.'];
  return ['Can\'t reach the Discord bot.'];
}
