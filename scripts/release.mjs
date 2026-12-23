// The release procedure on Rafael's PC (issue #39, ADR 0004), steps 2 to 6; docs/release.md is the
// runbook. Building the App comes first (`cargo build --release` in app/, with LIVE6IX_EMBED_FFMPEG
// naming the ffmpeg.exe of the same artifacts given here), or a run of .github/workflows/app-windows.yml
// on main does it: --app-run downloads its exe and refuses it unless GitHub attests that this workflow
// built it, on main, from the very commit checked out here (`gh attestation verify`).
//
//   node scripts/release.mjs (--app <live6ix-open.exe> | --app-run <app-windows run id>) --key <update key .pem>
//                            (--run <ffmpeg-windows run id> | --ffmpeg-exe <dir> --ffmpeg-source <dir>)
//                            [--version <x.y.z>] [--work <dir>] [--no-upload] [--publish] [--attach-manifest]
//   node scripts/release.mjs announce --version <x.y.z> [--manifest <version-windows.json>]
//   node scripts/release.mjs public-key --key <update key .pem>
//
//  2. Fetches FFmpeg: the `ffmpeg-exe` and `ffmpeg-source` artifacts of a run of
//     .github/workflows/ffmpeg-windows.yml (`gh run download`), or the folders --ffmpeg-exe and
//     --ffmpeg-source already hold them.
//  3. Checks every SHA-256: ffmpeg.exe against its artifact's ffmpeg.exe.sha256 and the repo's pin
//     app/ffmpeg/ffmpeg.exe.sha256, ffmpeg-source.tar against its .sha256 and the repo's pin
//     app/ffmpeg/ffmpeg-source.tar.sha256 (a placeholder until one is set, which it refuses). Any
//     difference stops here. So does an --app exe that doesn't carry that ffmpeg.exe inside itself
//     (app/build.rs writes the pin it embedded next to it): the zip holds no other (ADR 0007).
//  4. Assembles the Release zip with scripts/release-zip.mjs.
//  5. Reads the zip back and refuses to sign unless it holds the App alone, with the hash it was
//     checked with, then signs the Update manifest, version-windows.json, with the Ed25519 private key of
//     --key, a local PEM file (encrypted: its passphrase is asked on the terminal; UPDATE_KEY's own is
//     refused without one, a dry run's test key isn't). The key's public
//     half must be the App's UPDATE_KEY (app-core/src/update.rs, or LIVE6IX_UPDATE_KEY when set, as
//     for the build of a dry run), and the --app exe must hold it, as the hex string update.rs
//     decodes at launch. The key is never copied, printed or sent anywhere.
//  6. Uploads (issue #64): ffmpeg-source.tar to FFmpeg's own source release,
//     ffmpeg-<app/ffmpeg/release.txt>-<the tar's SHA-256, 12 digits>, a pre-release that is never Latest, created when missing and
//     otherwise checked to carry the same tar (it refuses when it doesn't); then the zip alone to
//     the GitHub release v<version>, a draft unless --publish (`gh release create`).
//     --attach-manifest also attaches the manifest to that release, for the Apps of 0.6.0, which read
//     it from the Latest release (and can take no zip after 0.6.0's: ADR 0007). --no-upload stops
//     before both, printing what it would do. The manifest stays in the work folder: nothing here
//     touches the `updates` branch.
//
// A dry run is a run whose key isn't UPDATE_KEY's own (LIVE6IX_UPDATE_KEY's test key): it refuses
// --publish and never touches the source release, so only its draft goes up, and only as a 0.0.x.
//
// `announce` (step 7), once Rafael has published the draft: refuses unless the manifest verifies
// with UPDATE_KEY's own key, the release v<version> is published, its zip asset is the one the
// manifest names (GitHub's own SHA-256 and the size), a manifest it carries is this one, and the
// `updates` branch announces nothing newer; then commits the manifest as the only file of that
// branch, where the App reads it (raw.githubusercontent.com, update::MANIFESTS), moving the branch
// only by a fast forward from the head it checked.
//
// Nothing in CI reads this script or the key (server/test/release.test.js checks the workflows).
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { inflateRawSync } from 'node:zlib';
import { appVersion, assemble, ffmpegVersion, isVersion, sourceTag, zipName } from './release-zip.mjs';

