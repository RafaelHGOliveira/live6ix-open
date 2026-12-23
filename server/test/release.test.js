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
import { MANIFEST, REPO, SOURCE_PIN_PLACEHOLDER, UPDATES_BRANCH, announce, appKey, checkZip, exeVersions, manifestVerifies, publicHex, readZip, release, sha256, signManifest, signedMessage } from '../../scripts/release.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));

// What winresource leaves in the exe: the start of a VS_FIXEDFILEINFO.
function versionInfo(version) {
  const [major, minor, patch] = version.split('.').map(Number);
  const b = Buffer.alloc(52);
  b.writeUInt32LE(0xfeef04bd, 0);
  b.writeUInt32LE(0x00010000, 4);
  b.writeUInt32LE(major * 65536 + minor, 8);
  b.writeUInt32LE(patch * 65536, 12);
  return b;
}

// Dummy artifacts as the CI run gives them, and a throwaway key, in a fresh folder.
function setup({ encrypted = true } = {}) {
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
  // The App as a release build leaves it: the update key and the hash of the ffmpeg.exe it carries, as text, and its version.
  const app = (version) => Buffer.concat([Buffer.from(`MZ the App ${publicHex(privateKey)} more of it ${sha256(ffmpeg)} and the rest`), versionInfo(version)]);
  writeFileSync(join(dir, 'live6ix-open.exe'), app('1.2.3'));
  const opts = {
    app: join(dir, 'live6ix-open.exe'), key: join(dir, 'test-key.pem'), ffmpegExe: join(dir, 'ffmpeg-exe'), ffmpegSource: join(dir, 'ffmpeg-source'),
    version: '1.2.3', work: join(dir, 'work'), upload: false,
  };
  const calls = [];
  const { query, asked } = github();
  // The throwaway key stands for UPDATE_KEY's own (`shippedKey`): a real run, unless a test says otherwise.
  const env = { pins: { ffmpeg: sha256(ffmpeg), source: sha256(source) }, appPublicKey: publicHex(privateKey), shippedKey: publicHex(privateKey), exec: (args) => calls.push(args), query, ask: async () => 'test passphrase', log: () => {} };
  return { dir, opts, env, calls, asked, source, privateKey, app, done: () => rmSync(dir, { recursive: true, force: true }) };
}

// gh's answers, stubbed: `releases` maps a tag to the release `gh release view --json` gives (none
// by default), `branch` is the `updates` branch's head and `current` the manifest on it (none by
// default); a tree or a commit answers a made-up sha, a ref write the ref at the sha it was given.
// `ref` replaces a ref write's answer: a function that throws (GitHub refusing) or returns null (a 404).
function github({ releases = {}, branch = null, current = null, ref } = {}) {
  const asked = [];
  const query = (args, input) => {
    asked.push({ args, input });
    if (args[0] === 'release') return releases[args[2]] ? JSON.stringify(releases[args[2]]) : null;
    if (args[1].includes('/contents/')) return current;
    if (args.length === 2) return branch && JSON.stringify({ object: { sha: branch } });
    if (args[3].includes('/git/refs')) return ref ? ref() : JSON.stringify({ object: { sha: JSON.parse(input).sha } });
    return JSON.stringify({ sha: `sha${asked.length}` });
  };
  return { query, asked };
}

const writes = (asked) => asked.filter((q) => q.args.includes('-X'));

// The source release of setup()'s tar: FFmpeg's version and the tar's hash, 12 digits.
const tagOf = (source) => `ffmpeg-${readFileSync(join(ROOT, 'app', 'ffmpeg', 'release.txt'), 'utf8').trim()}-${sha256(source).slice(0, 12)}`;

