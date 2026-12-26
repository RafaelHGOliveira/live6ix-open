// The release procedure on Rafael's PC (issue #39, ADR 0004), steps 2 to 6; docs/release.md is the
// runbook. Building the App comes first (`cargo build --release` in app/, with LIVE6IX_EMBED_FFMPEG
// naming the ffmpeg.exe of the same artifacts given here), or a run of .github/workflows/app-windows.yml
// on main does it: --app-run downloads its exe and refuses it unless GitHub attests that this workflow
// built it, on main, from the very commit checked out here (`gh attestation verify`).
//
//   node scripts/release.mjs (--app <live6ix-open.exe> | --app-run <app-windows run id>) --key <update key .pem>
//                            (--run <ffmpeg-windows run id> | --ffmpeg-exe <dir> --ffmpeg-source <dir>)
//                            --whats-new <file> [--version <x.y.z>] [--work <dir>] [--no-upload] [--attach-manifest]
//   node scripts/release.mjs publish --version <x.y.z> [--commit <sha>] [--not-included <sha>] [--manifest <version-windows.json>]
//   node scripts/release.mjs announce --version <x.y.z> [--manifest <version-windows.json>]
//   node scripts/release.mjs public-key --key <update key .pem>
//
// --whats-new is what changed for whoever uses the App, in Markdown: it goes in the release's notes. Without it
// nothing is signed, and the commits since the Latest release are listed to write it from.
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
//     --key, a local PEM file (encrypted: its passphrase comes from Windows Credential Manager,
//     scripts/stored-passphrase.ps1, or else is asked on the terminal; UPDATE_KEY's own is
//     refused without one, a dry run's test key isn't). The key's public
//     half must be the App's UPDATE_KEY (app-core/src/update.rs, or LIVE6IX_UPDATE_KEY when set, as
//     for the build of a dry run), and the --app exe must hold it, as the hex string update.rs
//     decodes at launch. The key is never copied, printed or sent anywhere.
//  6. Uploads (issue #64): ffmpeg-source.tar to FFmpeg's own source release,
//     ffmpeg-<app/ffmpeg/release.txt>-<the tar's SHA-256, 12 digits>, a pre-release that is never Latest, created when missing and
//     otherwise checked to carry the same tar (it refuses when it doesn't); then the zip alone to
//     a draft of the GitHub release v<version> (`gh release create`). With --app-run the draft targets the
//     commit GitHub attested; with --app nothing proves a commit, so none is recorded. `gh` would make a
//     second draft of the same tag, so before anything else it refuses when v<version> has one, or is published.
//     --attach-manifest also attaches the manifest to that release, for the Apps of 0.6.0, which read
//     it from the Latest release (and can take no zip after 0.6.0's: ADR 0007). --no-upload stops
//     before both, printing what it would do. The manifest stays in the work folder: nothing here
//     touches the `updates` branch.
//
// A dry run is a run whose key isn't UPDATE_KEY's own (LIVE6IX_UPDATE_KEY's test key): it never
// touches the source release, so only its draft goes up, and only as a 0.0.x.
//
// `publish` (the runbook's step 6) makes the draft public as Latest, with its tag at the commit the App was
// built from: the draft's target, which GitHub must attest again for the App in the zip, or else --commit, whose
// giver answers for it. It refuses, publishing nothing, unless:
//   - v<version> is one release, a draft with the very zip the work folder's manifest names, signed with UPDATE_KEY's own key;
//   - that commit is known, on main, at this version, and v<version> isn't a tag of another commit;
//   - it is newer than the Latest release;
//   - --not-included names main's tip, when main has commits after that one: they are listed, and stay out;
//   - every github.com link of the notes opens, the ones at v<version> being looked up with git at that commit.
// Then it waits for the tag's rendezvous-pages run and for the page to serve that commit's punched::VERSION, and
// says when to announce. It doesn't announce. If something fails once the release is public, it says what is left.
//
// `announce` (step 7), once the draft is published: refuses unless the manifest verifies
// with UPDATE_KEY's own key, the release v<version> is published, its zip asset is the one the
// manifest names (GitHub's own SHA-256 and the size, then the file itself, downloaded as an App does), a
// manifest it carries is this one, and the
// `updates` branch announces nothing newer; then commits the manifest as the only file of that
// branch, where the App reads it (raw.githubusercontent.com, update::MANIFESTS), moving the branch
// only by a fast forward from the head it checked, and waits until that address serves it.
//
// Nothing in CI reads this script or the key (server/test/release.test.js checks the workflows).
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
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
// Where the App reads it: update.rs's MANIFESTS.
export const MANIFESTS = `https://raw.githubusercontent.com/${REPO}/${UPDATES_BRANCH}`;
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
// The execution levels an exe's manifest asks Windows for (app/build.rs's ELEVATED in a release build).
export const exeLevels = (bytes) => [...new Set([...bytes.toString('latin1').matchAll(/<requestedExecutionLevel\s+level=["'](\w+)["']/g)].map((m) => m[1]))];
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

// The passphrase kept in Windows Credential Manager, as bytes, or null (docs/release.md, "Storing it").
const CREDENTIAL = 'live6ix-open/update-key';
function storedPassphrase() {
  if (process.platform !== 'win32') return null;
  try {
    const script = join(ROOT, 'scripts', 'stored-passphrase.ps1');
    const bytes = Buffer.from(execFileSync('pwsh', ['-NoProfile', '-File', script, CREDENTIAL], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }), 'base64');
    return bytes.length ? bytes : null;
  } catch {
    // Nothing of the error goes out: it holds what the script had written.
    console.error(`couldn't read ${CREDENTIAL} from Windows Credential Manager`);
    return null;
  }
}

// The key `pem` holds, opened with the stored passphrase, or null when that doesn't open it. Windows's own
// dialog stores text as UTF-16, other programs as UTF-8.
function openStored(pem, stored) {
  for (const encoding of stored ? ['utf8', 'utf16le'] : []) {
    try { return createPrivateKey({ key: pem, format: 'pem', passphrase: stored.toString(encoding) }); } catch { /* not in this encoding */ }
  }
  if (stored) console.error(`the passphrase stored as ${CREDENTIAL} doesn't open this key`);
  return null;
}

// The private key of the local PEM file `path`. An encrypted one opens with what `stored` gives, or else asks.
export async function loadKey(path, ask = askPassphrase, stored = () => null) {
  const pem = read(path, '--key');
  const encrypted = pem.includes('ENCRYPTED');
  const key = !encrypted ? createPrivateKey(pem)
    : openStored(pem, stored()) ?? createPrivateKey({ key: pem, format: 'pem', passphrase: await ask('Passphrase of the update key: ') });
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

// Every release of `tag`, drafts included: { draft, html_url }. GitHub lets several drafts have one tag, and
// `gh release view` then gives any of them.
function releasesOf(tag, query) {
  const out = query(['api', '--paginate', `repos/${REPO}/releases?per_page=100`, '--jq', '.[] | {tag_name, draft, html_url}']);
  if (out === null) throw new Error(`GitHub found no releases of ${REPO}: is gh logged in to an account that can see it?`);
  return out.split('\n').filter(Boolean).map((line) => JSON.parse(line)).filter((r) => r.tag_name === tag);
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
  attested(exe, head, exec);
  return exe;
}

// Fails unless GitHub attests that app-windows.yml built `exe`, on main, from `commit`.
const attested = (exe, commit, exec) => exec(['attestation', 'verify', exe, '-R', REPO, '--signer-workflow', `${REPO}/.github/workflows/app-windows.yml`, '--source-ref', 'refs/heads/main', '--source-digest', commit, '--deny-self-hosted-runners']);

const workDir = (version, work) => resolve(work ?? join(ROOT, 'build', `release-${version}`));

// The text of --whats-new, or a refusal that lists the commits since the Latest release.
function whatsNewText(path, query, git) {
  const text = path && existsSync(path) ? readFileSync(path, 'utf8').trim() : ''; // trim takes a BOM too
  if (text) return text;
  let since;
  try {
    const last = JSON.parse(query(['api', `repos/${REPO}/releases/latest`])).tag_name;
    // Publishing makes the tag on GitHub: this clone may not have it.
    git(['fetch', '-q', 'origin', `refs/tags/${last}`]);
    since = `Since ${last}:\n${git(['log', '--format=%h %s', 'FETCH_HEAD..HEAD']) || '(no commits)'}`;
  } catch (e) {
    since = `(couldn't list the commits since the Latest release: ${e.message})`;
  }
  throw new Error(`--whats-new ${path ? `${path} ${existsSync(path) ? 'is empty' : 'does not exist'}` : 'is missing'}: give a file that says, in English, what changed for whoever uses the App (docs/release.md, step 4): not signing\n${since}`);
}

// Steps 2 to 6. `opts`: app (path) or appRun, key (path), run or ffmpegExe + ffmpegSource (dirs), whatsNew (path),
// version, work, upload (default true), attachManifest. `pins`, `appPublicKey` (the key
// the App was built with) and `shippedKey` (UPDATE_KEY's own) replace the repo's for tests; `exec`
// runs gh, `query` runs it for its output (null: not found); `build` assembles the zip; `head` is the
// commit checked out here.
export async function release(opts, { pins, appPublicKey, shippedKey, exec = gh, query = ghQuery, git = gitOut, ask, stored = storedPassphrase, log = console.log, build = assemble, head } = {}) {
  if (opts.app && opts.appRun) throw new Error('give --app or --app-run, not both');
  const version = opts.version ?? appVersion();
  if (!isVersion(version)) throw new Error(`--version ${version} is not MAJOR.MINOR.PATCH`);
  const tag = `v${version}`;
  const work = workDir(version, opts.work);
  const whatsNew = whatsNewText(opts.whatsNew, query, git);
  mkdirSync(work, { recursive: true });
  const pin = (name) => pinned(readFileSync(join(ROOT, 'app', 'ffmpeg', name), 'utf8'));
  pins = pins ?? { ffmpeg: pin('ffmpeg.exe.sha256'), source: pin('ffmpeg-source.tar.sha256') };
  if (!/^[0-9a-f]{64}$/.test(pins.source)) throw new Error(`app/ffmpeg/ffmpeg-source.tar.sha256 is the ${pins.source === SOURCE_PIN_PLACEHOLDER ? 'placeholder' : `"${pins.source}", not a SHA-256`}: pin the tar of the FFmpeg run first (docs/release.md, step 2)`);

  if (opts.upload !== false) {
    const there = releasesOf(tag, query);
    const urls = there.map((r) => r.html_url).join(', ');
    if (there.some((r) => !r.draft)) throw new Error(`${tag} is already published (${urls}), and its zip never changes: a new build takes a new version (docs/release.md, step 1): not signing`);
    if (there.length) throw new Error(`${tag} already has ${there.length === 1 ? 'a draft' : `${there.length} drafts`} (${urls}), and uploading would add another: not signing. To replace ${there.length === 1 ? 'it' : 'them'}, copy the notes if you edited them, then${there.length === 1 ? '' : ', once for each'}: gh release delete ${tag} -R ${REPO} --yes`);
  }

  // The key first: no download is worth making with a key the App would refuse.
  const key = await loadKey(opts.key, ask, stored);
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
  // Its draft takes a tag no real release ever has, so it can't be published by mistake as one.
  if (dryRun && opts.upload !== false && !version.startsWith('0.0.')) throw new Error(`a dry run (a test key) uploads only as 0.0.x, never as ${version}: build the App as 0.0.1 (docs/release.md, the dry run), or add --no-upload`);

  // An exe left from before the version bump: every App would install it, still say the old version and
  // take the same update again at every launch.
  const built = exeVersions(app);
  if (built.length !== 1 || built[0] !== version) throw new Error(`${opts.app} says it is version ${built.join(' and ') || '(none)'}, not ${version}: build it again after the version bump (docs/release.md, step 3): not signing`);
  const levels = exeLevels(app);
  if (levels.length !== 1 || levels[0] !== 'requireAdministrator') throw new Error(`${opts.app} asks Windows for ${levels.join(' and ') || 'no execution level'}, not requireAdministrator (ADR 0009): build it in release (docs/release.md, step 3): not signing`);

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
  // the download (docs/release.md); the App unpacks its own copies. The line about 0.8.4 is ADR 0009's, and
  // stays in every release: that App can update straight to any of them.
  const notes = join(work, 'notes.md');
  const doc = (name, text) => `[${text}](https://github.com/${REPO}/blob/${tag}/${name})`;
  writeFileSync(notes, `Live6ix ${version} for Windows 10 and 11 (x64). Download ${zipName(version)}, extract it, and open live6ix-open.exe: see [Install and first run](https://github.com/${REPO}#install-and-first-run). v1 is unsigned: Windows shows "Windows protected your PC" (More info, then Run anyway), then asks whether to let it make changes to your device (Yes): Live6ix runs as administrator, for priority on the GPU while a game uses it.\n\n**What's new**\n\n${whatsNew}\n\n**Updating from 0.8.4 with the App's Update button:** it ends in "couldn't restart", because 0.8.4 ran without administrator rights. The new version is already in place: close Live6ix and open it again.\n\nLicense: ${doc('LICENSE.md', 'PolyForm Noncommercial 1.0.0')} with an ${doc('ADDITIONAL-PERMISSION.md', 'additional permission')}, the ${doc('THIRD-PARTY-NOTICES.md', 'third-party notices')}, and ${doc('app/ffmpeg/LICENSE.txt', "FFmpeg's license")}. The App puts a copy of them in %LOCALAPPDATA%\\Live6ix\\notices.\n\nThe Corresponding Source of the ffmpeg.exe inside live6ix-open.exe (LGPL v2.1 or later) is on its own release, [${sourceRef.tag}](https://github.com/${REPO}/releases/tag/${sourceRef.tag}).\n`);
  // The commit goes on the release only when GitHub attested it: `publish` takes it from there. An --app exe
  // could come from any checkout, whatever HEAD is now.
  const target = opts.appRun ? ['--target', head] : [];
  const args = ['release', 'create', tag, '-R', REPO, '--title', `Live6ix ${version}`, '--notes-file', notes, ...target, '--draft', zipPath, ...(opts.attachManifest ? [manifestPath] : [])];
  const command = `gh ${args.map((a) => (/\s/.test(a) ? JSON.stringify(a) : a)).join(' ')}`;
  if (opts.upload === false && dryRun && !version.startsWith('0.0.')) {
    log(`Not uploaded (--no-upload). A dry run uploads only as 0.0.x, never as ${version}: no upload command to give`);
  } else if (opts.upload === false) {
    log(`Not uploaded (--no-upload). To upload: ${dryRun ? '' : `ffmpeg-source.tar to the pre-release ${sourceRef.tag} (created if missing), then `}${command}`);
  } else {
    if (dryRun) log(`A dry run (a test key): the source release ${sourceRef.tag} stays as it is`);
    else sourceRelease(sourceRef.tag, sourcePath, sourceRef.sha256, { exec, query, log });
    exec(args);
    log(`Uploaded to the draft release ${tag}.${dryRun ? '' : ` Once it is checked: node scripts/release.mjs publish --version ${version}${opts.appRun ? '' : ' --commit <the commit the App was built from>'}`}`);
  }
  return { zip: zipPath, manifest: manifestPath, args, dryRun };
}

const semver = (v) => v.split('.').map(Number);
export const newer = (a, b) => { const [x, y] = [semver(a), semver(b)]; for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] > y[i]; return false; };

// The manifest of v<version> (the work folder's, or `manifestPath`), signed with UPDATE_KEY's own key. `not`
// ends a refusal: what the caller isn't doing.
function signedManifest({ version, manifestPath, work }, shippedKey, not) {
  if (!isVersion(version)) throw new Error(`--version ${version} is not MAJOR.MINOR.PATCH`);
  const path = manifestPath ?? join(workDir(version, work), MANIFEST);
  const text = read(path, 'the manifest').toString();
  const m = JSON.parse(text);
  if (m.version !== version || m.file !== zipName(version)) throw new Error(`${path} is for ${m.version} (${m.file}), not ${version}: ${not}`);
  const key = shippedKey ?? appKey({});
  let verifies = false;
  try {
    verifies = manifestVerifies(text, key);
  } catch {
    // A signature that isn't hex, or no key: it doesn't verify.
  }
  if (!verifies) throw new Error(`${path} isn't signed with UPDATE_KEY's key ${key} (a dry run's?): ${not}`);
  return { path, text, m };
}

// Refuses (throws) unless the release's zip is the one the manifest names.
function carriesTheZip(release, { path, text, m }, not) {
  const tag = `v${m.version}`;
  const asset = release.assets.find((a) => a.name === m.file);
  if (!asset) throw new Error(`${tag} carries no ${m.file}: ${not}`);
  if (asset.digest !== `sha256:${m.sha256}` || asset.size !== m.size) throw new Error(`${tag}'s ${m.file} is ${asset.digest} (${asset.size} bytes), but the manifest names sha256:${m.sha256} (${m.size} bytes): ${not}`);
  // A release with --attach-manifest (0.6.1, for the Apps of 0.6.0): the manifest it carries is this one.
  const attached = release.assets.find((a) => a.name === MANIFEST);
  if (attached && attached.digest !== `sha256:${sha256(text)}`) throw new Error(`${tag}'s ${MANIFEST} is ${attached.digest}, not ${path} (sha256:${sha256(text)}): ${not}`);
}

const gitOut = (args) => execFileSync('git', args, { cwd: ROOT, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 1 << 28 }).trim();

// The status of a GET, as a reader without an account gets it, and the text.
async function httpGet(url) {
  const res = await fetch(url, { signal: AbortSignal.timeout(30_000) });
  return { status: res.status, text: await res.text() };
}

// A file's bytes, as an App downloads it: without an account.
async function httpBytes(url) {
  const res = await fetch(url, { signal: AbortSignal.timeout(5 * 60_000) });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return Buffer.from(await res.arrayBuffer());
}

// fetch says only "fetch failed" of a network error; its cause says which, at times only as a code.
const why = (e) => [e.message, e.cause?.message || e.cause?.code].filter(Boolean).join(': ');

const pause = (ms) => new Promise((done) => setTimeout(done, ms));

// The github.com links of `body` that won't open once `tag` is at `commit` (`dead`), and those GitHub gave no
// answer about (`unknown`), each with why. The tag doesn't exist yet: a file at it is looked up with git at the
// commit, and any other page of it is asked for at the commit.
async function checkLinks(body, { tag, commit, assets, git, get }) {
  const [dead, unknown] = [[], []];
  const links = new Set([...body.matchAll(/https?:\/\/(?:www\.)?github\.com\/[^\s<>()[\]"'`]+/gi)].map(([url]) => url.replace(/[.,;:!?*]+$/, '')));
  for (const url of links) {
    const { pathname } = new URL(url);
    const own = pathname.toLowerCase().startsWith(`/${REPO}/`.toLowerCase()) ? pathname.slice(REPO.length + 2).replace(/\/$/, '') : '';
    const [, kind, ref, rest] = own.match(/^(blob|tree|raw|blame|releases\/tag|releases\/download)\/([^/]+)(?:\/(.+))?$/) ?? [];
    if (ref === tag) {
      if (kind === 'releases/tag' || (kind === 'tree' && !rest)) continue;
      if (kind === 'releases/download') {
        if (!assets.some((a) => a.name === decodeURIComponent(rest ?? ''))) dead.push(`${url}: the release has no such file`);
        continue;
      }
      try {
        git(['cat-file', '-e', `${commit}:${decodeURIComponent(rest ?? '')}`]);
      } catch {
        dead.push(`${url}: no such file at ${commit}`);
      }
      continue;
    }
    const now = own ? url.replace(new RegExp(`(?:refs/tags/)?${tag.replaceAll('.', '\\.')}(?![\\d])`, 'g'), commit) : url;
    try {
      const { status } = await get(now);
      if (status === 404 || status === 410) dead.push(`${url}: HTTP ${status}`);
      else if (status !== 200) unknown.push(`${url}: HTTP ${status}`);
    } catch (e) {
      unknown.push(`${url}: ${e.message}`);
    }
  }
  return { dead, unknown };
}

// punched::VERSION in the text of app-core/src/reach/punched.rs, and the page's in rendezvous.js.
const PUNCHED = 'app-core/src/reach/punched.rs';
const payloadVersion = (text) => text?.match(/\bconst VERSION(?:: \w+)? = (\d+);/)?.[1] ?? null;
const PAGE = 'https://rafaelhgoliveira.github.io/live6ix-open/static/rendezvous.js';

const POLL_MS = 15_000;
// What `look` finds, asked again every POLL_MS up to `ms`; an error of one try (the network) is no answer yet.
async function until(ms, what, look, sleep) {
  let last;
  for (let waited = 0; ; waited += POLL_MS) {
    try {
      const found = await look();
      if (found) return found;
    } catch (e) {
      last = e;
    }
    if (waited >= ms) throw new Error(`${what} in ${ms / 60_000} min${last ? ` (${last.message})` : ''}`);
    await sleep(POLL_MS);
  }
}

// The runbook's step 6: the draft v<version> made public, its tag at the commit the App was built from, then the
// Rendezvous page waited for. `commit` stands for the draft's target when nothing proved one (--app);
// `notIncluded` is main's tip, whose commits after the built one stay out. For tests: `shippedKey`, `query` and
// `exec` (gh), `git`, `get` (HTTP), `sleep` and `now`.
export async function publish({ version, manifestPath, work, commit: given, notIncluded }, { shippedKey, query = ghQuery, exec = gh, git = gitOut, get = httpGet, sleep = pause, now = Date.now, log = console.log } = {}) {
  const not = 'not publishing';
  const manifest = signedManifest({ version, manifestPath, work }, shippedKey, not);
  const tag = `v${version}`;
  const entries = releasesOf(tag, query);
  if (entries.length > 1) throw new Error(`${tag} has ${entries.length} releases, and which one is right can't be told from here:\n${entries.map((r) => `${r.html_url}${r.draft ? ' (a draft)' : ''}`).join('\n')}\nOpen each, and delete the drafts whose zip isn't sha256:${manifest.m.sha256}, or all but one that has it: ${not}`);
  const found = query(['release', 'view', tag, '-R', REPO, '--json', 'isDraft,assets,targetCommitish,body,databaseId']);
  if (found === null) throw new Error(`there is no release ${tag} (gh release list -R ${REPO} shows a draft whose tag was reset to untagged-… by its title: give it its tag back): ${not}`);
  const release = JSON.parse(found);
  if (!release.isDraft) throw new Error(`${tag} is already published: publish takes a draft only. What is left is docs/release.md, step 6 (the Rendezvous page) and step 7 (announce)`);
  carriesTheZip(release, manifest, not);

  // The commit. A draft made from --app-run targets the one GitHub attested; any other target is a branch.
  if (given !== undefined && !/^[0-9a-f]{7,40}$/i.test(given)) throw new Error(`--commit ${given} is not a commit's SHA: ${not}`);
  const target = /^[0-9a-f]{40}$/.test(release.targetCommitish) ? release.targetCommitish : null;
  if (!given && !target) throw new Error(`nothing says which commit the App was built from: the draft's target is ${release.targetCommitish}, and an exe given with --app proves none. If you know it, give --commit <sha>: ${not}`);
  git(['fetch', '-q', 'origin', 'main']);
  let commit;
  try {
    commit = git(['rev-parse', '--verify', '-q', `${given ?? target}^{commit}`]);
    git(['merge-base', '--is-ancestor', commit, 'origin/main']);
  } catch {
    throw new Error(`${given ?? target} is no commit of origin/main: ${not}`);
  }
  if (target && commit !== target) throw new Error(`--commit is ${commit}, but the draft targets ${target}: ${not}`);
  if (given) {
    log(`The App was built from ${commit} on your word (--commit): nothing here checks it`);
  } else {
    // The target can be edited on GitHub: the App in the zip is what must come from it.
    const zip = read(join(dirname(manifest.path), manifest.m.file), 'the Release zip');
    same(manifest.m.file, sha256(zip), manifest.m.sha256, 'the manifest');
    const dir = mkdtempSync(join(tmpdir(), 'live6ix-publish-'));
    try {
      const exe = join(dir, 'live6ix-open.exe');
      writeFileSync(exe, readZip(zip).get('live6ix-open.exe'));
      attested(exe, commit, exec);
    } catch (e) {
      throw new Error(`GitHub doesn't attest that the App of ${manifest.m.file} was built from ${commit}, the draft's target (${e.message}). If you built it from there yourself, give --commit ${commit}: ${not}`);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }
  const at = git(['show', `${commit}:app/Cargo.toml`]).match(/^version = "(.+)"/m)?.[1];
  if (at !== version) throw new Error(`${commit} is version ${at}, not ${version}: the App wasn't built from it: ${not}`);
  const payload = payloadVersion(git(['show', `${commit}:${PUNCHED}`]));
  if (!payload) throw new Error(`can't find punched::VERSION in ${PUNCHED} at ${commit}: ${not}`);

  const tagPath = `repos/${REPO}/git/ref/tags/${tag}`;
  const tagNow = () => { const ref = query(['api', tagPath]); return ref && JSON.parse(ref).object.sha; };
  const taken = tagNow();
  if (taken && taken !== commit) throw new Error(`the tag ${tag} already exists, at ${taken}, not at ${commit}, and GitHub would keep it there: ${not}`);

  const latest = query(['api', `repos/${REPO}/releases/latest`]);
  const before = latest && JSON.parse(latest).tag_name;
  if (before && newer(before.slice(1), version)) throw new Error(`${before} is the Latest release, newer than ${tag}: ${not}`);
  const payloadBefore = before && payloadVersion(query(['api', `repos/${REPO}/contents/${PUNCHED}?ref=${before}`, '-H', 'Accept: application/vnd.github.raw']));

  const tip = git(['rev-parse', 'origin/main']);
  const after = git(['log', '--format=%h %s', `${commit}..${tip}`]);
  if (after) {
    log(`On main but not in ${tag}, which was built from ${commit}:\n${after}`);
    if (!(notIncluded?.length >= 7 && tip.startsWith(notIncluded.toLowerCase()))) throw new Error(`main has the commits above, and ${tag} doesn't. If they can wait, and the notes promise none of them, add --not-included ${tip.slice(0, 12)}. If not, delete this draft, then build and sign again (docs/release.md, step 3): ${not}`);
  }

  const { dead, unknown } = await checkLinks(release.body, { tag, commit, assets: release.assets, git, get });
  const wrong = [
    dead.length && `links of the notes that won't open (edit the draft's notes on GitHub):\n${dead.join('\n')}`,
    // At times GitHub answers 429 to /commits/ pages asked for without an account, while /compare/ and /commit/ open.
    unknown.length && `couldn't check these links of the notes:\n${unknown.join('\n')}\nWait some minutes and run publish again. If a /commits/ page keeps getting 429, which GitHub gives to whoever has no account, link the comparison (/compare/<from>...<to>) or the one commit (/commit/<sha>) in its place`,
  ].filter(Boolean);
  if (wrong.length) throw new Error(`${wrong.join('\n')}: ${not}`);

  // Runs of an earlier life of this tag aren't the one that publishing starts.
  const runs = () => JSON.parse(query(['run', 'list', '-R', REPO, '-w', 'rendezvous-pages.yml', '-e', 'release', '-b', tag, '--json', 'databaseId,status,conclusion,url']) ?? '[]');
  const old = new Set(runs().map((r) => r.databaseId));

  const announceIt = `node scripts/release.mjs announce --version ${version}${manifestPath ? ` --manifest "${manifestPath}"` : work ? ` --work "${work}"` : ''}`;
  const changed = payloadBefore !== payload;
  const was = `${payloadBefore ?? 'unknown'} in ${before ?? 'the last release'}`;
  const wait = changed ? `, 10 minutes after the page has it (browsers may keep the old one until then: that version is ${was}) and not much later` : '';
  const left = `No App hears of it before the announcement, so don't announce until all of this holds:
- the tag is at ${commit}: gh api ${tagPath} --jq .object.sha   (if it isn't, stop: the links and the source of ${tag} are another commit's)
- its Rendezvous page run succeeded: gh run list -R ${REPO} -w rendezvous-pages -b ${tag}   (if it failed: gh run rerun <run id> --failed)
- ${PAGE} says const VERSION = ${payload};
Then${wait}: ${announceIt}`;

  // tag_name and target_commitish always go together: a PATCH without the first once reset the tag to untagged-….
  let updated;
  try {
    updated = query(['api', '-X', 'PATCH', `repos/${REPO}/releases/${release.databaseId}`, '--input', '-'], JSON.stringify({ tag_name: tag, target_commitish: commit, draft: false, prerelease: false, make_latest: 'true' }));
  } catch (e) {
    throw new Error(`${e.message}\nGitHub may have published ${tag} all the same. Look: gh release view ${tag} -R ${REPO} --json isDraft\nStill a draft: nothing is public, run publish again. Published: it is public, and publish can't run again. ${left}`);
  }
  if (updated === null) throw new Error(`GitHub found no draft to publish, or this gh login lacks the workflow scope, which it asks for when main's workflows differ from ${commit}'s (gh auth refresh -s workflow). Nothing is public: ${not}`);
  try {
    const is = JSON.parse(updated);
    if (is.draft || is.tag_name !== tag) throw new Error(`GitHub answered with ${is.draft ? 'a draft' : 'a release'} of the tag ${is.tag_name}`);
    log(`Published ${tag} as Latest: https://github.com/${REPO}/releases/tag/${tag}`);
    const sha = await until(60_000, `no tag ${tag}`, tagNow, sleep);
    if (sha !== commit) throw new Error(`the tag ${tag} is at ${sha}, not ${commit}`);
    log(`The tag ${tag} is at ${commit}. Waiting for the Rendezvous page's run`);
    // Its two jobs stop by themselves after 10 minutes each.
    const run = await until(25 * 60_000, `the rendezvous-pages run of ${tag} didn't end`, () => runs().find((r) => !old.has(r.databaseId) && r.status === 'completed'), sleep);
    if (run.conclusion !== 'success') throw new Error(`the rendezvous-pages run of ${tag} ended in ${run.conclusion}: ${run.url}`);
    let served = null;
    // Pages caches for 10 minutes.
    await until(11 * 60_000, `the Rendezvous page didn't get to VERSION ${payload}`, async () => { served = payloadVersion((await get(PAGE)).text); return served === payload; }, sleep).catch((e) => { throw new Error(`${e.message}: it says ${served}`); });
  } catch (e) {
    throw new Error(`${e.message}\n${tag} is public already, and publish can't run again on it. ${left}`);
  }
  log(`The Rendezvous page is up, with VERSION ${payload}${changed ? ` (${was})` : `, as in ${before}`}`);
  log(changed
    ? `Announce at ${new Date(now() + 10 * 60_000).toLocaleTimeString()}, 10 minutes from now (browsers may keep the old page until then), and not much later: the new page takes no Viewer to a Punched link of the Apps out there\n  ${announceIt}`
    : `Announce now:\n  ${announceIt}`);
  return { commit, changed };
}

// Step 7: the manifest of v<version> on the `updates` branch, once its release is published with the very zip it
// names, then waited for where the Apps read it. For tests: `shippedKey` replaces UPDATE_KEY's, `query` runs gh for
// its output, `download` gives a file's bytes, `get` (HTTP) and `sleep`.
export async function announce({ version, manifestPath, work }, { shippedKey, query = ghQuery, download = httpBytes, get = httpGet, sleep = pause, log = console.log } = {}) {
  const not = 'not announcing';
  const manifest = signedManifest({ version, manifestPath, work }, shippedKey, not);
  const { text } = manifest;
  const found = query(['release', 'view', `v${version}`, '-R', REPO, '--json', 'isDraft,assets']);
  if (found === null) throw new Error(`there is no release v${version}: ${not}`);
  const release = JSON.parse(found);
  if (release.isDraft) throw new Error(`v${version} is still a draft: publish it, then announce`);
  carriesTheZip(release, manifest, not);
  // The head first, then the manifest at that very commit, which the new commit goes on top of.
  const head = query(['api', `repos/${REPO}/git/ref/heads/${UPDATES_BRANCH}`]);
  const parent = head === null ? null : JSON.parse(head).object.sha;
  const current = parent && query(['api', `repos/${REPO}/contents/${MANIFEST}?ref=${parent}`, '-H', 'Accept: application/vnd.github.raw']);
  const was = current ? JSON.parse(current).version : null;
  if (was && newer(was, version)) throw new Error(`the ${UPDATES_BRANCH} branch already announces ${was}, newer than ${version}: not announcing`);
  const url = `https://github.com/${REPO}/releases/download/v${version}/${manifest.m.file}`;
  let zip;
  try {
    zip = await download(url);
  } catch (e) {
    throw new Error(`${url} didn't download here (${why(e)}): ${not}`);
  }
  if (sha256(zip) !== manifest.m.sha256) throw new Error(`${url} downloads as ${sha256(zip)}, but the manifest names ${manifest.m.sha256}: ${not}`);
  const commit = putManifest(text, version, parent, { query });
  log(`Announced ${version} (${commit}): every App from 0.6.1 on offers it at its next launch. Waiting for ${MANIFESTS}/${MANIFEST}, which may give the old one for about 5 minutes`);
  // From here on it is announced, whatever this finds.
  let served = 'nothing';
  try {
    await until(8 * 60_000, "this PC didn't get its manifest", async () => {
      try {
        const { status, text: body } = await get(`${MANIFESTS}/${MANIFEST}`);
        served = status === 200 ? body : `HTTP ${status}`;
      } catch (e) {
        served = why(e);
      }
      return served === text;
    }, sleep);
  } catch (e) {
    throw new Error(`${version} is announced (${commit}), but the Apps may not hear of it: ${e.message}. Look at ${MANIFESTS}/${MANIFEST}, whose last answer was:\n${served}`);
  }
  // Each region has a cache of its own.
  log(`This PC gets the manifest of ${version} now, and the Apps everywhere within about 5 minutes`);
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
    if (args[0] === 'publish') {
      await publish({ version: arg('--version'), manifestPath: arg('--manifest'), work: arg('--work'), commit: arg('--commit'), notIncluded: arg('--not-included') });
      process.exit(0);
    }
    if (args[0] === 'announce') {
      await announce({ version: arg('--version'), manifestPath: arg('--manifest'), work: arg('--work') });
      process.exit(0);
    }
    if (args.includes('--publish')) throw new Error('--publish is gone: it published with no check. Upload the draft without it, check it, then: node scripts/release.mjs publish --version <x.y.z> (docs/release.md, step 6)');
    await release({
      app: arg('--app'), appRun: arg('--app-run'), key: arg('--key'), run: arg('--run'), ffmpegExe: arg('--ffmpeg-exe'), ffmpegSource: arg('--ffmpeg-source'),
      version: arg('--version'), work: arg('--work'), whatsNew: arg('--whats-new'),
      upload: !args.includes('--no-upload'), attachManifest: args.includes('--attach-manifest'),
    });
  } catch (e) {
    console.error(`release: ${e.message}`);
    process.exit(1);
  }
}
