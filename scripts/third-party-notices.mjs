// Third-party notices (issue #24): writes THIRD-PARTY-NOTICES.md from app/Cargo.lock and the repo's
// pins of what ships next to the App. The same lockfile and pins give the same bytes (on Linux: see
// build-only below).
// Run from the repo root, with cargo on PATH (it reads the crates' own packages):
//   node scripts/third-party-notices.mjs          rewrites THIRD-PARTY-NOTICES.md
//   node scripts/third-party-notices.mjs --check  fails when THIRD-PARTY-NOTICES.md is out of date
//
// Crates: the App's one target (x86_64-pc-windows-msvc) with the features app/Cargo.toml asks for.
// Shipped is what live6ix-open.exe links: its normal dependencies, not through a proc-macro. Build-only
// is the rest outside dev-dependencies (build scripts, proc-macros, slint-build's compiler): listed,
// their texts left out; cargo tree resolves build scripts' dependencies for the machine it runs on,
// so the suite's Linux host gives the committed file, and any other OS checks all but that list. Each shipped crate gives every license,
// notice and copyright file its package carries, and those app/notices/sources.txt adds; each text
// appears once.
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, readdirSync, existsSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { dirname, join } from 'node:path';

const OUT = 'THIRD-PARTY-NOTICES.md';
const TARGET = 'x86_64-pc-windows-msvc';
const ICON = 'app/assets/livesix.png';
const NOTICES = 'app/notices';
const LICENSE_FILE = /^(licen[cs]e|copying|notice|copyright)([-._].*)?$/i;
const SKIP_DIRS = new Set(['tests', 'benches', 'examples', 'testdata']);

const fail = msg => { console.error(msg); process.exit(1); };

const cargo = (...args) => execFileSync('cargo', [...args, '--locked', '--manifest-path', 'app/Cargo.toml'],
  { encoding: 'utf8', maxBuffer: 1 << 28 });
