// The release procedure (issue #39): scripts/release.mjs on dummy artifacts with a throwaway key made
// in a temp folder, never uploading (gh is a stub). The round trip with the App's verify is the
// fixture app-core/tests/fixtures/manifest-signed.json, made by `signManifest` with a throwaway key
// whose public half is manifest-signed.key: update.rs's a_manifest_from_release_mjs_verifies reads it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ZIP_FILES, assemble, zip } from '../../scripts/release-zip.mjs';
import { MANIFEST, appKey, checkZip, manifestVerifies, publicHex, readZip, release, sha256, signManifest, signedMessage } from '../../scripts/release.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));

// Dummy artifacts as the CI run and MediaMTX's release give them, and a throwaway key, in a fresh folder.
function setup({ encrypted } = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'release test '));
  const { privateKey } = generateKeyPairSync('ed25519');
  const pem = encrypted
    ? privateKey.export({ format: 'pem', type: 'pkcs8', cipher: 'aes-256-cbc', passphrase: 'test passphrase' })
    : privateKey.export({ format: 'pem', type: 'pkcs8' });
  writeFileSync(join(dir, 'test-key.pem'), pem);
  const ffmpeg = Buffer.from('MZ ffmpeg '.repeat(1000));
  const source = Buffer.from('ffmpeg source tar');
  mkdirSync(join(dir, 'ffmpeg-exe'));
  mkdirSync(join(dir, 'ffmpeg-source'));
  writeFileSync(join(dir, 'ffmpeg-exe', 'ffmpeg.exe'), ffmpeg);
  writeFileSync(join(dir, 'ffmpeg-exe', 'ffmpeg.exe.sha256'), `${sha256(ffmpeg)}  ffmpeg.exe\n`);
  writeFileSync(join(dir, 'ffmpeg-exe', 'LICENSE.txt'), 'GNU GENERAL PUBLIC LICENSE\n');
  writeFileSync(join(dir, 'ffmpeg-source', 'ffmpeg-source.tar'), source);
  writeFileSync(join(dir, 'ffmpeg-source', 'ffmpeg-source.tar.sha256'), `${sha256(source)}  ffmpeg-source.tar\n`);
  const mediamtxZip = zip([{ name: 'mediamtx.exe', bytes: Buffer.from('MZ mediamtx') }, { name: 'LICENSE', bytes: Buffer.from('MIT License') }, { name: 'mediamtx.yml', bytes: Buffer.from('logLevel: info') }]);
  writeFileSync(join(dir, 'mediamtx.zip'), mediamtxZip);
  writeFileSync(join(dir, 'Live6ix.exe'), `MZ the App ${publicHex(privateKey)} more of it`);
  const opts = {
    app: join(dir, 'Live6ix.exe'), key: join(dir, 'test-key.pem'), ffmpegExe: join(dir, 'ffmpeg-exe'), ffmpegSource: join(dir, 'ffmpeg-source'),
    mediamtxZip: join(dir, 'mediamtx.zip'), version: '1.2.3', work: join(dir, 'work'), upload: false,
  };
  const calls = [];
  const env = { pins: { ffmpeg: sha256(ffmpeg), mediamtxZip: sha256(mediamtxZip) }, appPublicKey: publicHex(privateKey), exec: (args) => calls.push(args), log: () => {} };
  return { dir, opts, env, calls, done: () => rmSync(dir, { recursive: true, force: true }) };
}

test('a dry run assembles the zip, signs a manifest the App verifies, and uploads nothing', async () => {
  const { opts, env, calls, done } = setup();
  try {
    const out = await release(opts, env);
    assert.deepEqual(calls, [], 'gh never ran');
    const zipBytes = readFileSync(out.zip);
    assert.deepEqual([...readZip(zipBytes).keys()], ZIP_FILES);
    assert.equal(out.manifest, join(opts.work, MANIFEST));
    const manifest = JSON.parse(readFileSync(out.manifest, 'utf8'));
    assert.deepEqual({ ...manifest, signature: undefined }, { version: '1.2.3', sha256: sha256(zipBytes), file: 'Live6ix-1.2.3.zip', size: zipBytes.length, signature: undefined });
    assert.ok(manifestVerifies(readFileSync(out.manifest, 'utf8'), env.appPublicKey));
    assert.deepEqual(out.args.slice(0, 4), ['release', 'create', 'v1.2.3', '-R']);
    assert.ok(out.args.includes('--draft'), 'a draft by default');
    assert.deepEqual(out.args.slice(-3), [out.zip, out.manifest, join(opts.ffmpegSource, 'ffmpeg-source.tar')]);
  } finally {
    done();
  }
});