const ROOT = fileURLToPath(new URL('../', import.meta.url));
export const REPO = 'RafaelHGOliveira/live6ix-open';
export const OS = 'windows';
export const MANIFEST = `version-${OS}.json`;
// The branch that holds the signed manifest the App reads: one file, no history of the code.
export const UPDATES_BRANCH = 'updates';
// What app/ffmpeg/ffmpeg-source.tar.sha256 holds until the tar of a CI run is pinned (docs/release.md).
export const SOURCE_PIN_PLACEHOLDER = 'placeholder';

export const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

// What the manifest's signature covers: app-core/src/update.rs's `signed_message`, byte for byte.
export const signedMessage = (os, version, file, hash) => `screen-share-update\n${os}\n${version}\n${file}\n${hash}`;

// The Ed25519 public key in hex, as update.rs's UPDATE_KEY holds it.
export const publicHex = (key) => createPublicKey(key).export({ format: 'der', type: 'spki' }).subarray(-32).toString('hex');

// version-windows.json for the zip, signed with `key` (a KeyObject), as update.rs's `parse_manifest` reads it.
export function signManifest(key, { version, file, hash, size }) {
  const lower = hash.toLowerCase();
  const signature = sign(null, Buffer.from(signedMessage(OS, version, file, lower)), key).toString('hex');
  return `${JSON.stringify({ version, sha256: lower, file, size, signature }, null, 2)}\n`;
}

// Whether `text` is a manifest `publicKey` (hex) signed for this OS.
export function manifestVerifies(text, publicKey) {
  const m = JSON.parse(text);
  const der = Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), Buffer.from(publicKey, 'hex')]);
  const key = createPublicKey({ key: der, format: 'der', type: 'spki' });
  return verify(null, Buffer.from(signedMessage(OS, m.version, m.file, m.sha256.toLowerCase())), key, Buffer.from(m.signature, 'hex'));
}

// The key the App verifies manifests with: LIVE6IX_UPDATE_KEY when set (the App was built with it),
// else the `None` arm of update.rs's UPDATE_KEY, the shipped key (`appKey({})`).
export function appKey(env = process.env) {
  if (env.LIVE6IX_UPDATE_KEY) return env.LIVE6IX_UPDATE_KEY.toLowerCase();
  const source = readFileSync(join(ROOT, 'app-core', 'src', 'update.rs'), 'utf8');
  const arm = source.match(/None => ([A-Z_]+|"[0-9a-fA-F]{64}"),/)?.[1];
  if (!arm) throw new Error("can't find UPDATE_KEY's `None =>` arm in app-core/src/update.rs");
  if (arm.startsWith('"')) return arm.slice(1, -1).toLowerCase();
  const constant = source.match(new RegExp(`pub const ${arm}: &str = "([0-9a-fA-F]{64})";`))?.[1];
  if (!constant) throw new Error(`can't find ${arm} in app-core/src/update.rs`);
  return constant.toLowerCase();
}

