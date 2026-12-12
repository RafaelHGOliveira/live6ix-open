// The release procedure on Rafael's PC (issue #39, ADR 0004), steps 2 to 6; docs/release.md is the
// runbook. Step 1, building the App, comes first (`cargo build --release` in app/).
//
//   node scripts/release.mjs --app <Live6ix.exe> --key <update key .pem>
//                            (--run <ffmpeg-windows run id> | --ffmpeg-exe <dir> --ffmpeg-source <dir>)
//                            [--mediamtx-zip <zip>] [--version <x.y.z>] [--work <dir>] [--no-upload] [--publish]
//                            [--attach-manifest]
//   node scripts/release.mjs public-key --key <update key .pem>
//
//  2. Fetches FFmpeg: the `ffmpeg-exe` and `ffmpeg-source` artifacts of a run of
//     .github/workflows/ffmpeg-windows.yml (`gh run download`), or the folders --ffmpeg-exe and
//     --ffmpeg-source already hold them. Fetches MediaMTX: app/mediamtx.json's official zip (or
//     --mediamtx-zip), and takes its mediamtx.exe.
//  3. Checks every SHA-256: ffmpeg.exe against its artifact's ffmpeg.exe.sha256 and the repo's pin
//     app/ffmpeg/ffmpeg.exe.sha256, ffmpeg-source.tar against its .sha256, MediaMTX's zip against
//     app/mediamtx.json. Any difference stops here.
//  4. Assembles the Release zip with scripts/release-zip.mjs.
//  5. Reads the zip back and refuses to sign unless every file in it has the hash it was checked
//     with, then signs the Update manifest, version-windows.json, with the Ed25519 private key of
//     --key, a local PEM file (encrypted: its passphrase is asked on the terminal). The key's public
//     half must be the App's UPDATE_KEY (app-core/src/update.rs, or LIVE6IX_UPDATE_KEY when set, as
//     for the build of a dry run), and the --app exe must hold it, as the hex string update.rs
//     decodes at launch. The key is never copied, printed or sent anywhere.
//  6. Uploads (issue #64), in this order: ffmpeg-source.tar to FFmpeg's own source release,
//     ffmpeg-<app/ffmpeg/release.txt>, a pre-release that is never Latest, created when missing and
//     otherwise checked to carry the same tar (it refuses when it doesn't); the manifest to the
//     `updates` branch, which the Pages workflow publishes once the zip it names is public; then the
//     zip alone to the GitHub release v<version>, a draft unless --publish (`gh release create`).
//     --attach-manifest also attaches the manifest to that release, for the Apps of 0.6.0, which read
//     it from the latest release. --no-upload stops before all three, printing the commands.
//
// Nothing in CI reads this script or the key (server/test/release.test.js checks the workflows).
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { inflateRawSync } from 'node:zlib';
import { ZIP_FILES, appVersion, assemble, sourcePointer, sourceTag, zipName } from './release-zip.mjs';

const ROOT = fileURLToPath(new URL('../', import.meta.url));
export const REPO = 'RafaelHGOliveira/live6ix-open';
export const OS = 'windows';
export const MANIFEST = `version-${OS}.json`;
// The branch that holds the signed manifest for the Pages workflow: one file, no history of the code.
export const UPDATES_BRANCH = 'updates';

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
// else the `None` arm of update.rs's UPDATE_KEY.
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

// The private key of the local PEM file `path`.
export async function loadKey(path, ask = askPassphrase) {
  const pem = read(path, '--key');
  const encrypted = pem.includes('ENCRYPTED');
  const key = createPrivateKey(encrypted ? { key: pem, format: 'pem', passphrase: await ask('Passphrase of the update key: ') } : pem);
  if (key.asymmetricKeyType !== 'ed25519') throw new Error(`--key is a ${key.asymmetricKeyType} key, not Ed25519`);
  return key;
}

const gh = (args) => execFileSync('gh', args, { stdio: 'inherit' });

// gh's output, or null when gh says what was asked for is not there.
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
    const notes = `The Corresponding Source of FFmpeg ${tag.slice('ffmpeg-'.length)}, the ffmpeg.exe of the Live6ix release zips whose FFMPEG-SOURCE.txt names this release. Its README.md says how to rebuild ffmpeg.exe from it. Not a Live6ix release: download Live6ix from the Latest release.\n`;
    exec(['release', 'create', tag, '-R', REPO, '--title', `FFmpeg ${tag.slice('ffmpeg-'.length)} source`, '--notes', notes, '--prerelease', '--latest=false', tarPath]);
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