test('--no-upload assembles the zip, signs a manifest the App verifies, and uploads nothing', async () => {
  const { opts, env, calls, done } = setup();
  try {
    const out = await release(opts, env);
    assert.deepEqual(calls, [], 'gh never ran');
    const zipBytes = readFileSync(out.zip);
    assert.deepEqual([...readZip(zipBytes).keys()], ZIP_FILES);
    assert.deepEqual([...readZip(zipBytes).keys()].filter((name) => name.endsWith('.exe')), ['live6ix-open.exe'], 'the App is its only program (ADR 0007)');
    assert.equal(out.manifest, join(opts.work, MANIFEST));
    const manifest = JSON.parse(readFileSync(out.manifest, 'utf8'));
    assert.deepEqual({ ...manifest, signature: undefined }, { version: '1.2.3', sha256: sha256(zipBytes), file: 'Live6ix-1.2.3.zip', size: zipBytes.length, signature: undefined });
    assert.ok(manifestVerifies(readFileSync(out.manifest, 'utf8'), env.appPublicKey));
    assert.deepEqual(out.args.slice(0, 4), ['release', 'create', 'v1.2.3', '-R']);
    assert.ok(out.args.includes('--draft'), 'a draft by default');
    assert.equal(out.args.at(-1), out.zip, 'the zip alone (#64)');
    assert.ok(!out.args.includes(out.manifest) && !out.args.some((a) => a.endsWith('ffmpeg-source.tar')));
  } finally {
    done();
  }
});

test('an exe of another version, or of none, is never signed', async () => {
  const { opts, env, calls, app, done } = setup();
  try {
    for (const [bytes, says] of [[app('1.2.2'), /says it is version 1\.2\.2, not 1\.2\.3.*not signing/], [app('1.2.3').subarray(0, -52), /\(none\).*not signing/], [Buffer.concat([app('1.2.3'), versionInfo('9.0.0')]), /1\.2\.3 and 9\.0\.0/]]) {
      writeFileSync(opts.app, bytes);
      await assert.rejects(release({ ...opts, upload: true }, env), says);
    }
    assert.deepEqual(calls, []);
    assert.ok(!existsSync(join(opts.work, MANIFEST)));
    assert.deepEqual(exeVersions(app('10.20.30')), ['10.20.30']);
  } finally {
    done();
  }
});

test('the upload is a draft release unless --publish', async () => {
  const { opts, env, calls, done } = setup();
  try {
    await release({ ...opts, upload: true }, env);
    assert.ok(calls.at(-1).includes('--draft'));
    await release({ ...opts, upload: true, publish: true }, env);
    assert.ok(!calls.at(-1).includes('--draft'));
  } finally {
    done();
  }
});

test('the upload creates the source release first, then the zip\'s release with the zip alone; the updates branch waits for announce', async () => {
  const { opts, env, calls, asked, source, done } = setup();
  try {
    const out = await release({ ...opts, upload: true }, env);
    // No source release yet: a pre-release that is never Latest, with the tar only.
    assert.equal(calls.length, 2);
    assert.deepEqual(calls[0].slice(0, 4), ['release', 'create', tagOf(source), '-R']);
    assert.ok(calls[0].includes('--prerelease') && calls[0].includes('--latest=false'), 'never Latest');
    assert.equal(calls[0].at(-1), join(opts.ffmpegSource, 'ffmpeg-source.tar'));
    assert.deepEqual(calls[1], out.args);
    assert.equal(out.args.at(-1), out.zip);
    assert.ok(!asked.some((q) => q.args[0] === 'api'), 'nothing touches the updates branch');
    // The zip holds the App alone, so the notes beside it name that release and the licenses, as of this tag.
    const notes = readFileSync(out.args[out.args.indexOf('--notes-file') + 1], 'utf8');
    assert.ok(notes.includes(`/releases/tag/${tagOf(source)})`), notes);
    for (const name of ['LICENSE.md', 'ADDITIONAL-PERMISSION.md', 'THIRD-PARTY-NOTICES.md', 'app/ffmpeg/LICENSE.txt']) {
      assert.ok(notes.includes(`(https://github.com/${REPO}/blob/v1.2.3/${name})`) && existsSync(join(ROOT, name)), notes);
    }
    // ADR 0008: the first run after an elevated App's update is still elevated.
    assert.match(notes, /Updating from 0\.8\.3 or older.*close Live6ix and open it again/);
  } finally {
    done();
  }
});