// Every entry of a ZIP (central directory, stored or deflated): name -> bytes.
export function readZip(buf) {
  let end = buf.length - 22;
  while (end >= 0 && buf.readUInt32LE(end) !== 0x06054b50) end--;
  if (end < 0) throw new Error('not a zip');
  const out = new Map();
  let at = buf.readUInt32LE(end + 16);
  for (let i = buf.readUInt16LE(end + 10); i > 0; i--) {
    if (buf.readUInt32LE(at) !== 0x02014b50) throw new Error('a broken zip');
    const method = buf.readUInt16LE(at + 10);
    const size = buf.readUInt32LE(at + 20);
    const nameLength = buf.readUInt16LE(at + 28);
    const local = buf.readUInt32LE(at + 42);
    const name = buf.toString('utf8', at + 46, at + 46 + nameLength);
    const data = local + 30 + buf.readUInt16LE(local + 26) + buf.readUInt16LE(local + 28);
    const raw = buf.subarray(data, data + size);
    if (method !== 0 && method !== 8) throw new Error(`${name}: compression method ${method}`);
    out.set(name, method === 8 ? inflateRawSync(raw) : Buffer.from(raw));
    at += 46 + nameLength + buf.readUInt16LE(at + 30) + buf.readUInt16LE(at + 32);
  }
  return out;
}

// Refuses (throws) unless the zip holds exactly `expected`'s files (name -> SHA-256), each with that hash.
export function checkZip(zip, expected) {
  const entries = readZip(zip);
  const names = [...entries.keys()].sort().join(', ');
  if (names !== Object.keys(expected).sort().join(', ')) throw new Error(`the zip holds ${names}, not ${Object.keys(expected).sort().join(', ')}: not signing`);
  for (const [name, bytes] of entries) {
    if (sha256(bytes) !== expected[name]) throw new Error(`${name} in the zip is ${sha256(bytes)}, not the ${expected[name]} it was checked with: not signing`);
  }
}

// The versions an exe's VS_FIXEDFILEINFO blocks give (winresource writes app/Cargo.toml's): the signature
// and structure version, then FileVersion as two dwords, high words first.
export function exeVersions(bytes) {
  const found = new Set();
  const mark = Buffer.from([0xbd, 0x04, 0xef, 0xfe, 0x00, 0x00, 0x01, 0x00]);
  for (let i = bytes.indexOf(mark); i >= 0 && i + 16 <= bytes.length; i = bytes.indexOf(mark, i + 1)) {
    found.add([bytes.readUInt16LE(i + 10), bytes.readUInt16LE(i + 8), bytes.readUInt16LE(i + 14)].join('.'));
  }
  return [...found];
}
// The hash a `sha256sum` line (or a bare hash) gives.
const pinned = (text) => text.trim().split(/\s+/)[0].toLowerCase();

function same(what, actual, wanted, from) {
  if (actual !== wanted) throw new Error(`${what} is ${actual}; ${from} says ${wanted}`);
}

const read = (path, what) => {
  if (!path || !existsSync(path)) throw new Error(`${what}: ${path ?? '(not given)'} does not exist`);
  return readFileSync(path);
};

// A passphrase from the terminal, not echoed.
function askPassphrase(prompt) {
  if (!process.stdin.isTTY) throw new Error('the key is encrypted and there is no terminal to ask its passphrase');
  return new Promise((done) => {
    const rl = createInterface({ input: process.stdin, output: process.stdout, terminal: true });
    // readline writes the prompt alone, and again with the line typed so far when it redraws
    // (Backspace, arrows, Ctrl-U, a resize): only the prompt ever goes out.
    rl._writeToOutput = (s) => { if (s.includes(prompt)) process.stdout.write(prompt); };
    rl.question(prompt, (answer) => { rl.close(); process.stdout.write('\n'); done(answer); });
  });
}

// Whether anyone can use a key of the file without a passphrase: it has none, or an empty one, or the file
// holds a second key, which nothing here reads and may be in the clear.
const inTheClear = (pem) => (`${pem}`.match(/-----BEGIN [A-Z ]*PRIVATE KEY-----/g) ?? []).length > 1 || [undefined, ''].some((passphrase) => {
  try { return !!createPrivateKey({ key: pem, format: 'pem', passphrase }); } catch { return false; }
});