// The manifest as the one file of the `updates` branch: a commit on top of the branch, or its first.
export function putManifest(manifest, version, { query }) {
  const api = (method, path, body) => query(['api', '-X', method, `repos/${REPO}/${path}`, '--input', '-'], JSON.stringify(body));
  const head = query(['api', `repos/${REPO}/git/ref/heads/${UPDATES_BRANCH}`]);
  const parent = head === null ? null : JSON.parse(head).object.sha;
  const tree = JSON.parse(api('POST', 'git/trees', { tree: [{ path: MANIFEST, mode: '100644', type: 'blob', content: manifest }] })).sha;
  const commit = JSON.parse(api('POST', 'git/commits', { message: `Update manifest for v${version}`, tree, parents: parent ? [parent] : [] })).sha;
  if (parent) api('PATCH', `git/refs/heads/${UPDATES_BRANCH}`, { sha: commit });
  else api('POST', 'git/refs', { ref: `refs/heads/${UPDATES_BRANCH}`, sha: commit });
  return commit;
}

// Steps 2 to 6. `opts`: app, key (path), run or ffmpegExe + ffmpegSource (dirs), mediamtxZip,
// version, work, upload (default true), publish, attachManifest. `pins` and `appPublicKey` replace
// the repo's for tests; `exec` runs gh, `query` runs it for its output (null: not found); `build`
// assembles the zip; `dryRun` (LIVE6IX_UPDATE_KEY set: a test key) leaves the updates branch alone.
export async function release(opts, { pins, appPublicKey, exec = gh, query = ghQuery, ask, log = console.log, build = assemble, dryRun = Boolean(process.env.LIVE6IX_UPDATE_KEY) } = {}) {
  const version = opts.version ?? appVersion();
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error(`--version ${version} is not MAJOR.MINOR.PATCH`);
  const tag = `v${version}`;
  const work = resolve(opts.work ?? join(ROOT, 'build', `release-${version}`));
  mkdirSync(work, { recursive: true });
  const mediamtxPin = JSON.parse(readFileSync(join(ROOT, 'app', 'mediamtx.json'), 'utf8'));
  pins = pins ?? { ffmpeg: pinned(readFileSync(join(ROOT, 'app', 'ffmpeg', 'ffmpeg.exe.sha256'), 'utf8')), mediamtxZip: mediamtxPin.sha256 };

  // The key first: no download is worth making with a key the App would refuse.
  const key = await loadKey(opts.key, ask);
  const wanted = appPublicKey ?? appKey();
  const have = publicHex(key);
  if (have !== wanted) throw new Error(`the key's public half is ${have}, but the App verifies with ${wanted} (UPDATE_KEY, or LIVE6IX_UPDATE_KEY for a dry run): not signing`);
  const app = read(opts.app, '--app');
  if (!app.toString('latin1').toLowerCase().includes(wanted)) throw new Error(`${opts.app} doesn't hold the key ${wanted}: it was built with another UPDATE_KEY (a dry run's test key?). Rebuild it: not signing`);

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
  let mediamtxZip;
  if (opts.mediamtxZip) {
    mediamtxZip = read(opts.mediamtxZip, '--mediamtx-zip');
  } else {
    log(`Downloading ${mediamtxPin.url}`);
    const response = await fetch(mediamtxPin.url);
    if (!response.ok) throw new Error(`MediaMTX: HTTP ${response.status} from ${mediamtxPin.url}`);
    mediamtxZip = Buffer.from(await response.arrayBuffer());
  }

  // 3. Check every SHA-256.
  const ffmpeg = read(join(ffmpegExe, 'ffmpeg.exe'), 'ffmpeg.exe');
  same('ffmpeg.exe', sha256(ffmpeg), pinned(read(join(ffmpegExe, 'ffmpeg.exe.sha256'), 'ffmpeg.exe.sha256').toString()), "the artifact's ffmpeg.exe.sha256");
  same('ffmpeg.exe', sha256(ffmpeg), pins.ffmpeg, 'app/ffmpeg/ffmpeg.exe.sha256');
  const sourcePath = join(ffmpegSource, 'ffmpeg-source.tar');
  const source = read(sourcePath, 'ffmpeg-source.tar');
  same('ffmpeg-source.tar', sha256(source), pinned(read(`${sourcePath}.sha256`, 'ffmpeg-source.tar.sha256').toString()), 'ffmpeg-source.tar.sha256');
  same(`MediaMTX's zip`, sha256(mediamtxZip), pins.mediamtxZip, 'app/mediamtx.json');
  const mediamtx = readZip(mediamtxZip).get('mediamtx.exe');
  if (!mediamtx) throw new Error("MediaMTX's zip has no mediamtx.exe");
  const mediamtxPath = join(work, 'mediamtx.exe');
  writeFileSync(mediamtxPath, mediamtx);

  // 4. Assemble.
  const sourceRef = { tag: sourceTag(), sha256: sha256(source) };
  const { path: zipPath } = build({ app: opts.app, ffmpeg: join(ffmpegExe, 'ffmpeg.exe'), ffmpegLicense: join(ffmpegExe, 'LICENSE.txt'), mediamtx: mediamtxPath, source: sourceRef, version, out: work });

  // 5. Check what the zip carries, then sign.
  const zip = readFileSync(zipPath);
  const expected = {
    'Live6ix.exe': sha256(app),
    'ffmpeg.exe': sha256(ffmpeg),
    'mediamtx.exe': sha256(mediamtx),
    'FFMPEG-LICENSE.txt': sha256(read(join(ffmpegExe, 'LICENSE.txt'), 'LICENSE.txt')),
    'FFMPEG-SOURCE.txt': sha256(Buffer.from(sourcePointer(sourceRef))),
  };
  for (const name of ['LICENSE.md', 'ADDITIONAL-PERMISSION.md', 'THIRD-PARTY-NOTICES.md']) expected[name] = sha256(readFileSync(join(ROOT, name)));
  if (Object.keys(expected).sort().join() !== [...ZIP_FILES].sort().join()) throw new Error('release.mjs and release-zip.mjs disagree on the zip\'s files');
  checkZip(zip, expected);
  const manifest = signManifest(key, { version, file: zipName(version), hash: sha256(zip), size: zip.length });
  if (!manifestVerifies(manifest, wanted)) throw new Error('the manifest just signed does not verify');
  const manifestPath = join(work, MANIFEST);
  writeFileSync(manifestPath, manifest);
  for (const [name, hash] of [[zipName(version), sha256(zip)], ['ffmpeg-source.tar', sourceRef.sha256]]) log(`${hash}  ${name}`);
  log(`Signed ${manifestPath}`);

  // 6. Upload: the source first (the zip points at it), then the manifest (the Pages workflow that a
  // published release starts must find it), then the zip.
  const notes = join(work, 'notes.md');
  writeFileSync(notes, `Live6ix ${version} for Windows 10 and 11 (x64). Download ${zipName(version)}, extract it, and open Live6ix.exe: see [Install and first run](https://github.com/${REPO}#install-and-first-run). v1 is unsigned: Windows shows "Windows protected your PC" (More info, then Run anyway).\n\nThe Corresponding Source of the zip's ffmpeg.exe (GPL) is on its own release, [${sourceRef.tag}](https://github.com/${REPO}/releases/tag/${sourceRef.tag}).\n`);
  const args = ['release', 'create', tag, '-R', REPO, '--title', `Live6ix ${version}`, '--notes-file', notes, ...(opts.publish ? [] : ['--draft']), zipPath, ...(opts.attachManifest ? [manifestPath] : [])];
  if (opts.upload === false) {
    log(`Not uploaded (--no-upload). To upload: ffmpeg-source.tar to the pre-release ${sourceRef.tag} (created if missing), ${manifestPath} to the ${UPDATES_BRANCH} branch, then: gh ${args.map((a) => (/\s/.test(a) ? JSON.stringify(a) : a)).join(' ')}`);
  } else {
    sourceRelease(sourceRef.tag, sourcePath, sourceRef.sha256, { exec, query, log });
    if (dryRun) {
      log(`A dry run (LIVE6IX_UPDATE_KEY): ${MANIFEST} stays off the ${UPDATES_BRANCH} branch`);
    } else {
      putManifest(manifest, version, { query });
      log(`Put ${MANIFEST} on the ${UPDATES_BRANCH} branch: Pages serves it once ${tag} is published`);
    }
    exec(args);
    log(`Uploaded to the ${opts.publish ? 'published' : 'draft'} release ${tag}`);
  }
  return { zip: zipPath, manifest: manifestPath, args };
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
    await release({
      app: arg('--app'), key: arg('--key'), run: arg('--run'), ffmpegExe: arg('--ffmpeg-exe'), ffmpegSource: arg('--ffmpeg-source'),
      mediamtxZip: arg('--mediamtx-zip'), version: arg('--version'), work: arg('--work'),
      upload: !args.includes('--no-upload'), publish: args.includes('--publish'), attachManifest: args.includes('--attach-manifest'),
    });
  } catch (e) {
    console.error(`release: ${e.message}`);
    process.exit(1);
  }
}
