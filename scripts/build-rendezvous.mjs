// Builds the Rendezvous page (issue #33): the Viewer page as a static site that GitHub Pages serves
// under the repo's subpath (https://<owner>.github.io/<repo>/). The Punched path's link points at
// it, with the Link secret and the room key in the fragment.
//
//   node scripts/build-rendezvous.mjs [--out <dir>] [--relays <url>,<url>…]
//
// <dir> (default build/rendezvous) gets index.html and static/ with every file of server/public,
// all of them named by relative paths: nothing only works at a server's root. --relays replaces the
// built-in Nostr relays of static/rendezvous.json (the Windows e2e names a local one); the
// published page keeps the built-in ones, which the App reads too. The Pages workflow
// (.github/workflows/rendezvous-pages.yml) runs it.
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const PUBLIC = fileURLToPath(new URL('../server/public/', import.meta.url));

// index.html for the Rendezvous: its files under static/ relative to the page, and marked so page.js
// takes the secret and the key from the fragment and signals over the relays.
export function rendezvousHtml(html, relays) {
  const out = html.replaceAll('"/static/', '"static/').replace('<html lang="en">', '<html lang="en" data-rendezvous>');
  if (!out.includes('data-rendezvous')) throw new Error('index.html has no <html lang="en">');
  // The App's policy for this page (app-core/src/local.rs `policy`), with the relays in place of its
  // socket; Pages sends no headers of ours, and a <meta> can't hold frame-ancestors.
  const policy = `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self' ${relays.map((r) => new URL(r).origin).join(' ')}; base-uri 'none'; form-action 'none'`;
  // No address of the page goes to another site, the fragment included.
  return out.replace('<meta charset="utf-8">', `<meta charset="utf-8">\n<meta http-equiv="Content-Security-Policy" content="${policy}">\n<meta name="referrer" content="no-referrer">`);
}

export function build(out, relays) {
  rmSync(out, { recursive: true, force: true });
  mkdirSync(join(out, 'static'), { recursive: true });
  for (const name of readdirSync(PUBLIC)) {
    if (name !== 'index.html') cpSync(join(PUBLIC, name), join(out, 'static', name));
  }
  const config = JSON.parse(readFileSync(join(PUBLIC, 'rendezvous.json'), 'utf8'));
  writeFileSync(join(out, 'index.html'), rendezvousHtml(readFileSync(join(PUBLIC, 'index.html'), 'utf8'), relays ?? config.relays));
  if (relays) {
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
}
