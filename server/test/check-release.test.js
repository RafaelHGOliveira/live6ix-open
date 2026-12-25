// The parts of scripts/check-release.mjs that need no App: what it calls wrong in a package, in a first run and in an
// e2e's end. The script itself runs a release's exe, on Windows, by hand (docs/release.md, step 5).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { NOTICES, e2eFaults, firstRun, packaged } from '../../scripts/check-release.mjs';
import { zip, zipName } from '../../scripts/release-zip.mjs';
import { MANIFEST, publicHex, sha256, signManifest } from '../../scripts/release.mjs';

const { privateKey } = generateKeyPairSync('ed25519');
const PUBLIC = publicHex(privateKey);
const APP = 'live6ix-open.exe';

function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), 'check release '));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

// An exe with what the check reads in it: the level its manifest asks for and VS_FIXEDFILEINFO's version (0.8.6).
function exe({ level = 'requireAdministrator', minor = 8 } = {}) {
  const info = Buffer.alloc(16);
  info.writeUInt32LE(0xfeef04bd, 0);
  info.writeUInt32LE(0x00010000, 4);
  info.writeUInt32LE(minor, 8);
  info.writeUInt32LE(6 * 65536, 12);
  return Buffer.concat([Buffer.from(`MZ <requestedExecutionLevel level="${level}"/>`), info]);
}

// A work folder as release.mjs leaves it for 0.8.6, with `entries` in its zip.
function work(t, entries = [{ name: APP, bytes: exe() }], key = privateKey) {
  const dir = folder(t);
  const bytes = zip(entries);
  writeFileSync(join(dir, zipName('0.8.6')), bytes);
  writeFileSync(join(dir, MANIFEST), signManifest(key, { version: '0.8.6', file: zipName('0.8.6'), hash: sha256(bytes), size: bytes.length }));
  return dir;
}

test('a signed package with the App alone is right, and its App comes back', (t) => {
  const { faults, app } = packaged(work(t), PUBLIC);
  assert.deepEqual(faults, []);
  assert.deepEqual(app, exe());
});

test('a package is wrong by its key, its zip, what the zip holds, the version or the level', (t) => {
  const says = (dir, wanted) => {
    const { faults } = packaged(dir, PUBLIC);
    assert.equal(faults.length, 1, faults.join('\n'));
    assert.match(faults[0], wanted);
  };
  says(work(t, undefined, generateKeyPairSync('ed25519').privateKey), /isn't signed with UPDATE_KEY's own key/);
  says(work(t, [{ name: APP, bytes: exe() }, { name: 'LICENSE.md', bytes: Buffer.from('x') }]), /holds live6ix-open\.exe, LICENSE\.md, not live6ix-open\.exe alone/);
  says(work(t, [{ name: 'other.exe', bytes: exe() }]), /holds other\.exe, not/);
  says(work(t, [{ name: APP, bytes: exe({ minor: 7 }) }]), /says it is version 0\.7\.6, not 0\.8\.6/);
  says(work(t, [{ name: APP, bytes: exe({ level: 'asInvoker' }) }]), /asks Windows for asInvoker, not requireAdministrator/);
  const rebuilt = work(t);
  writeFileSync(join(rebuilt, zipName('0.8.6')), zip([{ name: APP, bytes: Buffer.concat([exe(), Buffer.from('more')]) }]));
  says(rebuilt, /the manifest says/);
  const gone = work(t);
  rmSync(join(gone, zipName('0.8.6')));
  says(gone, /isn't in the folder/);
});

test('a first run is right only with an inventory, the pinned FFmpeg and the five notices', (t) => {
  const local = folder(t);
  // The App's own message, as the contract has it.
  const ran = { status: 0, stdout: readFileSync(new URL('../../docs/protocol/inventory.json', import.meta.url)) };
  const pin = sha256(Buffer.from('ffmpeg'));
  assert.equal(firstRun({ status: 1, stdout: Buffer.alloc(0) }, local, pin).length, 4);
  mkdirSync(join(local, 'bin'));
  mkdirSync(join(local, 'notices'));
  writeFileSync(join(local, 'bin', 'ffmpeg.exe'), 'ffmpeg');
  for (const name of NOTICES) writeFileSync(join(local, 'notices', name), name);
  assert.deepEqual(firstRun(ran, local, pin), []);
  // The App ends with code 0 whatever its FFmpeg could run.
  assert.match(firstRun({ status: 0, stdout: Buffer.alloc(0) }, local, pin).join(), /no encoder at all/);
  assert.match(firstRun({ status: 0, stdout: Buffer.from('{"encoders":[]}') }, local, pin).join(), /no encoder at all/);
  assert.match(firstRun({ status: 0, stdout: Buffer.from('{"encoders":[{"codec":"h264","encoder":"libopenh264"}]}') }, local, pin).join(), /no GPU encoder in its inventory: libopenh264/);
  assert.match(firstRun({ ...ran, status: null, error: { code: 'ETIMEDOUT' } }, local, pin).join(), /ETIMEDOUT/);
  assert.match(firstRun(ran, local, 'another').join(), /ffmpeg\.exe is .*, not/);
  rmSync(join(local, 'notices', NOTICES[0]));
  assert.match(firstRun(ran, local, pin).join(), /the notices are/);
});

test('the notices it looks for are the ones app/build.rs embeds', () => {
  const source = readFileSync(new URL('../../app/build.rs', import.meta.url), 'utf8');
  for (const name of NOTICES) assert.ok(source.includes(`"${name}"`), name);
});

test('an e2e that ended with code 0 but never said ok did not pass', () => {
  assert.deepEqual(e2eFaults('x', { status: 0, stdout: 'done\r\nok\r\n' }), []);
  assert.match(e2eFaults('x', { status: 0, stdout: '' })[0], /x ended with code 0, last line ""/);
  assert.match(e2eFaults('x', { status: 1, stdout: 'ok\n' })[0], /code 1/);
  assert.match(e2eFaults('x', { status: null, signal: 'SIGKILL', stdout: null })[0], /SIGKILL/);
});
