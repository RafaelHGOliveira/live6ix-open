// The Windows e2e of issue #92: the last release's App updates itself to the build about to be released. A
// break here strands every installed App on its version, and nobody would see it before the announcement.
// Windows only, run by hand between the draft and its publication (docs/release.md, step 5).
//
//   node app/tests/update-e2e.mjs <work folder> [version to update from]
//
// The work folder is release.mjs's, build\release-<version>\: the signed version-windows.json and the zip it
// names. The version to update from is the newest one published before it, or the one given, 0.8.0 at the
// oldest: the Apps up to 0.7.0 take no zip without an ffmpeg.exe (ADR 0007). Needs Node 22 or later, and `gh`
// logged in, which downloads that release's zip. It gives the old App the work folder through a local
// server, at the paths GitHub's has, and checks that:
// - the zip holds live6ix-open.exe, the one file the update takes out of it;
// - the old App updates by itself and the new one says so ("Updated from <old> to <new>");
// - the live6ix-open.exe now in its folder is the zip's (SHA-256), with no Mark of the Web
//   (Zone.Identifier);
// - nothing else is left in that folder: at most the old exe's `.old`, which goes at the next launch.
//
// SCREEN_SHARE_FFMPEG names a file that doesn't exist, so the new App stops right after the update, before it
// opens a port or asks the router for anything; so does the old one when it takes no update. No UAC and no
// Firewall prompt, and nothing is written outside a temporary folder. The pure parts are tested in
// server/test/update-e2e.test.js.
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isVersion, zipName } from '../../scripts/release-zip.mjs';
import { MANIFEST, REPO, newer, readZip, sha256 } from '../../scripts/release.mjs';

// update.rs's APP_ENTRY.
export const APP = 'live6ix-open.exe';
const OLDEST = '0.8.0';
const RUN_MS = 180_000;

// The release in the work folder: its version, the SHA-256 of the live6ix-open.exe its zip holds, and what
// the server gives, by path (update.rs's `manifest_url` and `zip_url`).
export function underTest(work) {
  const manifest = readFileSync(join(work, MANIFEST), 'utf8');
  const { version, file } = JSON.parse(manifest);
  const zip = readFileSync(join(work, file));
  const app = readZip(zip).get(APP);
  if (!app) throw new Error(`${file} holds no ${APP}: every installed App would refuse it`);
  return { version, exe: sha256(app), served: { [`/${MANIFEST}`]: manifest, [`/download/v${version}/${file}`]: zip } };
}

// The version to update from: `asked`, else the newest before `version` among the `published` tags.
export function updatesFrom(published, version, asked) {
  const before = published.map((tag) => tag.replace(/^v/, '')).filter((v) => isVersion(v) && newer(version, v)).sort((a, b) => (newer(a, b) ? -1 : 1));
  const from = asked ?? before[0];
  if (!from) throw new Error(`no release before ${version} to update from`);
  if (!isVersion(from) || !newer(version, from)) throw new Error(`${from} is no version before ${version}`);
  if (newer(OLDEST, from)) throw new Error(`the App ${from} takes no zip without an ffmpeg.exe (ADR 0007): the oldest that can update is ${OLDEST}`);
  return from;
}

// Runs the old App (`command`) with `served` as the only place it reads updates from and everything it keeps
// under `dir`, until it and the one it restarts into have ended. Returns what both said.
export async function run(command, { dir, served, ms = RUN_MS }) {
  const server = createServer((req, res) => {
    res.statusCode = served[req.url] ? 200 : 404;
    res.end(served[req.url]);
  });
  await new Promise((listening) => server.listen(0, '127.0.0.1', listening));
  const app = spawn(command[0], command.slice(1), {
    env: { ...process.env, SCREEN_SHARE_HEADLESS: '1', SCREEN_SHARE_DIRECT_LOOPBACK: '1', SCREEN_SHARE_UPDATE: 'yes', SCREEN_SHARE_UPDATES: `http://127.0.0.1:${server.address().port}`, SCREEN_SHARE_FFMPEG: join(dir, 'no-ffmpeg.exe'), SCREEN_SHARE_CONFIG: join(dir, 'config.json'), SCREEN_SHARE_CLIPS: join(dir, 'clips'), SCREEN_SHARE_LOCAL: join(dir, 'local') },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let said = '';
  for (const output of [app.stdout, app.stderr]) output.setEncoding('utf8').on('data', (text) => { said += text; });
  let late;
  try {
    await new Promise((ended, failed) => {
      app.on('error', failed);
      app.on('close', ended);
      late = setTimeout(() => {
        // The old App waits for the one it restarted into (restart.rs): both go.
        spawnSync('taskkill', ['/T', '/F', '/PID', String(app.pid)]);
        app.kill();
        failed(new Error(`the App was still running after ${ms / 1000} s. It said:\n${said}`));
      }, ms);
    });
  } finally {
    clearTimeout(late);
    server.close();
  }
  return said;
}

// Whether Windows would treat the file as downloaded from the internet (its Mark of the Web).
function marked(path) {
  try {
    readFileSync(`${path}:Zone.Identifier`);
    return true;
  } catch {
    return false;
  }
}

// What went wrong, one line each: `said` is what the Apps said, `folder` the old one's, which held `files`.
export function faults({ said, folder, files, from, version, exe }) {
  const found = [];
  const app = join(folder, APP);
  if (!said.includes(`Updated from ${from} to ${version}`)) found.push(`no App said "Updated from ${from} to ${version}"`);
  const now = existsSync(app) ? sha256(readFileSync(app)) : 'gone';
  if (now !== exe) found.push(`${APP} is ${now}, not the zip's ${exe}`);
  if (marked(app)) found.push(`${APP} has a Mark of the Web`);
  const left = readdirSync(folder).filter((name) => !files.includes(name) && name !== `${APP}.old`);
  if (left.length) found.push(`the update left ${left.join(', ')}`);
  return found;
}

async function main(work, asked) {
  if (process.platform !== 'win32') throw new Error('the App runs on Windows only');
  if (!work) throw new Error('give the work folder of the release: build\\release-<version>');
  const { version, exe, served } = underTest(resolve(work));
  const gh = (...args) => execFileSync('gh', [...args, '-R', REPO], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });
  const published = asked ? [] : JSON.parse(gh('release', 'list', '--exclude-drafts', '--exclude-pre-releases', '--limit', '100', '--json', 'tagName')).map((r) => r.tagName);
  const from = updatesFrom(published, version, asked);
  const dir = mkdtempSync(join(tmpdir(), 'update-e2e-'));
  try {
    gh('release', 'download', `v${from}`, '-p', zipName(from), '-D', dir);
    const files = readZip(readFileSync(join(dir, zipName(from))));
    const folder = join(dir, 'app');
    mkdirSync(folder);
    for (const [name, bytes] of files) writeFileSync(join(folder, name), bytes);
    // The releases up to 0.8.3 ask for administrator rights (ADR 0008): run without them, Windows asks nothing.
    process.env.__COMPAT_LAYER = 'RunAsInvoker';
    const said = await run([join(folder, APP)], { dir, served });
    const wrong = faults({ said, folder, files: [...files.keys()], from, version, exe });
    if (wrong.length) throw new Error(`the App ${from} doesn't update to ${version}:\n${wrong.join('\n')}\nIt said:\n${said}`);
    console.log(`the App ${from} updated itself to ${version}: ${APP} ${exe}`);
    console.log('ok');
  } finally {
    rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    await main(...process.argv.slice(2));
  } catch (e) {
    console.error(`update-e2e: ${e.message}`);
    process.exitCode = 1;
  }
}
