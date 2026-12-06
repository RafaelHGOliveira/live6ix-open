// Third-party notices (issue #24): writes THIRD-PARTY-NOTICES.md from app/Cargo.lock and the repo's
// pins of what ships next to the App. The same lockfile and pins give the same bytes.
// Run from the repo root, with cargo on PATH (it reads the crates' own packages):
//   node scripts/third-party-notices.mjs          rewrites THIRD-PARTY-NOTICES.md
//   node scripts/third-party-notices.mjs --check  fails when THIRD-PARTY-NOTICES.md is out of date
//
// Crates: the App's one target (x86_64-pc-windows-msvc) with the features app/Cargo.toml asks for.
// Shipped is what Live6ix.exe links: its normal dependencies, not through a proc-macro. Build-only
// is the rest outside dev-dependencies (build scripts, proc-macros, slint-build's compiler): listed,
// their texts left out; cargo tree resolves build scripts' dependencies for the machine it runs on,
// so the suite's Linux host gives the committed file. Each shipped crate gives every license,
// notice and copyright file its package carries, each text once.
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, readdirSync, existsSync } from 'node:fs';
import { dirname, join } from 'node:path';

const OUT = 'THIRD-PARTY-NOTICES.md';
const TARGET = 'x86_64-pc-windows-msvc';
const ICON = 'app/assets/livesix.png';
const LICENSE_FILE = /^(licen[cs]e|copying|notice|copyright)([-._].*)?$/i;
const SKIP_DIRS = new Set(['tests', 'benches', 'examples']);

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

// Every license, notice and copyright file of a crate's package and all of a LICENSES/ folder, in any
// folder (the C sources it vendors, such as aws-lc's and ring's third_party/, carry their own) but
// its tests, benches and examples; and its license-file.
function files(p) {
  const root = dirname(p.manifest_path);
  const walk = rel => readdirSync(join(root, rel), { withFileTypes: true }).flatMap(e => {
    const f = rel ? `${rel}/${e.name}` : e.name;
    if (e.isDirectory()) return SKIP_DIRS.has(e.name) ? [] : walk(f);
    return e.isFile() && (LICENSE_FILE.test(e.name) || /(^|\/)LICENSES$/.test(rel)) ? [f] : [];
  });
  const out = walk('');
  if (p.license_file && !out.includes(p.license_file)) out.push(p.license_file);
  return [...new Set(out)].sort(cmp).map(f => ({ f, body: text(join(root, f)) }));
}

const ship = list(shipped);
const texts = new Map(); // body -> crates that carry it
const missing = [];
for (const p of ship) {
  const found = files(p);
  if (!found.length) missing.push(p);
  for (const { f, body } of found) {
    if (!texts.has(body)) texts.set(body, []);
    texts.get(body).push(`${p.name} ${p.version} (${f})`);
  }
}

// The pins of what ships next to the App.
const mediamtx = JSON.parse(readFileSync('app/mediamtx.json', 'utf8'));
const ffSources = readFileSync('app/ffmpeg/sources.txt', 'utf8').split('\n').filter(l => /^https:/.test(l)).map(l => l.split(' '));
const ffRelease = readFileSync('app/ffmpeg/release.txt', 'utf8').trim();
const ffContainer = readFileSync('app/ffmpeg/container.txt', 'utf8').trim();
const ffPatches = readdirSync('app/ffmpeg').filter(f => f.endsWith('.patch')).sort();
const noble = readFileSync('server/public/rendezvous.js', 'utf8').match(/@noble\/secp256k1 (\S+) \(npm\)/)?.[1];
// The icon's original keeps its C2PA manifest (a caBX chunk); its derivatives carry none.
const icon = readFileSync(ICON);
if (!icon.includes('caBX') || !icon.includes('trainedAlgorithmicMedia')) {
  console.error(`${ICON} lost its C2PA manifest: restore the original (issue #24)`);
  process.exit(1);
}
const slint = ship.find(p => p.name === 'slint');
if (!noble || !slint) {
  console.error('server/public/rendezvous.js no longer names its @noble/secp256k1 version, or slint is not shipped');
  process.exit(1);
}
// The LICENSE of MediaMTX's zip (app/mediamtx.json), word for word.
const MEDIAMTX_LICENSE = `MIT License

Copyright (c) 2019 aler9

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;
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

const table = ps => ['| Crate | Version | License (Cargo.toml) |', '| --- | --- | --- |',
  ...ps.map(p => `| ${p.name} | ${p.version} | ${p.license ?? `see ${p.license_file}`} |`)].join('\n');

const doc = `# Third-party notices

