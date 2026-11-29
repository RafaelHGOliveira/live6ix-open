// Viewer display names (spec 3.3, 6). Used by the viewer page and by the server (src/protocol.js,
// src/rooms.js), like bitrate.js.
export const MAX_NAME = 40;
export const DEFAULT_NAME = 'Viewer';

// Control and format characters (Cc, Cf: line breaks, direction overrides, zero-width marks), the
// line and paragraph separators (Zl, Zp), other spaces (Zs) and the letters that draw as blank
// (Hangul fillers, blank Braille) become spaces, so a name can't reorder, break or hide the host
// page's text. Emoji joined with a zero-width joiner split into their parts: accepted.
const strip = (name) => name.replace(/[\p{Cc}\p{Cf}\p{Z}ᅟᅠㅤﾠ⠀]/gu, ' ').trim();

export function cleanName(name) {
  if (typeof name !== 'string') return DEFAULT_NAME;
  return strip(name) || DEFAULT_NAME;
}

// The name the viewer page sends: cleaned like the server does, so a blank-looking name falls back
// to the browser label and not to "Viewer", and cut to MAX_NAME without splitting a surrogate pair
// (a longer one would get the whole capabilities message refused).
export function viewerName(typed, label) {
  const name = strip(String(typed ?? '')) || label;
  if (name.length <= MAX_NAME) return name;
  const cut = name.slice(0, MAX_NAME);
  return /[\uD800-\uDBFF]$/.test(cut) ? cut.slice(0, -1) : cut;
}

// A name viewerName would replace with the label: Watch stays closed until there is a real one.
export const blankName = (typed) => !strip(String(typed ?? ''));

// First match wins: Edge and Chrome on iOS also say "Safari", Edge also says "Chrome".
const BROWSERS = [
  [/Edg(e|A|iOS)?\//, 'Edge'],
  [/Firefox\/|FxiOS\//, 'Firefox'],
  [/Chrome\/|CriOS\//, 'Chrome'],
  [/Version\/[\d.]+.*Safari\//, 'Safari'],
];
// iPhone and iPad say "like Mac OS X"; Android says "Linux".
const SYSTEMS = [
  [/iPhone/, 'iPhone'],
  [/iPad/, 'iPad'],
  [/Android/, 'Android'],
  [/Windows/, 'Windows'],
  [/CrOS/, 'ChromeOS'],
  [/Macintosh|Mac OS X/, 'macOS'],
  [/Linux/, 'Linux'],
];

// "Firefox on Windows", the name of a viewer who left the field empty.
export function clientLabel(userAgent) {
  const ua = String(userAgent ?? '');
  const browser = BROWSERS.find(([re]) => re.test(ua))?.[1];
  if (!browser) return 'Browser';
  const system = SYSTEMS.find(([re]) => re.test(ua))?.[1];
  return system ? `${browser} on ${system}` : browser;
}
