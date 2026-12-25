// What an agent can check of a signed release before it is published (docs/release.md, step 5), in one command that
// fails when any of it does. Windows only, on the PC that signed, with nobody playing on it: the last check records the
// main monitor for about a minute. No window, no sound, no UAC or Firewall prompt; it writes to a temporary folder only.
//
//   node scripts/check-release.mjs <work folder>     # release.mjs's: build\release-<version>
//
// 1. package: the manifest is signed with UPDATE_KEY's own key and names the zip beside it; the zip holds
//    live6ix-open.exe alone, of that version, which asks for administrator rights.
// 2. first run: that exe alone in a folder whose path has a space and an accent, with no FFmpeg around, lists the PC's
//    encoders, a GPU's among them, and unpacks the pinned ffmpeg.exe and the notices.
// 3. update: app/tests/update-e2e.mjs. 4. Clip: app/tests/clip-close-e2e.mjs, on the zip's exe.
//
// Every check runs even after one fails; 2 and 4 can't without a zip that opens. The last line is "ok" only when all
// passed. The parts that need no App are tested in server/test/check-release.test.js.
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ZIP_FILES, zipName } from './release-zip.mjs';
import { MANIFEST, appKey, exeLevels, exeVersions, manifestVerifies, readZip, sha256 } from './release.mjs';

const ROOT = fileURLToPath(new URL('..', import.meta.url));
const [APP] = ZIP_FILES;
// What app/build.rs embeds with FFmpeg.
export const NOTICES = ['ADDITIONAL-PERMISSION.md', 'FFMPEG-LICENSE.txt', 'FFMPEG-SOURCE.txt', 'LICENSE.md', 'THIRD-PARTY-NOTICES.md'];

// Check 1: what is wrong with the work folder, one line each, and the zip's App (undefined when it can't be read).
export function packaged(work, publicKey) {
  const text = readFileSync(join(work, MANIFEST), 'utf8');
  const { version, file, sha256: hash, size } = JSON.parse(text);
  const faults = [];
  if (!manifestVerifies(text, publicKey)) faults.push(`${MANIFEST} isn't signed with UPDATE_KEY's own key`);
  if (file !== zipName(version)) faults.push(`${MANIFEST} names ${file}, not ${zipName(version)}`);
  const path = join(work, zipName(version));
  if (!existsSync(path)) return { faults: [...faults, `${zipName(version)} isn't in the folder`] };
  const zip = readFileSync(path);
  if (sha256(zip) !== hash || zip.length !== size) faults.push(`${zipName(version)} is ${sha256(zip)}, ${zip.length} bytes; the manifest says ${hash}, ${size}`);
  const entries = readZip(zip);
  if ([...entries.keys()].join() !== ZIP_FILES.join()) faults.push(`the zip holds ${[...entries.keys()].join(', ') || 'nothing'}, not ${ZIP_FILES.join(', ')} alone`);
  const app = entries.get(APP);
  if (!app) return { faults };
  if (exeVersions(app).join() !== version) faults.push(`${APP} says it is version ${exeVersions(app).join(' and ') || '(none)'}, not ${version}`);
  if (exeLevels(app).join() !== 'requireAdministrator') faults.push(`${APP} asks Windows for ${exeLevels(app).join(' and ') || 'no execution level'}, not requireAdministrator (ADR 0009)`);
  return { faults, app };
}

// The encoders `inventory` lists, by name: none when its output isn't an inventory.
export function encoders(ran) {
  try { return JSON.parse(`${ran.stdout}`).encoders.map((e) => e.encoder); } catch { return []; }
}

// Check 2, once the App has run (`ran`, spawnSync's): what is wrong with that and with what it unpacked into `local`.
export function firstRun(ran, local, pin) {
  const faults = [];
  if (ran.status !== 0) faults.push(`inventory ended with ${ran.error?.code ?? ran.signal ?? `code ${ran.status}`}`);
  // `inventory` ends with code 0 even when its FFmpeg ran no encoder. libopenh264 alone is what is left when a GPU's
  // don't start, and the Clip check would pass on it: the PC that signs has a GPU with encoders.
  const found = encoders(ran);
  if (!found.some((name) => name !== 'libopenh264')) faults.push(`no GPU encoder in its inventory: ${found.join(', ') || 'no encoder at all'}`);
  const ffmpeg = join(local, 'bin', 'ffmpeg.exe');
  const hash = existsSync(ffmpeg) ? sha256(readFileSync(ffmpeg)) : 'missing';
  if (hash !== pin) faults.push(`the unpacked ffmpeg.exe is ${hash}, not app/ffmpeg/ffmpeg.exe.sha256's ${pin}`);
  const notices = existsSync(join(local, 'notices')) ? readdirSync(join(local, 'notices')).sort() : [];
  if (notices.join() !== NOTICES.join()) faults.push(`the notices are ${notices.join(', ') || 'missing'}, not ${NOTICES.join(', ')}`);
  return faults;
}