test('the upload is a draft release unless --publish', async () => {
  const { opts, env, calls, done } = setup();
  try {
    await release({ ...opts, upload: true }, env);
    assert.equal(calls.length, 1);
    assert.ok(calls[0].includes('--draft'));
    await release({ ...opts, upload: true, publish: true }, env);
    assert.ok(!calls[1].includes('--draft'));
  } finally {
    done();
  }
});

test('a CI run is fetched with gh run download, both artifacts', async () => {
  const { opts, env, calls, done } = setup();
  try {
    // The stub "downloads" by copying the dummy artifacts where gh would put them, refusing to
    // overwrite a file as gh does.
    const exec = (args) => {
      calls.push(args);
      if (args[0] !== 'run') return;
      const into = args[args.indexOf('-D') + 1];
      for (const name of ['ffmpeg-exe', 'ffmpeg-source']) {
        mkdirSync(join(into, name), { recursive: true });
        for (const f of readdirSync(opts[name === 'ffmpeg-exe' ? 'ffmpegExe' : 'ffmpegSource'])) writeFileSync(join(into, name, f), readFileSync(join(opts[name === 'ffmpeg-exe' ? 'ffmpegExe' : 'ffmpegSource'], f)), { flag: 'wx' });
      }
    };
    await release({ ...opts, ffmpegExe: undefined, ffmpegSource: undefined, run: '12345' }, { ...env, exec });
    assert.deepEqual(calls[0], ['run', 'download', '12345', '-R', 'RafaelHGOliveira/live6ix-open', '-n', 'ffmpeg-exe', '-n', 'ffmpeg-source', '-D', join(opts.work, 'ci')]);
    // Again into the same folder, as a retry or the dry run's step 4 does.
    await release({ ...opts, ffmpegExe: undefined, ffmpegSource: undefined, run: '12345' }, { ...env, exec });
  } finally {
    done();
  }
});

test('any hash that differs stops it before signing', async () => {
  const cases = [
    ['ffmpeg.exe against its artifact .sha256', (o) => writeFileSync(join(o.ffmpegExe, 'ffmpeg.exe.sha256'), `${'0'.repeat(64)}  ffmpeg.exe\n`), /ffmpeg\.exe is .*ffmpeg\.exe\.sha256/],
    ['ffmpeg.exe against the repo pin', (o, env) => { env.pins.ffmpeg = '1'.repeat(64); }, /app\/ffmpeg\/ffmpeg\.exe\.sha256/],
    ['the source tar', (o) => writeFileSync(join(o.ffmpegSource, 'ffmpeg-source.tar'), 'another source'), /ffmpeg-source\.tar is/],
    ["MediaMTX's zip", (o, env) => { env.pins.mediamtxZip = '2'.repeat(64); }, /app\/mediamtx\.json/],
  ];
  for (const [what, spoil, message] of cases) {
    const { opts, env, calls, done } = setup();
    try {
      spoil(opts, env);
      await assert.rejects(release({ ...opts, upload: true }, env), message, what);
      assert.equal(existsSync(join(opts.work, MANIFEST)), false, `${what}: no manifest`);
      assert.deepEqual(calls, [], `${what}: nothing uploaded`);
    } finally {
      done();
    }
  }
});

test('a zip that carries another file than the one checked is not signed', async () => {
  const { dir, opts, env, calls, done } = setup();
  try {
    // The zip gets an App other than the one hashed in step 3, as if the file changed in between.
    writeFileSync(join(dir, 'other.exe'), 'MZ another App');
    const build = (args) => assemble({ ...args, app: join(dir, 'other.exe') });
    await assert.rejects(release({ ...opts, upload: true }, { ...env, build }), /Live6ix\.exe in the zip is .*not signing/);
    assert.equal(existsSync(join(opts.work, MANIFEST)), false);
    assert.deepEqual(calls, []);
  } finally {
    done();
  }
});