// cargo metadata for each package's folder and license; cargo tree for which ones the App's
// features and target pull in, as the build resolves them (cargo metadata unifies features).
const meta = JSON.parse(cargo('metadata', '--format-version', '1', '--filter-platform', TARGET));
const pkgs = new Map(meta.packages.filter(p => p.source !== null).map(p => [`${p.name} v${p.version}`, p]));
const tree = edges => new Set(cargo('tree', '--target', TARGET, '-e', edges, '--prefix', 'none', '-f', '{p}')
  .split('\n').map(l => l.replace(/ \(.*$/, '').trim()).filter(k => pkgs.has(k)));
const shipped = [...tree('normal,no-proc-macro')];
const buildOnly = [...tree('normal,build')].filter(k => !shipped.includes(k));

// Byte order, not the locale's, so every machine sorts alike.
const cmp = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
const byName = (a, b) => cmp(a.name, b.name) || cmp(a.version, b.version);
const list = keys => keys.map(k => pkgs.get(k)).sort(byName);
const text = f => readFileSync(f, 'utf8').replace(/\r\n?/g, '\n').replace(/[ \t]+$/gm, '').trim();

// Every license, notice and copyright file under root and all of a LICENSES/ folder, in any folder
// (the C sources a crate vendors, such as aws-lc's and ring's third_party/, carry their own) but
// tests, benches, examples and testdata; not a minisign signature of one.
const licenseFiles = (root, rel = '') => readdirSync(join(root, rel), { withFileTypes: true }).flatMap(e => {
  const f = rel ? `${rel}/${e.name}` : e.name;
  if (e.isDirectory()) return SKIP_DIRS.has(e.name) ? [] : licenseFiles(root, f);
  return e.isFile() && !e.name.endsWith('.minisig') && (LICENSE_FILE.test(e.name) || /(^|\/)LICENSES$/.test(rel)) ? [f] : [];
}).sort(cmp);

// A crate's files: those of its package, and its license-file.
function files(p) {
  const root = dirname(p.manifest_path);
  const out = licenseFiles(root);
  if (p.license_file && !out.includes(p.license_file)) out.push(p.license_file);
  return [...new Set(out)].sort(cmp).map(f => ({ f, body: text(join(root, f)) }));
}

const texts = new Map(); // body -> what carries it
const carry = (body, who) => {
  if (!texts.has(body)) texts.set(body, []);
  texts.get(body).push(who);
};
const sha256 = b => createHash('sha256').update(b).digest('hex');
// A pins file's lines: URL, SHA-256, file.
const pinLines = f => readFileSync(f, 'utf8').split('\n').map(l => l.trim()).filter(l => /^https:/.test(l)).map(l => l.split(' '));

const ship = list(shipped);
// What app/notices/sources.txt adds, by the crate that ships it: its <name>-<version>.
const pinned = new Map();
for (const [url, sha, name] of pinLines(`${NOTICES}/sources.txt`)) {
  const file = `${NOTICES}/upstream/${name}`;
  const [owner, ...path] = name.split('/');
  if (!existsSync(file) || sha256(readFileSync(file)) !== sha) fail(`${file} is not the file ${url} it pins`);
  if (!ship.some(p => `${p.name}-${p.version}` === owner)) fail(`${file}: the App no longer ships ${owner}: drop it from ${NOTICES}/sources.txt, or trace it again`);
  const body = text(file);
  if (!pinned.has(owner)) pinned.set(owner, []);
  pinned.get(owner).push({ url, path: path.join('/'), body });
}
const missing = [];
for (const p of ship) {
  const found = files(p);
  const added = pinned.get(`${p.name}-${p.version}`) ?? [];
  if (!found.length && !added.length) missing.push(p);
  for (const { f, body } of found) carry(body, `${p.name} ${p.version} (${f})`);
  for (const { url, body } of added) carry(body, `${p.name} ${p.version} (${url})`);
}

// The pins of what ships next to the App.
const ffSources = pinLines('app/ffmpeg/sources.txt');
const ffRelease = readFileSync('app/ffmpeg/release.txt', 'utf8').trim();
const ffContainer = readFileSync('app/ffmpeg/container.txt', 'utf8').trim();
const ffPatches = readdirSync('app/ffmpeg').filter(f => f.endsWith('.patch')).sort();
const noble = readFileSync('server/public/rendezvous.js', 'utf8').match(/@noble\/secp256k1 (\S+) \(npm\)/)?.[1];
// The icon's original keeps its C2PA manifest (a caBX chunk); its derivatives carry none.
const icon = readFileSync(ICON);
if (!icon.includes('caBX') || !icon.includes('trainedAlgorithmicMedia')) fail(`${ICON} lost its C2PA manifest: restore the original (issue #24)`);
const slint = ship.find(p => p.name === 'slint');
if (!noble || !slint) fail('server/public/rendezvous.js no longer names its @noble/secp256k1 version, or slint is not shipped');
// Slint's badges: its own files, unchanged (CC-BY-ND-4.0), as its compiler package carries them; and
// shown on the README, for its license's section 2.
const slintCompiler = pkgs.get(`i-slint-compiler v${slint.version}`);
const readme = readFileSync('README.md', 'utf8');
for (const b of ['dark', 'light']) {
  const badge = `server/public/made-with-slint-${b}.svg`;
  const theirs = slintCompiler && join(dirname(slintCompiler.manifest_path), `widgets/common/MadeWithSlint-logo-${b}.svg`);
  if (!theirs || !existsSync(theirs) || !readFileSync(badge).equals(readFileSync(theirs))) fail(`${badge} is not Slint ${slint.version}'s badge, unchanged`);
  if (!readme.includes(`"${badge}"`)) fail(`README.md no longer shows ${badge}: Slint's license asks for it (section 2)`);
}
// The LICENSE of the npm package @noble/secp256k1, word for word.
const NOBLE_LICENSE = `The MIT License (MIT)

Copyright (c) 2019 Paul Miller (https://paulmillr.com)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the “Software”), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED “AS IS”, WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.`;

// A code fence longer than any run of backticks in body, so the text stays as written.
const fence = body => '`'.repeat(Math.max(3, ...(body.match(/`+/g) ?? []).map(r => r.length + 1)));
const table = ps => ['| Crate | Version | License (Cargo.toml) |', '| --- | --- | --- |',
  ...ps.map(p => `| ${p.name} | ${p.version} | ${p.license ?? `see ${p.license_file}`} |`)].join('\n');

const doc = `# Third-party notices

Generated by \`node scripts/third-party-notices.mjs\` from \`app/Cargo.lock\` and the pins in \`app/\` (\`app/notices/\` among them) and \`server/public/\`: do not edit by hand. Live6ix's own license is in [LICENSE.md](LICENSE.md) and [ADDITIONAL-PERMISSION.md](ADDITIONAL-PERMISSION.md); what follows keeps its own licenses.

## FFmpeg (\`ffmpeg.exe\`)

\`ffmpeg.exe\`, FFmpeg built for Windows x64 by \`app/ffmpeg/build.sh\` (release \`${ffRelease}\`), is licensed as a whole under the GNU LGPL version 2.1 or later, with no GPL component linked. \`app/ffmpeg/build.sh\` writes its \`LICENSE.txt\`: that license, then the notices of the libraries linked into it (opus, OpenH264, libvpl, the AMF headers, nv-codec-headers, the mingw-w64 runtime and winpthreads; GCC's runtime libraries carry the GCC Runtime Library Exception). \`app/ffmpeg/pack-source.sh\` makes its Corresponding Source. Its sources, as pinned by \`app/ffmpeg/sources.txt\`:

${ffSources.map(([url, sha]) => `- ${url} (SHA-256 \`${sha}\`)`).join('\n')}

Live6ix's patches to it, under the same license: ${ffPatches.map(f => `\`app/ffmpeg/${f}\``).join(', ')}. It is built in \`${ffContainer}\`.

## Slint

The App's window uses Slint ${slint.version} (\`${slint.license}\`), under the Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0, whose text its crates carry below (\`LICENSES/LicenseRef-Slint-Royalty-free-2.0.md\`). Its section 2 asks for an attribution: the AboutSlint widget in an About screen, or the Slint attribution badge on a public web page, preferably where the App's binaries are downloaded. The badges, \`server/public/made-with-slint-dark.svg\` and \`server/public/made-with-slint-light.svg\`, are Copyright © SixtyFPS GmbH, under CC-BY-ND-4.0 (https://creativecommons.org/licenses/by-nd/4.0/; Slint's \`REUSE.toml\`, \`MadeWithSlint-*\`), unchanged from Slint ${slint.version}'s \`MadeWithSlint-logo-dark.svg\` and \`MadeWithSlint-logo-light.svg\` (in \`logo/\` of its repository, and in \`widgets/common/\` of the \`i-slint-compiler\` package, which this script compares them with). The repository's front page, \`README.md\`, shows the badge, linked to https://slint.dev, for section 2; Slint prefers it also where the App's binaries are downloaded, a page that does not exist yet (#40).

## noble-secp256k1

\`server/public/noble-secp256k1.js\` is @noble/secp256k1 ${noble} (npm), its \`index.js\` unchanged, under the MIT License of that package's \`LICENSE\`:

\`\`\`text
${NOBLE_LICENSE}
\`\`\`

## The icon

\`${ICON}\` was generated with OpenAI's gpt-image on 2026-10-09 (OpenAI Media Service API), as its C2PA manifest says; the file keeps that manifest, and this script fails if it goes. Its other sizes, \`app/assets/livesix.ico\` and \`app-core/assets/livesix-256.png\`, and the page images \`server/public/favicon-32.png\`, \`server/public/favicon-48.png\` and \`server/public/apple-touch-icon.png\` carry no manifest.

## Rust crates linked into live6ix-open.exe

${ship.length} crates, for ${TARGET}.

${table(ship)}

Where a crate's package leaves out license or notice files its sources carry, they come from those sources, as \`${NOTICES}/sources.txt\` pins them: the crate's repository at the commit the package was published from, and, for aws-lc-sys, the AWS-LC it vendors at the commit aws-lc-rs pins (AWS-LC's NOTICE, and the license files of its jitterentropy and s2n-bignum code).

## Rust crates used only to build it

${buildOnly.length} crates: build scripts, proc-macros and the Slint compiler, with build scripts' dependencies as resolved on Linux. None of their code ships, so their texts are left out.

${table(list(buildOnly))}

## Not covered yet

Open items of issue #24, named here rather than guessed:

- The origin of \`server/public/og.png\` is not recorded: it came with live6ix's snapshot (#23), with no history and no metadata.
- Shipped crates that carry no license file, here or in their sources, so their texts are not here:

${missing.map(p => `  - ${p.name} ${p.version}: ${p.license}`).join('\n') || '  - None.'}

## License texts and notices

Each text once, after what carries it.
${[...texts].sort((a, b) => cmp(a[1][0], b[1][0])).map(([body, who]) =>
  `\n### ${who[0]}${who.length > 1 ? ` and ${who.length - 1} more` : ''}\n\n${who.map(w => `- ${w}`).join('\n')}\n\n${fence(body)}text\n${body}\n${fence(body)}\n`).join('')}`;

// The committed file is Linux's. Elsewhere the build-only list comes out different: --check leaves it out, and a
// rewrite keeps the committed one.
const LINUX = process.platform === 'linux';
const BUILD_ONLY = /(?<=\n## Rust crates used only to build it\n)[\s\S]*?(?=\n## Not covered yet\n)/;
const committed = existsSync(OUT) ? readFileSync(OUT, 'utf8').replace(/\r\n/g, '\n') : '';
const kept = committed.match(BUILD_ONLY)?.[0];
if (!LINUX && kept === undefined) fail(`${OUT} is missing or has no build-only list, which only Linux writes: restore it from git first`);
const here = LINUX ? doc : doc.replace(BUILD_ONLY, () => kept);
const lists = LINUX ? `${buildOnly.length} build-only` : 'the build-only list is checked on Linux only';
if (process.argv.includes('--check')) {
  if (committed !== here) fail(`${OUT} is out of date: run node scripts/third-party-notices.mjs`);
  console.log(`${OUT}: up to date (${ship.length} crates shipped, ${lists})`);
} else {
  writeFileSync(OUT, here);
  console.log(`${OUT}: written (${ship.length} crates shipped, ${lists})`);
  if (!LINUX) console.log('After a change to the crates, run it on Linux too: the build-only list was kept as committed.');
}