test('a second release reuses the source release when it carries the same tar, and refuses another', async () => {
  const { opts, env, calls, source, done } = setup();
  try {
    const carrying = (digest, more = {}) => ({ isDraft: false, isPrerelease: true, assets: [{ name: 'ffmpeg-source.tar', digest }], ...more });
    const same = github({ releases: { [tagOf(source)]: carrying(`sha256:${sha256(source)}`) } });
    await release({ ...opts, upload: true }, { ...env, query: same.query });
    assert.equal(calls.length, 1, 'only the zip\'s release');
    for (const [what, found] of [
      ['another tar', carrying(`sha256:${'0'.repeat(64)}`)],
      ['no tar', { isDraft: false, isPrerelease: true, assets: [] }],
      ['a draft', carrying(`sha256:${sha256(source)}`, { isDraft: true })],
      ['not a pre-release', carrying(`sha256:${sha256(source)}`, { isPrerelease: false })],
    ]) {
      calls.length = 0;
      await assert.rejects(release({ ...opts, upload: true }, { ...env, query: github({ releases: { [tagOf(source)]: found } }).query }), /source release .*not uploading/, what);
      assert.deepEqual(calls, [], `${what}: nothing uploaded`);
    }
  } finally {
    done();
  }
});

test('the tar must be the repo\'s pin, wherever the artifacts come from; a placeholder pin refuses', async () => {
  const { opts, env, calls, done } = setup();
  try {
    // A tar from another build, with its own matching .sha256 next to it: it used to pass.
    const other = Buffer.from('the source of another build');
    writeFileSync(join(opts.ffmpegSource, 'ffmpeg-source.tar'), other);
    writeFileSync(join(opts.ffmpegSource, 'ffmpeg-source.tar.sha256'), `${sha256(other)}  ffmpeg-source.tar\n`);
    await assert.rejects(release({ ...opts, upload: true }, env), /ffmpeg-source\.tar is .*app\/ffmpeg\/ffmpeg-source\.tar\.sha256/);
    assert.equal(existsSync(join(opts.work, MANIFEST)), false, 'nothing signed');
    await assert.rejects(release({ ...opts, upload: true }, { ...env, pins: { ...env.pins, source: SOURCE_PIN_PLACEHOLDER } }), /is the placeholder: pin the tar/);
    assert.deepEqual(calls, [], 'nothing uploaded');
    // The repo's own pin file: a placeholder until a CI run's tar is pinned, or a SHA-256.
    const pin = readFileSync(join(ROOT, 'app', 'ffmpeg', 'ffmpeg-source.tar.sha256'), 'utf8').trim().split(/\s+/);
    assert.deepEqual(pin.slice(1), ['ffmpeg-source.tar']);
    assert.ok(pin[0] === SOURCE_PIN_PLACEHOLDER || /^[0-9a-f]{64}$/.test(pin[0]), pin[0]);
  } finally {
    done();
  }
});

test('a dry run (a test key, not UPDATE_KEY\'s) uploads its draft only, as a 0.0.x, never touches the source release, and refuses --publish', async () => {
  const { opts, env, calls, asked, app, done } = setup();
  try {
    const dry = { ...env, shippedKey: 'ab'.repeat(32) };
    await assert.rejects(release({ ...opts, version: '0.0.1', upload: true, publish: true }, dry), /dry run .*never publishes/);
    // A real release's tag (the App's own version, by default): its draft could be published as one.
    await assert.rejects(release({ ...opts, upload: true }, dry), /uploads only as 0\.0\.x, never as 1\.2\.3/);
    assert.deepEqual(calls, [], 'nothing went up');
    // Nor does --no-upload print the command that would upload it as one.
    const said = [];
    await release(opts, { ...dry, log: (s) => said.push(s) });
    assert.ok(said.some((s) => /uploads only as 0\.0\.x, never as 1\.2\.3/.test(s)) && !said.some((s) => s.includes('gh release create')), said.join('\n'));
    writeFileSync(opts.app, app('0.0.1')); // app/Cargo.toml's version, as the dry run's steps set it
    const out = await release({ ...opts, version: '0.0.1', upload: true }, dry);
    assert.equal(out.dryRun, true);
    assert.deepEqual(calls, [out.args], 'the draft alone');
    assert.ok(out.args.includes('--draft'));
    assert.deepEqual(asked, [], 'the source release was not even looked at');
  } finally {
    done();
  }
});

test('--attach-manifest also attaches the manifest to the release, for the Apps of 0.6.0', async () => {
  const { opts, env, done } = setup();
  try {
    const out = await release({ ...opts, attachManifest: true }, env);
    assert.deepEqual(out.args.slice(-2), [out.zip, out.manifest]);
  } finally {
    done();
  }
});