// The private key of the local PEM file `path`.
export async function loadKey(path, ask = askPassphrase) {
  const pem = read(path, '--key');
  const encrypted = pem.includes('ENCRYPTED');
  const key = createPrivateKey(encrypted ? { key: pem, format: 'pem', passphrase: await ask('Passphrase of the update key: ') } : pem);
  if (key.asymmetricKeyType !== 'ed25519') throw new Error(`--key is a ${key.asymmetricKeyType} key, not Ed25519`);
  return key;
}

const gh = (args) => execFileSync('gh', args, { stdio: 'inherit' });

// gh's output, or null when gh says what was asked for is not there. Only a lookup may take null for
// "not there": a write goes through `wrote`.
function ghQuery(args, input) {
  try {
    return execFileSync('gh', args, { encoding: 'utf8', input, stdio: ['pipe', 'pipe', 'pipe'] });
  } catch (e) {
    if (/not found|HTTP 404/i.test(`${e.stderr}`)) return null;
    throw new Error(`gh ${args.join(' ')}: ${`${e.stderr}`.trim() || e.message}`);
  }
}

// FFmpeg's source release `tag`: created with the tar when missing, else checked to carry the same
// tar (GitHub's own SHA-256 of the asset). Refuses a release with another tar, or none.
export function sourceRelease(tag, tarPath, hash, { exec, query, log }) {
  const found = query(['release', 'view', tag, '-R', REPO, '--json', 'assets,isDraft,isPrerelease']);
  if (found === null) {
    const notes = `The Corresponding Source of FFmpeg ${ffmpegVersion()} (ffmpeg-source.tar, SHA-256 ${hash}), the ffmpeg.exe of the Live6ix releases whose notes, and FFMPEG-SOURCE.txt, name this release. Its README.md says how to rebuild ffmpeg.exe from it. Not a Live6ix release: download Live6ix from the Latest release.\n`;
    exec(['release', 'create', tag, '-R', REPO, '--title', `FFmpeg ${ffmpegVersion()} source (${hash.slice(0, 12)})`, '--notes', notes, '--prerelease', '--latest=false', tarPath]);
    log(`Created the source release ${tag}`);
    return;
  }
  const release = JSON.parse(found);
  const asset = release.assets.find((a) => a.name === 'ffmpeg-source.tar');
  if (!asset) throw new Error(`the source release ${tag} has no ffmpeg-source.tar: not uploading`);
  if (asset.digest !== `sha256:${hash}`) throw new Error(`the source release ${tag}'s ffmpeg-source.tar is ${asset.digest}, not the sha256:${hash} checked here: not uploading`);
  if (release.isDraft || !release.isPrerelease) throw new Error(`the source release ${tag} must be a published pre-release: not uploading`);
  log(`The source release ${tag} already carries this ffmpeg-source.tar`);
}

// A write to GitHub's API, parsed: never null, as a 404 here means the write didn't happen.
function wrote(query, method, path, body) {
  const out = query(['api', '-X', method, `repos/${REPO}/${path}`, '--input', '-'], JSON.stringify(body));
  if (out === null) throw new Error(`${method} ${path}: GitHub found nothing there (did the ${UPDATES_BRANCH} branch go?): not announced`);
  return JSON.parse(out);
}

// The manifest as the one file of the `updates` branch, on top of `parent` (the head whose manifest
// announce checked), or as the branch's first commit. The ref moves only from `parent` itself, a fast
// forward: if another announce moved it meanwhile, GitHub refuses, and nothing changes.
function putManifest(manifest, version, parent, { query }) {
  const tree = wrote(query, 'POST', 'git/trees', { tree: [{ path: MANIFEST, mode: '100644', type: 'blob', content: manifest }] }).sha;
  const commit = wrote(query, 'POST', 'git/commits', { message: `Update manifest for v${version}`, tree, parents: parent ? [parent] : [] }).sha;
  let ref;
  try {
    ref = parent
      ? wrote(query, 'PATCH', `git/refs/heads/${UPDATES_BRANCH}`, { sha: commit, force: false })
      : wrote(query, 'POST', 'git/refs', { ref: `refs/heads/${UPDATES_BRANCH}`, sha: commit });
  } catch (e) {
    throw new Error(`${e.message}\nThe ${UPDATES_BRANCH} branch moved since announce read it (another announce?): nothing changed. Run announce again.`);
  }
  if (ref.object?.sha !== commit) throw new Error(`the ${UPDATES_BRANCH} branch is at ${ref.object?.sha}, not ${commit}: check it before announcing again`);
  return commit;
}