test('it refuses to sign a zip whose files differ from the hashes they were checked with', () => {
  const files = ZIP_FILES.map((name) => ({ name, bytes: Buffer.from(`${name} bytes`) }));
  const expected = Object.fromEntries(files.map(({ name, bytes }) => [name, sha256(bytes)]));
  checkZip(zip(files), expected);
  assert.throws(() => checkZip(zip(files), { ...expected, 'ffmpeg.exe': sha256(Buffer.from('the checked ffmpeg.exe')) }), /ffmpeg\.exe in the zip is .*not signing/);
  assert.throws(() => checkZip(zip([...files, { name: 'extra.exe', bytes: Buffer.from('x') }]), expected), /not signing/);
  assert.throws(() => checkZip(zip(files.slice(1)), expected), /not signing/);
});

test('a key whose public half is not the App\'s is refused before anything is fetched', async () => {
  const { opts, env, calls, done } = setup();
  try {
    await assert.rejects(release({ ...opts, run: '1', ffmpegExe: undefined }, { ...env, appPublicKey: 'ab'.repeat(32) }), /the App verifies with abab.*not signing/);
    assert.deepEqual(calls, []);
  } finally {
    done();
  }
});

test('an App built with another key (a dry run\'s) is refused before anything is fetched', async () => {
  const { opts, env, calls, done } = setup();
  try {
    writeFileSync(opts.app, `MZ the App ${'cd'.repeat(32)}`);
    await assert.rejects(release({ ...opts, run: '1', ffmpegExe: undefined }, env), /doesn't hold the key .*Rebuild it: not signing/);
    assert.deepEqual(calls, []);
  } finally {
    done();
  }
});

test('an encrypted key file asks its passphrase', async () => {
  const { opts, env, done } = setup({ encrypted: true });
  try {
    const asked = [];
    const out = await release(opts, { ...env, ask: async (prompt) => { asked.push(prompt); return 'test passphrase'; } });
    assert.deepEqual(asked, ['Passphrase of the update key: ']);
    assert.ok(manifestVerifies(readFileSync(out.manifest, 'utf8'), env.appPublicKey));
  } finally {
    done();
  }
});

test('the App\'s key is UPDATE_KEY\'s, or LIVE6IX_UPDATE_KEY\'s as for the build of a dry run', () => {
  assert.equal(appKey({}), 'a5d958523040656cba23f150d130850d273709f8b254b666f0b6d0b89ac241bd', 'the shipped Live6ix Local update key (#40)');
  assert.equal(appKey({ LIVE6IX_UPDATE_KEY: 'AB'.repeat(32) }), 'ab'.repeat(32));
});

test('the manifest is what update.rs verifies: the committed fixture, signed by signManifest', () => {
  const text = readFileSync(join(ROOT, 'app-core/tests/fixtures/manifest-signed.json'), 'utf8');
  const key = readFileSync(join(ROOT, 'app-core/tests/fixtures/manifest-signed.key'), 'utf8').trim();
  assert.ok(manifestVerifies(text, key));
  assert.equal(signedMessage('windows', '0.2.0', 'Live6ix-0.2.0.zip', 'a'.repeat(64)), `screen-share-update\nwindows\n0.2.0\nLive6ix-0.2.0.zip\n${'a'.repeat(64)}`);
  const { privateKey } = generateKeyPairSync('ed25519');
  const fresh = signManifest(privateKey, { version: '0.2.0', file: 'Live6ix-0.2.0.zip', hash: 'A'.repeat(64), size: 1 });
  assert.equal(JSON.parse(fresh).sha256, 'a'.repeat(64), 'signed lowercase, as update.rs compares it');
  assert.ok(manifestVerifies(fresh, publicHex(privateKey)));
  assert.ok(!manifestVerifies(fresh, key), 'another key');
});

test('nothing in CI runs the release script or reads the update key', () => {
  const dir = join(ROOT, '.github', 'workflows');
  for (const name of readdirSync(dir)) {
    const text = readFileSync(join(dir, name), 'utf8');
    assert.doesNotMatch(text, /release\.mjs|update key|LIVE6IX_UPDATE_KEY|\.pem/i, name);
  }
});