// A release's zip as GitHub describes it, from the zip and manifest a run wrote.
const published = (out, more = {}) => {
  const zipBytes = readFileSync(out.zip);
  return { isDraft: false, assets: [{ name: 'Live6ix-1.2.3.zip', digest: `sha256:${sha256(zipBytes)}`, size: zipBytes.length }], ...more };
};

test('announce commits the manifest as the only file of the updates branch once the release is published with its zip', async () => {
  const { opts, env, done } = setup();
  try {
    const out = await release(opts, env);
    const text = readFileSync(out.manifest, 'utf8');
    // The first announce: the branch doesn't exist yet. The release carries this very manifest too
    // (--attach-manifest, as 0.6.1's does).
    const first = github({ releases: { 'v1.2.3': published(out, { assets: [...published(out).assets, { name: MANIFEST, digest: `sha256:${sha256(text)}` }] }) } });
    announce({ version: '1.2.3', work: opts.work }, { shippedKey: env.shippedKey, query: first.query, log: () => {} });
    const [tree, commit, ref] = writes(first.asked);
    assert.deepEqual(tree.args.slice(0, 4), ['api', '-X', 'POST', `repos/${REPO}/git/trees`]);
    assert.deepEqual(JSON.parse(tree.input), { tree: [{ path: MANIFEST, mode: '100644', type: 'blob', content: text }] }, 'one file, no base tree');
    assert.deepEqual(JSON.parse(commit.input).parents, [], 'a branch of its own');
    assert.deepEqual([ref.args[2], JSON.parse(ref.input).ref], ['POST', `refs/heads/${UPDATES_BRANCH}`]);
    // Then on top of it, over an older version's manifest.
    const next = github({ releases: { 'v1.2.3': published(out) }, branch: 'abc', current: JSON.stringify({ version: '1.2.2' }) });
    announce({ version: '1.2.3', work: opts.work }, { shippedKey: env.shippedKey, query: next.query, log: () => {} });
    const [, commit2, ref2] = writes(next.asked);
    // The manifest checked is the one at the head the commit goes on top of, and the ref moves
    // only from that head (no force): another announce in between makes GitHub refuse.
    assert.ok(next.asked.some((q) => q.args[1] === `repos/${REPO}/contents/${MANIFEST}?ref=abc`), 'read at the head');
    assert.deepEqual(JSON.parse(commit2.input).parents, ['abc']);
    assert.deepEqual(ref2.args.slice(2, 4), ['PATCH', `repos/${REPO}/git/refs/heads/${UPDATES_BRANCH}`]);
    assert.equal(JSON.parse(ref2.input).force, false);
  } finally {
    done();
  }
});

test('announce fails, never saying Announced, when the ref write fails or GitHub refuses it', async () => {
  const { opts, env, done } = setup();
  try {
    const out = await release(opts, env);
    const said = [];
    const cases = [
      ['the branch went (a 404)', () => null, /found nothing there/],
      ['another announce moved it (not a fast forward)', () => { throw new Error('HTTP 422: Update is not a fast forward'); }, /moved since announce read it/],
      ['the ref is elsewhere', () => JSON.stringify({ object: { sha: 'other' } }), /is at other/],
    ];
    for (const [what, ref, message] of cases) {
      const gh = github({ releases: { 'v1.2.3': published(out) }, branch: 'abc', current: JSON.stringify({ version: '1.2.2' }), ref });
      assert.throws(() => announce({ version: '1.2.3', work: opts.work }, { shippedKey: env.shippedKey, query: gh.query, log: (s) => said.push(s) }), message, what);
    }
    assert.deepEqual(said, [], 'never Announced');
  } finally {
    done();
  }
});

test('versions are MAJOR.MINOR.PATCH as the App prints them: no leading zero, nothing past u32', async () => {
  const { opts, env, done } = setup();
  try {
    for (const version of ['0.06.2', '01.2.3', '1.2', '1.2.3.4', '4294967296.0.0', 'v1.2.3']) {
      await assert.rejects(release({ ...opts, version }, env), /is not MAJOR\.MINOR\.PATCH/, version);
      assert.throws(() => announce({ version }, { shippedKey: env.shippedKey, query: github().query }), /is not MAJOR\.MINOR\.PATCH/, version);
    }
  } finally {
    done();
  }
});

