// Builds the Rendezvous page (issue #33): the Viewer page as a static site that GitHub Pages serves
// under the repo's subpath (https://<owner>.github.io/<repo>/). The Punched path's link points at
// it, with the Link secret and the room key in the fragment.
//
//   node scripts/build-rendezvous.mjs [--out <dir>] [--relays <url>,<url>…] [--manifest <version-windows.json>]
//
// <dir> (default build/rendezvous) gets index.html and static/ with every file of server/public,
// all of them named by relative paths: nothing only works at a server's root. --relays replaces the
// built-in Nostr relays of static/rendezvous.json (the Windows e2e names a local one); the
// published page keeps the built-in ones, which the App reads too. --manifest is the Update
// manifest of the `updates` branch (issue #64): it goes to the site's root, where the App reads it,
// only once the Release zip it names is public, so a draft's never reaches an App. The Pages
// workflow (.github/workflows/rendezvous-pages.yml) runs it.
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const PUBLIC = fileURLToPath(new URL('../server/public/', import.meta.url));
const RELEASES = 'https://github.com/RafaelHGOliveira/live6ix-open/releases';
export const MANIFEST = 'version-windows.json';

// The manifest `text`, when the zip it names is public on its release (one byte of it downloads);
// null for anything else: a draft, a missing release, no answer, not a manifest.
export async function liveManifest(text, get = fetch) {
  let m;
  try {
    m = JSON.parse(text);
  } catch {
    return null;
  }
  if (!/^\d+\.\d+\.\d+$/.test(`${m?.version}`) || typeof m.file !== 'string' || !/^[\w.-]+\.zip$/.test(m.file)) return null;
  const response = await get(`${RELEASES}/download/v${m.version}/${m.file}`, { headers: { Range: 'bytes=0-0' } }).catch(() => null);
  await response?.body?.cancel();
  return response?.ok ? text : null;
}

// index.html for the Rendezvous: its files under static/ relative to the page, and marked so page.js
// takes the secret and the key from the fragment and signals over the relays.
export function rendezvousHtml(html) {
  const out = html.replaceAll('"/static/', '"static/').replace('<html lang="en">', '<html lang="en" data-rendezvous>');
  if (!out.includes('data-rendezvous')) throw new Error('index.html has no <html lang="en">');
  // No address of the page goes to another site, the fragment included.
  return out.replace('<meta charset="utf-8">', '<meta charset="utf-8">\n<meta name="referrer" content="no-referrer">');
}

export function build(out, relays) {
  rmSync(out, { recursive: true, force: true });
  mkdirSync(join(out, 'static'), { recursive: true });
  for (const name of readdirSync(PUBLIC)) {
    if (name !== 'index.html') cpSync(join(PUBLIC, name), join(out, 'static', name));
  }
  writeFileSync(join(out, 'index.html'), rendezvousHtml(readFileSync(join(PUBLIC, 'index.html'), 'utf8')));
  if (relays) {
    const config = JSON.parse(readFileSync(join(PUBLIC, 'rendezvous.json'), 'utf8'));
    writeFileSync(join(out, 'static', 'rendezvous.json'), `${JSON.stringify({ ...config, relays }, null, 2)}\n`);
  }
  // Pages serves the files as they are: no Jekyll.
  writeFileSync(join(out, '.nojekyll'), '');
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const arg = (name) => { const i = args.indexOf(name); return i >= 0 ? args[i + 1] : undefined; };
  const out = resolve(arg('--out') ?? fileURLToPath(new URL('../build/rendezvous/', import.meta.url)));
  const relays = arg('--relays')?.split(',').filter(Boolean);
  build(out, relays);
  console.log(`Rendezvous page in ${out}`);
  const manifest = arg('--manifest');
  if (manifest) {
    const live = existsSync(manifest) ? await liveManifest(readFileSync(manifest, 'utf8')) : null;
    if (live) writeFileSync(join(out, MANIFEST), live);
    console.log(live ? `${MANIFEST}: ${JSON.parse(live).version}` : `${MANIFEST}: none (missing, or its zip isn't public yet)`);
  }
}