Generated by \`node scripts/third-party-notices.mjs\` from \`app/Cargo.lock\` and the pins in \`app/\` and \`server/public/\`: do not edit by hand. Live6ix's own license is in [LICENSE.md](LICENSE.md) and [ADDITIONAL-PERMISSION.md](ADDITIONAL-PERMISSION.md); what follows keeps its own licenses.

## FFmpeg (\`ffmpeg.exe\`)

\`ffmpeg.exe\`, FFmpeg built for Windows x64 by \`app/ffmpeg/build.sh\` (release \`${ffRelease}\`), is licensed as a whole under the GNU GPL version 3 or later. \`app/ffmpeg/build.sh\` writes its \`LICENSE.txt\`: that license, then the notices of the libraries linked into it (opus, libvpl, the AMF headers, nv-codec-headers, the mingw-w64 runtime and winpthreads; x264 is GPL v2 or later, and GCC's runtime libraries carry the GCC Runtime Library Exception). \`app/ffmpeg/pack-source.sh\` makes its Corresponding Source. Its sources, as pinned by \`app/ffmpeg/sources.txt\`:

${ffSources.map(([url, sha]) => `- ${url} (SHA-256 \`${sha}\`)`).join('\n')}

Live6ix's patches to it, under the same license: ${ffPatches.map(f => `\`app/ffmpeg/${f}\``).join(', ')}. It is built in \`${ffContainer}\`.

## MediaMTX (\`mediamtx.exe\`)

\`mediamtx.exe\` is MediaMTX ${mediamtx.version} by bluenviron, unchanged from the official asset \`${mediamtx.asset}\` (SHA-256 \`${mediamtx.sha256}\`, pinned in \`app/mediamtx.json\`), under the MIT License, as that zip's \`LICENSE\` says:

\`\`\`text
${MEDIAMTX_LICENSE}
\`\`\`

It is a Go program: the Go standard library and the Go modules compiled into it keep their own licenses, and its module information lists them (\`go version -m mediamtx.exe\`). Their texts are not in this file yet (see "Not covered yet" below).

## Slint

The App's window uses Slint ${slint.version} (\`${slint.license}\`), under the Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0, whose text its crates carry below (\`LICENSES/LicenseRef-Slint-Royalty-free-2.0.md\`). Its section 2 asks for an attribution: the AboutSlint widget in an About screen, or the Slint attribution badge on a public web page, preferably where the App's binaries are downloaded. The badges, \`server/public/made-with-slint-dark.svg\` and \`server/public/made-with-slint-light.svg\`, are Copyright © SixtyFPS GmbH, under CC-BY-ND-4.0 (https://creativecommons.org/licenses/by-nd/4.0/; Slint's \`REUSE.toml\`, \`MadeWithSlint-*\`). No page in this repo shows them yet and the App has no AboutSlint, so section 2 is not met yet (see "Not covered yet" below).

## noble-secp256k1

\`server/public/noble-secp256k1.js\` is @noble/secp256k1 ${noble} (npm), its \`index.js\` unchanged, under the MIT License of that package's \`LICENSE\`:

\`\`\`text
${NOBLE_LICENSE}
\`\`\`

## The icon

\`${ICON}\` was generated with OpenAI's gpt-image on 2026-10-09 (OpenAI Media Service API), as its C2PA manifest says; the file keeps that manifest, and this script fails if it goes. Its other sizes, \`app/assets/livesix.ico\` and \`app-core/assets/livesix-256.png\`, and the page images \`server/public/favicon-32.png\`, \`server/public/favicon-48.png\`, \`server/public/apple-touch-icon.png\` and \`server/public/og.png\` carry no manifest.

## Rust crates linked into Live6ix.exe

${ship.length} crates, for ${TARGET}.

${table(ship)}

## Rust crates used only to build it

${buildOnly.length} crates: build scripts, proc-macros and the Slint compiler, with build scripts' dependencies as resolved on Linux. None of their code ships, so their texts are left out.

${table(list(buildOnly))}

## Not covered yet

Open items of issue #24, named here rather than guessed:

- The Go standard library and the Go modules compiled into \`mediamtx.exe\`: their license texts (its module information lists them; prior research found \`github.com/cyphar/filepath-securejoin\` partly MPL-2.0).
- aws-lc-sys vendors jitterentropy (BSD-3-Clause) and s2n-bignum, whose own \`LICENSE\` files its package leaves out; \`aws-lc/LICENSE\` below names them.
- The Slint attribution of section 2: the badge on the page the App is downloaded from, or AboutSlint in the App.
- The origin of \`server/public/og.png\` is not recorded.
- Shipped crates whose package carries no license file, so their texts are not here:

${missing.length ? missing.map(p => `  - ${p.name} ${p.version}: ${p.license}`).join('\n') : '  - None.'}

## License texts and notices

Each text once, after the crates whose package carries it.
${[...texts].sort((a, b) => cmp(a[1][0], b[1][0])).map(([body, who]) =>
  `\n### ${who[0]}${who.length > 1 ? ` and ${who.length - 1} more` : ''}\n\n${who.map(w => `- ${w}`).join('\n')}\n\n\`\`\`text\n${body.replace(/```/g, "'''")}\n\`\`\`\n`).join('')}`;

if (process.argv.includes('--check')) {
  if (!existsSync(OUT) || readFileSync(OUT, 'utf8') !== doc) {
    console.error(`${OUT} is out of date: run node scripts/third-party-notices.mjs`);
    process.exit(1);
  }
  console.log(`${OUT}: up to date (${ship.length} crates shipped, ${buildOnly.length} build-only)`);
} else {
  writeFileSync(OUT, doc);
  console.log(`${OUT}: written (${ship.length} crates shipped, ${buildOnly.length} build-only)`);
}