test('announce refuses, writing nothing, unless the release is published with the very zip the manifest names', async () => {
  const { opts, env, done } = setup();
  try {
    const out = await release(opts, env);
    const zipBytes = readFileSync(out.zip);
    const cases = [
      ['no release', {}, /no release v1\.2\.3/],
      ['a draft', { 'v1.2.3': published(out, { isDraft: true }) }, /still a draft/],
      ['no zip', { 'v1.2.3': { isDraft: false, assets: [] } }, /carries no Live6ix-1\.2\.3\.zip/],
      ['a rebuilt zip', { 'v1.2.3': published(out, { assets: [{ name: 'Live6ix-1.2.3.zip', digest: `sha256:${'1'.repeat(64)}`, size: zipBytes.length }] }) }, /but the manifest names/],
      ['another size', { 'v1.2.3': published(out, { assets: [{ name: 'Live6ix-1.2.3.zip', digest: `sha256:${sha256(zipBytes)}`, size: zipBytes.length + 1 }] }) }, /but the manifest names/],
      ['another attached manifest', { 'v1.2.3': published(out, { assets: [...published(out).assets, { name: MANIFEST, digest: `sha256:${'2'.repeat(64)}` }] }) }, /version-windows\.json is sha256:2+, not/],
    ];
    for (const [what, releases, message] of cases) {
      const gh = github({ releases });
      assert.throws(() => announce({ version: '1.2.3', work: opts.work }, { shippedKey: env.shippedKey, query: gh.query }), message, what);
      assert.deepEqual(writes(gh.asked), [], `${what}: nothing written`);
    }
    // A newer version already announced.
    const ahead = github({ releases: { 'v1.2.3': published(out) }, branch: 'abc', current: JSON.stringify({ version: '1.10.0' }) });
    assert.throws(() => announce({ version: '1.2.3', work: opts.work }, { shippedKey: env.shippedKey, query: ahead.query }), /already announces 1\.10\.0/);
    assert.deepEqual(writes(ahead.asked), []);
    // Another version's manifest.
    assert.throws(() => announce({ version: '1.2.4', manifestPath: out.manifest }, { shippedKey: env.shippedKey, query: github().query }), /not 1\.2\.4/);
  } finally {
    done();
  }
});