// The live6ix-open.exe that the app-windows run `run` built, downloaded into `dir` and attested as built by
// that workflow, on main, from `head`; gh fails, and so does this, when it isn't. `dir` is emptied first.
export function appOfRun(run, dir, head, exec) {
  rmSync(dir, { recursive: true, force: true });
  exec(['run', 'download', String(run), '-R', REPO, '-n', 'live6ix-open-exe', '-D', dir]);
  const exe = join(dir, 'live6ix-open.exe');
  exec(['attestation', 'verify', exe, '-R', REPO, '--signer-workflow', `${REPO}/.github/workflows/app-windows.yml`, '--source-ref', 'refs/heads/main', '--source-digest', head, '--deny-self-hosted-runners']);
  return exe;
}

const workDir = (version, work) => resolve(work ?? join(ROOT, 'build', `release-${version}`));

// Steps 2 to 6. `opts`: app (path) or appRun, key (path), run or ffmpegExe + ffmpegSource (dirs),
// version, work, upload (default true), publish, attachManifest. `pins`, `appPublicKey` (the key
// the App was built with) and `shippedKey` (UPDATE_KEY's own) replace the repo's for tests; `exec`
// runs gh, `query` runs it for its output (null: not found); `build` assembles the zip; `head` is the
// commit checked out here.
export async function release(opts, { pins, appPublicKey, shippedKey, exec = gh, query = ghQuery, ask, log = console.log, build = assemble, head } = {}) {
  if (opts.app && opts.appRun) throw new Error('give --app or --app-run, not both');
  const version = opts.version ?? appVersion();
  if (!isVersion(version)) throw new Error(`--version ${version} is not MAJOR.MINOR.PATCH`);
  const tag = `v${version}`;
  const work = workDir(version, opts.work);
  mkdirSync(work, { recursive: true });
  const pin = (name) => pinned(readFileSync(join(ROOT, 'app', 'ffmpeg', name), 'utf8'));
  pins = pins ?? { ffmpeg: pin('ffmpeg.exe.sha256'), source: pin('ffmpeg-source.tar.sha256') };
  if (!/^[0-9a-f]{64}$/.test(pins.source)) throw new Error(`app/ffmpeg/ffmpeg-source.tar.sha256 is the ${pins.source === SOURCE_PIN_PLACEHOLDER ? 'placeholder' : `"${pins.source}", not a SHA-256`}: pin the tar of the FFmpeg run first (docs/release.md, step 2)`);

  // The key first: no download is worth making with a key the App would refuse.
  const key = await loadKey(opts.key, ask);
  const wanted = appPublicKey ?? appKey();
  const have = publicHex(key);
  if (have !== wanted) throw new Error(`the key's public half is ${have}, but the App verifies with ${wanted} (UPDATE_KEY, or LIVE6IX_UPDATE_KEY for a dry run): not signing`);
  // A test key: a dry run, whose draft is the only thing that goes up.
  const dryRun = have !== (shippedKey ?? appKey({}));
  // The real key in the clear: whoever copies the file can sign an update that every App installs.
  if (!dryRun && inTheClear(read(opts.key, '--key'))) throw new Error(`${opts.key} has no passphrase (or an empty one, or a second key in the file): give it one first (docs/release.md, "Storing it"): not signing`);
  if (opts.appRun) {
    head = head ?? execFileSync('git', ['rev-parse', 'HEAD'], { cwd: ROOT, encoding: 'utf8' }).trim();
    opts = { ...opts, app: appOfRun(opts.appRun, join(work, 'app-run'), head, exec) };
  }
  const app = read(opts.app, '--app');
  if (!app.toString('latin1').toLowerCase().includes(wanted)) throw new Error(`${opts.app} doesn't hold the key ${wanted}: it was built with another UPDATE_KEY (a dry run's test key?). Rebuild it: not signing`);
  if (dryRun && opts.publish) throw new Error('a dry run (a test key, not UPDATE_KEY\'s) never publishes: drop --publish');
  // Its draft takes a tag no real release ever has, so it can't be published by mistake as one.
  if (dryRun && opts.upload !== false && !version.startsWith('0.0.')) throw new Error(`a dry run (a test key) uploads only as 0.0.x, never as ${version}: build the App as 0.0.1 (docs/release.md, the dry run), or add --no-upload`);

  // An exe left from before the version bump: every App would install it, still say the old version and
  // take the same update again at every launch.
  const built = exeVersions(app);
  if (built.length !== 1 || built[0] !== version) throw new Error(`${opts.app} says it is version ${built.join(' and ') || '(none)'}, not ${version}: build it again after the version bump (docs/release.md, step 3): not signing`);

  // 2. Fetch.
  let { ffmpegExe, ffmpegSource } = opts;
  if (opts.run) {
    const ci = join(work, 'ci');
    // gh run download refuses to overwrite a file, so a second run (a retry, the dry run's step 4) starts afresh.
    rmSync(ci, { recursive: true, force: true });
    exec(['run', 'download', String(opts.run), '-R', REPO, '-n', 'ffmpeg-exe', '-n', 'ffmpeg-source', '-D', ci]);
    [ffmpegExe, ffmpegSource] = [join(ci, 'ffmpeg-exe'), join(ci, 'ffmpeg-source')];
  }
  if (!ffmpegExe || !ffmpegSource) throw new Error('give --run <ffmpeg-windows run id>, or --ffmpeg-exe <dir> and --ffmpeg-source <dir>');

  // 3. Check every SHA-256.
  const ffmpeg = read(join(ffmpegExe, 'ffmpeg.exe'), 'ffmpeg.exe');
  same('ffmpeg.exe', sha256(ffmpeg), pinned(read(join(ffmpegExe, 'ffmpeg.exe.sha256'), 'ffmpeg.exe.sha256').toString()), "the artifact's ffmpeg.exe.sha256");
  same('ffmpeg.exe', sha256(ffmpeg), pins.ffmpeg, 'app/ffmpeg/ffmpeg.exe.sha256');
  // The App is the zip's only program: it must carry that very ffmpeg.exe, whose hash app/build.rs
  // leaves in the exe as text after checking what it embeds against the same pin.
  if (!app.toString('latin1').includes(pins.ffmpeg)) throw new Error(`${opts.app} doesn't carry the ffmpeg.exe ${pins.ffmpeg} inside itself: build it in release with LIVE6IX_EMBED_FFMPEG=<the ffmpeg-exe artifact's ffmpeg.exe> (docs/release.md, step 3): not signing`);
  const sourcePath = join(ffmpegSource, 'ffmpeg-source.tar');
  const source = read(sourcePath, 'ffmpeg-source.tar');
  same('ffmpeg-source.tar', sha256(source), pinned(read(`${sourcePath}.sha256`, 'ffmpeg-source.tar.sha256').toString()), 'ffmpeg-source.tar.sha256');
  same('ffmpeg-source.tar', sha256(source), pins.source, 'app/ffmpeg/ffmpeg-source.tar.sha256');

  // 4. Assemble.
  const sourceRef = { tag: sourceTag(sha256(source)), sha256: sha256(source) };
  const { path: zipPath } = build({ app: opts.app, version, out: work });

  // 5. Check what the zip carries, then sign.
  const zip = readFileSync(zipPath);
  checkZip(zip, { 'live6ix-open.exe': sha256(app) });
  const manifest = signManifest(key, { version, file: zipName(version), hash: sha256(zip), size: zip.length });
  if (!manifestVerifies(manifest, wanted)) throw new Error('the manifest just signed does not verify');
  const manifestPath = join(work, MANIFEST);
  writeFileSync(manifestPath, manifest);
  for (const [name, hash] of [[zipName(version), sha256(zip)], ['ffmpeg-source.tar', sourceRef.sha256]]) log(`${hash}  ${name}`);
  log(`Signed ${manifestPath}`);

  // 6. Upload: the source first (the notes point at it), then the zip. The manifest waits for announce.
  // The zip holds the App alone, so these notes are where its licenses and FFmpeg's source are named beside
  // the download (docs/release.md); the App unpacks its own copies. The line about 0.8.3 is ADR 0008's, and
  // stays in every release: an App that old can update straight to any of them.
  const notes = join(work, 'notes.md');
  const doc = (name, text) => `[${text}](https://github.com/${REPO}/blob/${tag}/${name})`;
  writeFileSync(notes, `Live6ix ${version} for Windows 10 and 11 (x64). Download ${zipName(version)}, extract it, and open live6ix-open.exe: see [Install and first run](https://github.com/${REPO}#install-and-first-run). v1 is unsigned: Windows shows "Windows protected your PC" (More info, then Run anyway).\n\n**Updating from 0.8.3 or older with the App's Update button:** once the new version opens, close Live6ix and open it again. Until then it still runs as administrator, which it no longer needs.\n\nLicense: ${doc('LICENSE.md', 'PolyForm Noncommercial 1.0.0')} with an ${doc('ADDITIONAL-PERMISSION.md', 'additional permission')}, the ${doc('THIRD-PARTY-NOTICES.md', 'third-party notices')}, and ${doc('app/ffmpeg/LICENSE.txt', "FFmpeg's license")}. The App puts a copy of them in %LOCALAPPDATA%\\Live6ix\\notices.\n\nThe Corresponding Source of the ffmpeg.exe inside live6ix-open.exe (LGPL v2.1 or later) is on its own release, [${sourceRef.tag}](https://github.com/${REPO}/releases/tag/${sourceRef.tag}).\n`);
  const args = ['release', 'create', tag, '-R', REPO, '--title', `Live6ix ${version}`, '--notes-file', notes, ...(opts.publish ? [] : ['--draft']), zipPath, ...(opts.attachManifest ? [manifestPath] : [])];
  const command = `gh ${args.map((a) => (/\s/.test(a) ? JSON.stringify(a) : a)).join(' ')}`;
  if (opts.upload === false && dryRun && !version.startsWith('0.0.')) {
    log(`Not uploaded (--no-upload). A dry run uploads only as 0.0.x, never as ${version}: no upload command to give`);
  } else if (opts.upload === false) {
    log(`Not uploaded (--no-upload). To upload: ${dryRun ? '' : `ffmpeg-source.tar to the pre-release ${sourceRef.tag} (created if missing), then `}${command}`);
  } else {
    if (dryRun) log(`A dry run (a test key): the source release ${sourceRef.tag} stays as it is`);
    else sourceRelease(sourceRef.tag, sourcePath, sourceRef.sha256, { exec, query, log });
    exec(args);
    log(`Uploaded to the ${opts.publish ? 'published' : 'draft'} release ${tag}. Once it is published: node scripts/release.mjs announce --version ${version}`);
  }
  return { zip: zipPath, manifest: manifestPath, args, dryRun };
}