// Checks 3 and 4: an e2e passed only if it ended with code 0 and "ok" as its last line.
export function e2eFaults(name, ran) {
  const last = `${ran.stdout ?? ''}`.trim().split(/\r?\n/).at(-1);
  return ran.status === 0 && last === 'ok' ? [] : [`${name} ended with ${ran.error?.code ?? ran.signal ?? `code ${ran.status}`}, last line "${last}"`];
}

function main(work) {
  if (process.platform !== 'win32') throw new Error('the App runs on Windows only');
  if (!work) throw new Error('give the work folder of the release: build\\release-<version>');
  // The caller's own settings (SCREEN_SHARE_FFMPEG above all) would stand in for what the release carries.
  const clean = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^(?:SCREEN_SHARE_|LIVE6IX_)/i.test(name)));
  let failed = false;
  const check = (name, run) => {
    let faults;
    try { faults = run(); } catch (e) { faults = [e.message]; }
    console.log(`${faults.length ? 'FAIL' : 'pass'}  ${name}${faults.map((f) => `\n      ${f}`).join('')}`);
    failed ||= faults.length > 0;
  };
  const e2e = (name, arg) => {
    const ran = spawnSync(process.execPath, [join(ROOT, 'app', 'tests', name), arg], { cwd: ROOT, env: clean, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
    process.stdout.write(ran.stdout ?? '');
    return e2eFaults(name, ran);
  };
  const dir = mkdtempSync(join(tmpdir(), 'live6ix ção '));
  try {
    const folder = join(dir, 'app');
    const exe = join(folder, APP);
    const needsApp = (run) => () => (existsSync(exe) ? run() : [`not run: the zip gave no ${APP}`]);
    check('package', () => {
      const { faults, app } = packaged(work, appKey({}));
      mkdirSync(folder);
      if (app) writeFileSync(exe, app);
      return faults;
    });
    check('first run', needsApp(() => {
      const local = join(dir, 'local');
      const env = { ...clean, __COMPAT_LAYER: 'RunAsInvoker', SCREEN_SHARE_HEADLESS: '1', SCREEN_SHARE_DIRECT_LOOPBACK: '1', SCREEN_SHARE_CONFIG: join(dir, 'config.json'), SCREEN_SHARE_CLIPS: join(dir, 'clips'), SCREEN_SHARE_LOCAL: local };
      // Windows keeps one PATH whatever its case (`Path`).
      for (const name of Object.keys(env)) if (name.toUpperCase() === 'PATH') delete env[name];
      env.PATH = `${process.env.SystemRoot}\\System32;${process.env.SystemRoot}`;
      // What it prints has window titles, which can carry secrets: only the encoders are shown.
      const ran = spawnSync(exe, ['inventory'], { cwd: folder, env, windowsHide: true, timeout: 120_000, stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 1 << 26 });
      console.log(`encoders: ${encoders(ran).join(', ')}`);
      return firstRun(ran, local, readFileSync(join(ROOT, 'app', 'ffmpeg', 'ffmpeg.exe.sha256'), 'utf8').trim().split(/\s+/)[0].toLowerCase());
    }));
    check('update', () => e2e('update-e2e.mjs', work));
    check('Clip', needsApp(() => e2e('clip-close-e2e.mjs', exe)));
  } finally {
    // An antivirus still reading an unpacked file is no fault of the release.
    try { rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch (e) { console.error(`check-release: left behind ${dir} (${e.code})`); }
  }
  if (failed) throw new Error("don't publish this release");
  console.log('ok');
}

// By real path: started through a junction, it must not end with code 0 having checked nothing.
if (process.argv[1] && existsSync(process.argv[1]) && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  try {
    main(process.argv[2] && resolve(process.argv[2]));
  } catch (e) {
    console.error(`check-release: ${e.message}`);
    process.exitCode = 1;
  }
}