test('announce never takes a manifest signed with a test key: a dry run never announces', async () => {
  const { opts, env, done } = setup();
  try {
    const out = await release(opts, { ...env, shippedKey: 'ab'.repeat(32) });
    assert.equal(out.dryRun, true);
    const gh = github({ releases: { 'v1.2.3': published(out) } });
    // Against UPDATE_KEY's own key (the repo's): the throwaway key's signature doesn't verify.
    assert.throws(() => announce({ version: '1.2.3', work: opts.work }, { query: gh.query }), /isn't signed with UPDATE_KEY's key a5d95852/);
    assert.deepEqual(gh.asked, [], 'GitHub not even asked');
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
    await assert.rejects(release({ ...opts, upload: true }, { ...env, build }), /live6ix-open\.exe in the zip is .*not signing/);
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
  assert.throws(() => checkZip(zip(files), { ...expected, 'live6ix-open.exe': sha256(Buffer.from('the checked App')) }), /live6ix-open\.exe in the zip is .*not signing/);
  assert.throws(() => checkZip(zip([...files, { name: 'ffmpeg.exe', bytes: Buffer.from('x') }]), expected), /not signing/, 'no second program');
  assert.throws(() => checkZip(zip(files.slice(1)), expected), /not signing/);
});

test('an App that does not carry the pinned ffmpeg.exe is refused: the zip holds no other', async () => {
  const { opts, env, calls, privateKey, done } = setup();
  try {
    // A release build made without LIVE6IX_EMBED_FFMPEG, or with the FFmpeg of another pin.
    for (const carried of ['', '1'.repeat(64)]) {
      writeFileSync(opts.app, Buffer.concat([Buffer.from(`MZ the App ${publicHex(privateKey)} more of it ${carried}`), versionInfo('1.2.3')]));
      await assert.rejects(release({ ...opts, upload: true }, env), /doesn't carry the ffmpeg\.exe .*LIVE6IX_EMBED_FFMPEG.*not signing/, carried);
      assert.equal(existsSync(join(opts.work, MANIFEST)), false);
      assert.deepEqual(calls, []);
    }
  } finally {
    done();
  }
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

test('--app-run signs the exe of that run only once GitHub attests this commit of main made it', async () => {
  const { dir, opts, env, app, done } = setup();
  try {
    const calls = [];
    const given = { ...opts, app: undefined, appRun: '42' };
    // As gh does: the download leaves the exe in the folder, and a failed check throws.
    const gh = (attested) => (args) => {
      calls.push(args);
      if (args[0] === 'run') { mkdirSync(args.at(-1), { recursive: true }); writeFileSync(join(args.at(-1), 'live6ix-open.exe'), app('1.2.3')); }
      if (args[0] === 'attestation' && !attested) throw new Error('no attestation');
    };
    await assert.rejects(release(given, { ...env, head: 'c0ffee', exec: gh(false) }), /no attestation/);
    assert.ok(!existsSync(join(opts.work, MANIFEST)), 'nothing signed');
    calls.length = 0;
    const out = await release(given, { ...env, head: 'c0ffee', exec: gh(true) });
    const exe = join(opts.work, 'app-run', 'live6ix-open.exe');
    assert.deepEqual(calls, [
      ['run', 'download', '42', '-R', REPO, '-n', 'live6ix-open-exe', '-D', join(opts.work, 'app-run')],
      ['attestation', 'verify', exe, '-R', REPO, '--signer-workflow', `${REPO}/.github/workflows/app-windows.yml`, '--source-ref', 'refs/heads/main', '--source-digest', 'c0ffee', '--deny-self-hosted-runners'],
    ]);
    assert.deepEqual(readZip(readFileSync(out.zip)).get('live6ix-open.exe'), app('1.2.3'));
    await assert.rejects(release({ ...opts, appRun: '42' }, env), /--app or --app-run, not both/);
    const workflow = readFileSync(join(ROOT, '.github', 'workflows', 'app-windows.yml'), 'utf8');
    assert.ok(workflow.includes('name: live6ix-open-exe') && workflow.includes("github.ref == 'refs/heads/main'"), dir);
  } finally {
    done();
  }
});

test('an encrypted key file asks its passphrase', async () => {
  const { opts, env, done } = setup();
  try {
    const asked = [];
    const out = await release(opts, { ...env, ask: async (prompt) => { asked.push(prompt); return 'test passphrase'; } });
    assert.deepEqual(asked, ['Passphrase of the update key: ']);
    assert.ok(manifestVerifies(readFileSync(out.manifest, 'utf8'), env.appPublicKey));
  } finally {
    done();
  }
});

test('UPDATE_KEY\'s own key without a passphrase signs nothing; a dry run\'s test key needs none', async () => {
  const { opts, env, calls, privateKey, done } = setup({ encrypted: false });
  try {
    await assert.rejects(release({ ...opts, run: '1', ffmpegExe: undefined }, env), /test-key\.pem has no passphrase.*not signing/);
    await assert.rejects(release({ ...opts, app: undefined, appRun: '42' }, env), /has no passphrase/);
    assert.deepEqual(calls, [], 'nothing was fetched');
    assert.ok(!existsSync(join(opts.work, MANIFEST)));
    // An empty passphrase is none, and a clear key after an encrypted one is still there to copy.
    const clear = readFileSync(opts.key, 'utf8');
    const encrypted = (passphrase) => privateKey.export({ format: 'pem', type: 'pkcs8', cipher: 'aes-256-cbc', passphrase });
    writeFileSync(opts.key, encrypted(''));
    await assert.rejects(release(opts, { ...env, ask: async () => '' }), /has no passphrase/);
    writeFileSync(opts.key, encrypted('test passphrase') + clear);
    await assert.rejects(release(opts, env), /a second key in the file/);
    writeFileSync(opts.key, clear);
    // The word alone proves nothing.
    writeFileSync(opts.key, `Not ENCRYPTED\n${readFileSync(opts.key, 'utf8')}`);
    await assert.rejects(release(opts, env), /has no passphrase/);
    const out = await release(opts, { ...env, shippedKey: 'ab'.repeat(32) });
    assert.equal(out.dryRun, true);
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
