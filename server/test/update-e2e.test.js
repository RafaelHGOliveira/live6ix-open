// The parts of app/tests/update-e2e.mjs (issue #92) that need no App: what it serves, which release it
// updates from and what it calls wrong. The script itself runs a release's exe, on Windows, by hand.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { APP, faults, run, underTest, updatesFrom } from '../../app/tests/update-e2e.mjs';
import { zip, zipName } from '../../scripts/release-zip.mjs';
import { MANIFEST, sha256, signManifest } from '../../scripts/release.mjs';

const NEW_APP = Buffer.from('MZ the new App');

// A folder of the test's, deleted at its end.
function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), 'update test '));
  t.after(() => rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }));
  return dir;
}

// A work folder as release.mjs leaves it, whose zip holds `names`.
function workFolder(t, names) {
  const work = folder(t);
  const bytes = zip(names.map((name) => ({ name, bytes: name === APP ? NEW_APP : Buffer.from(name) })));
  const { privateKey } = generateKeyPairSync('ed25519');
  writeFileSync(join(work, zipName('0.8.1')), bytes);
  writeFileSync(join(work, MANIFEST), signManifest(privateKey, { version: '0.8.1', file: zipName('0.8.1'), hash: sha256(bytes), size: bytes.length }));
  return { work, bytes };
}

test('the work folder is served at the paths the App asks for, and a zip without live6ix-open.exe stops the run', (t) => {
  const { work, bytes } = workFolder(t, [APP, 'LICENSE.md']);
  const { version, exe, served } = underTest(work);
  assert.deepEqual([version, exe], ['0.8.1', sha256(NEW_APP)]);
  assert.deepEqual(Object.keys(served), ['/version-windows.json', '/download/v0.8.1/Live6ix-0.8.1.zip']);
  assert.deepEqual(served['/download/v0.8.1/Live6ix-0.8.1.zip'], bytes);
  assert.throws(() => underTest(workFolder(t, ['ffmpeg.exe', 'LICENSE.md']).work), /Live6ix-0\.8\.1\.zip holds no live6ix-open\.exe/);
});

test('it updates from the newest release before the one under test, 0.8.0 at the oldest', () => {
  const published = ['v0.8.1', 'v0.8.0', 'v0.7.0', 'v0.10.0', 'v0.9.0', 'ffmpeg-n9.0.2-22-g46d8f462ee-screen-share-f36023187d65'];
  assert.equal(updatesFrom(published, '0.8.1'), '0.8.0', 'not itself, published by then or not');
  assert.equal(updatesFrom(published, '0.8.2'), '0.8.1');
  assert.equal(updatesFrom(published, '0.11.0'), '0.10.0', 'by number, not by letter');
  assert.equal(updatesFrom([], '0.8.2', '0.8.0'), '0.8.0', 'the one given');
  assert.throws(() => updatesFrom(published, '0.8.0'), /0\.7\.0 takes no zip without an ffmpeg\.exe/);
  assert.throws(() => updatesFrom([], '0.8.1', '0.6.1'), /oldest that can update is 0\.8\.0/);
  assert.throws(() => updatesFrom([], '0.8.1', '0.8.1'), /no version before 0\.8\.1/);
  assert.throws(() => updatesFrom([], '0.8.1', 'v0.8.0'), /no version before/);
  assert.throws(() => updatesFrom(['v0.8.1'], '0.8.1'), /no release before 0\.8\.1/);
});

test('an update that worked has no fault, and each thing that can go wrong is named', (t) => {
  const dir = folder(t);
  const files = [APP, 'LICENSE.md'];
  writeFileSync(join(dir, 'LICENSE.md'), 'license');
  writeFileSync(join(dir, APP), NEW_APP);
  writeFileSync(join(dir, `${APP}.old`), 'MZ the old App');
  const good = { said: '\n  Live6ix\n\n  Updated from 0.8.0 to 0.8.1\n', folder: dir, files, from: '0.8.0', version: '0.8.1', exe: sha256(NEW_APP) };
  assert.deepEqual(faults(good), [], 'the .old may stay until the next launch');

  assert.deepEqual(faults({ ...good, said: 'A new version is ready: 0.8.1 (you have 0.8.0).' }), ['no App said "Updated from 0.8.0 to 0.8.1"']);
  writeFileSync(join(dir, `${APP}.1234.new`), 'half');
  writeFileSync(join(dir, `${APP}.1234.zip`), 'half');
  assert.deepEqual(faults(good), [`the update left ${APP}.1234.new, ${APP}.1234.zip`]);
  writeFileSync(join(dir, APP), 'MZ the old App');
  assert.equal(faults(good)[0], `${APP} is ${sha256(Buffer.from('MZ the old App'))}, not the zip's ${sha256(NEW_APP)}`);
  // An alternate data stream on NTFS, a file of that name elsewhere.
  writeFileSync(join(dir, `${APP}:Zone.Identifier`), '[ZoneTransfer]\r\nZoneId=3\r\n');
  assert.ok(faults(good).includes(`${APP} has a Mark of the Web`));
  rmSync(join(dir, APP));
  assert.ok(faults(good).includes(`${APP} is gone, not the zip's ${sha256(NEW_APP)}`));
});

// Node in the App's place, running `script`.
const standIn = (script) => [process.execPath, '-e', script];

test('the App gets the work folder and nothing else, keeps its files in the run\'s folder, and is heard to its end', async (t) => {
  const { work, bytes } = workFolder(t, [APP]);
  const dir = folder(t);
  const said = await run(standIn(`(async () => {
    const env = process.env;
    const get = (path) => fetch(env.SCREEN_SHARE_UPDATES + path);
    const m = await (await get('/version-windows.json')).json();
    const zip = await (await get('/download/v' + m.version + '/' + m.file)).arrayBuffer();
    console.log(JSON.stringify([m.version, zip.byteLength, (await get('/notes.md')).status, env.SCREEN_SHARE_UPDATE, env.SCREEN_SHARE_FFMPEG, env.SCREEN_SHARE_CONFIG]));
    console.error('its last word');
  })()`), { dir, served: underTest(work).served });
  assert.deepEqual(JSON.parse(said.split('\n').find((line) => line.startsWith('['))), ['0.8.1', bytes.length, 404, 'yes', join(dir, 'no-ffmpeg.exe'), join(dir, 'config.json')]);
  assert.match(said, /its last word/);
});

test('an App that doesn\'t end is stopped and fails the run', async (t) => {
  await assert.rejects(run(standIn('console.log("waiting"); setInterval(() => {}, 1000)'), { dir: folder(t), served: {}, ms: 1500 }), /still running after 1\.5 s/);
});

test('every variable the script sets is one the App reads', () => {
  const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), 'utf8');
  const app = ['app/src/main.rs', 'app/src/paths.rs', 'app-core/src/update.rs', 'app-core/src/interfaces.rs'].map(read).join('\n');
  const set = [...read('app/tests/update-e2e.mjs').matchAll(/\b(SCREEN_SHARE_\w+): /g)].map(([, name]) => name);
  assert.equal(set.length, 8, set.join(' '));
  for (const name of set) assert.match(app, new RegExp(`"${name}"`), name);
  assert.match(app, new RegExp(`APP_ENTRY: &str = "${APP}"`));
});