const semver = (v) => v.split('.').map(Number);
export const newer = (a, b) => { const [x, y] = [semver(a), semver(b)]; for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] > y[i]; return false; };

// Step 7: the manifest of v<version> (the work folder's, or `manifestPath`) on the `updates` branch,
// once its release is published with the very zip it names. `shippedKey` replaces UPDATE_KEY's for
// tests; `query` runs gh for its output.
export function announce({ version, manifestPath, work }, { shippedKey, query = ghQuery, log = console.log } = {}) {
  if (!isVersion(version)) throw new Error(`--version ${version} is not MAJOR.MINOR.PATCH`);
  const path = manifestPath ?? join(workDir(version, work), MANIFEST);
  const text = read(path, 'the manifest').toString();
  const m = JSON.parse(text);
  if (m.version !== version || m.file !== zipName(version)) throw new Error(`${path} is for ${m.version} (${m.file}), not ${version}: not announcing`);
  const key = shippedKey ?? appKey({});
  let verifies = false;
  try {
    verifies = manifestVerifies(text, key);
  } catch {
    // A signature that isn't hex, or no key: it doesn't verify.
  }
  if (!verifies) throw new Error(`${path} isn't signed with UPDATE_KEY's key ${key} (a dry run's?): not announcing`);
  const found = query(['release', 'view', `v${version}`, '-R', REPO, '--json', 'isDraft,assets']);
  if (found === null) throw new Error(`there is no release v${version}: not announcing`);
  const release = JSON.parse(found);
  if (release.isDraft) throw new Error(`v${version} is still a draft: publish it, then announce`);
  const asset = release.assets.find((a) => a.name === m.file);
  if (!asset) throw new Error(`v${version} carries no ${m.file}: not announcing`);
  if (asset.digest !== `sha256:${m.sha256}` || asset.size !== m.size) throw new Error(`v${version}'s ${m.file} is ${asset.digest} (${asset.size} bytes), but the manifest names sha256:${m.sha256} (${m.size} bytes): not announcing`);
  // A release with --attach-manifest (0.6.1, for the Apps of 0.6.0): the manifest it carries is this one.
  const attached = release.assets.find((a) => a.name === MANIFEST);
  if (attached && attached.digest !== `sha256:${sha256(text)}`) throw new Error(`v${version}'s ${MANIFEST} is ${attached.digest}, not ${path} (sha256:${sha256(text)}): not announcing`);
  // The head first, then the manifest at that very commit, which the new commit goes on top of.
  const head = query(['api', `repos/${REPO}/git/ref/heads/${UPDATES_BRANCH}`]);
  const parent = head === null ? null : JSON.parse(head).object.sha;
  const current = parent && query(['api', `repos/${REPO}/contents/${MANIFEST}?ref=${parent}`, '-H', 'Accept: application/vnd.github.raw']);
  const was = current ? JSON.parse(current).version : null;
  if (was && newer(was, version)) throw new Error(`the ${UPDATES_BRANCH} branch already announces ${was}, newer than ${version}: not announcing`);
  const commit = putManifest(text, version, parent, { query });
  log(`Announced ${version} (${commit}): every App from 0.6.1 on offers it at its next launch, within the few minutes raw.githubusercontent.com caches the old one`);
  return commit;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const arg = (name) => { const i = args.indexOf(name); return i >= 0 ? args[i + 1] : undefined; };
  try {
    // `public-key --key <pem>`: the hex the App's UPDATE_KEY (or LIVE6IX_UPDATE_KEY) must hold.
    if (args[0] === 'public-key') {
      console.log(publicHex(await loadKey(arg('--key'))));
      process.exit(0);
    }
    if (args[0] === 'announce') {
      announce({ version: arg('--version'), manifestPath: arg('--manifest'), work: arg('--work') });
      process.exit(0);
    }
    await release({
      app: arg('--app'), appRun: arg('--app-run'), key: arg('--key'), run: arg('--run'), ffmpegExe: arg('--ffmpeg-exe'), ffmpegSource: arg('--ffmpeg-source'),
      version: arg('--version'), work: arg('--work'),
      upload: !args.includes('--no-upload'), publish: args.includes('--publish'), attachManifest: args.includes('--attach-manifest'),
    });
  } catch (e) {
    console.error(`release: ${e.message}`);
    process.exit(1);
  }
}
