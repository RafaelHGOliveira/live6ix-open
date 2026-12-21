// The Release zip (issue #35): scripts/release-zip.mjs run on dummy artifacts, read back with a
// small ZIP reader of its own (central directory, then each local header).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inflateRawSync } from 'node:zlib';
import { ZIP_FILES, zip } from '../../scripts/release-zip.mjs';

const SCRIPT = fileURLToPath(new URL('../../scripts/release-zip.mjs', import.meta.url));
const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');

// name -> bytes, for every entry, checking each one's CRC-free sizes against the central directory.
function unzip(buf) {
  const end = buf.length - 22;
  assert.equal(buf.readUInt32LE(end), 0x06054b50, 'end of central directory');
  const count = buf.readUInt16LE(end + 10);
  let at = buf.readUInt32LE(end + 16);
  const out = new Map();
  for (let i = 0; i < count; i++) {
    assert.equal(buf.readUInt32LE(at), 0x02014b50, 'central directory entry');
    const method = buf.readUInt16LE(at + 10);
    const size = buf.readUInt32LE(at + 20);
    const plain = buf.readUInt32LE(at + 24);
    const nameLength = buf.readUInt16LE(at + 28);
    const extra = buf.readUInt16LE(at + 30) + buf.readUInt16LE(at + 32);
    const local = buf.readUInt32LE(at + 42);
    const name = buf.toString('utf8', at + 46, at + 46 + nameLength);
    assert.equal(buf.readUInt32LE(local), 0x04034b50, `local header of ${name}`);
    const data = local + 30 + buf.readUInt16LE(local + 26) + buf.readUInt16LE(local + 28);
    const raw = buf.subarray(data, data + size);
    const bytes = method === 8 ? inflateRawSync(raw) : Buffer.from(raw);
    assert.equal(bytes.length, plain, `size of ${name}`);
    out.set(name, bytes);
    at += 46 + nameLength + extra;
  }
  return out;
}

// Dummy artifacts in a folder whose path has spaces and non-ASCII characters.
function artifacts() {
  const dir = mkdtempSync(join(tmpdir(), 'release zip ção '));
  const files = {
    app: Buffer.alloc(300000, 'MZ the App '),
    license: Buffer.from('GNU LESSER GENERAL PUBLIC LICENSE\nVersion 2.1, February 1999\n'),
  };
  mkdirSync(join(dir, 'ci artifact'));
  writeFileSync(join(dir, 'live6ix-open.exe'), files.app);
  writeFileSync(join(dir, 'ci artifact', 'LICENSE.txt'), files.license);
  files.source = Buffer.from('ffmpeg source tar');
  writeFileSync(join(dir, 'ci artifact', 'ffmpeg-source.tar'), files.source);
  return { dir, files };
}

const artifactArgs = (dir) => [
  '--app', join(dir, 'live6ix-open.exe'),
  '--ffmpeg-license', join(dir, 'ci artifact', 'LICENSE.txt'),
  '--ffmpeg-source', join(dir, 'ci artifact', 'ffmpeg-source.tar'),
  '--out', join(dir, 'out'),
];
const script = (...args) => spawnSync(process.execPath, [SCRIPT, ...args], { encoding: 'utf8' });
const run = (dir) => script(...artifactArgs(dir), '--version', '1.2.3');

test('the zip holds exactly the App, the licenses, the notices and the source pointer', () => {
  const { dir, files } = artifacts();
  try {
    const r = run(dir);
    assert.equal(r.status, 0, r.stderr);
    const path = join(dir, 'out', 'Live6ix-1.2.3.zip');
    const entries = unzip(readFileSync(path));
    assert.deepEqual([...entries.keys()], ZIP_FILES);
    assert.deepEqual(ZIP_FILES, ['live6ix-open.exe', 'LICENSE.md', 'ADDITIONAL-PERMISSION.md', 'THIRD-PARTY-NOTICES.md', 'FFMPEG-LICENSE.txt', 'FFMPEG-SOURCE.txt']);
    assert.deepEqual(ZIP_FILES.filter((name) => name.endsWith('.exe')), ['live6ix-open.exe'], 'one program, the App (ADR 0007)');
    assert.deepEqual(entries.get('live6ix-open.exe'), files.app);
    assert.deepEqual(entries.get('FFMPEG-LICENSE.txt'), files.license);
    for (const name of ['LICENSE.md', 'ADDITIONAL-PERMISSION.md', 'THIRD-PARTY-NOTICES.md']) {
      assert.deepEqual(entries.get(name), readFileSync(join(ROOT, name)), name);
    }
    // FFmpeg's source is on its own release (#64), named after app/ffmpeg/release.txt and the tar's
    // hash (two builds of one version never share it), with that hash.
    const pointer = entries.get('FFMPEG-SOURCE.txt').toString();
    const tag = `ffmpeg-${readFileSync(join(ROOT, 'app', 'ffmpeg', 'release.txt'), 'utf8').trim()}-${sha(files.source).slice(0, 12)}`;
    assert.ok(pointer.includes(`https://github.com/RafaelHGOliveira/live6ix-open/releases/download/${tag}/ffmpeg-source.tar`), pointer);
    assert.ok(pointer.includes(`https://github.com/RafaelHGOliveira/live6ix-open/releases/tag/${tag}`), pointer);
    assert.ok(pointer.includes(`SHA-256 ${sha(files.source)}`), pointer);
    assert.doesNotMatch(pointer, /v1\.2\.3/, 'not on the Live6ix release');
    // Every file's SHA-256, then the zip's, as sha256sum prints them.
    const lines = r.stdout.trim().split('\n');
    for (const [name, bytes] of entries) assert.ok(lines.includes(`${sha(bytes)}  ${name}`), `${name} in\n${r.stdout}`);
    assert.ok(lines.includes(`${sha(readFileSync(path))}  Live6ix-1.2.3.zip`), r.stdout);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// ffmpeg.exe went from GPL v3 (libx264) to LGPL v2.1 or later (ADR 0005, #75): every file of the zip that
// names its license must say the same, or the zip contradicts itself (a GPL FFMPEG-LICENSE.txt next to
// an LGPL FFMPEG-SOURCE.txt, as when the pins were still the GPL build's).
test('the zip tells one story about ffmpeg.exe\'s license: LGPL v2.1 or later, no x264', () => {
  const { dir } = artifacts();
  try {
    assert.equal(run(dir).status, 0);
    const entries = unzip(readFileSync(join(dir, 'out', 'Live6ix-1.2.3.zip')));
    const text = (name) => entries.get(name).toString();
    assert.match(text('FFMPEG-LICENSE.txt'), /^\s*GNU LESSER GENERAL PUBLIC LICENSE\s+Version 2\.1\b/);
    assert.match(text('FFMPEG-SOURCE.txt'), /licensed under the GNU LGPL version 2\.1 or later \(FFMPEG-LICENSE\.txt\)/);
    const notices = text('THIRD-PARTY-NOTICES.md');
    const section = notices.slice(notices.indexOf('## FFmpeg (`ffmpeg.exe`)'), notices.indexOf('\n## ', notices.indexOf('## FFmpeg (`ffmpeg.exe`)') + 1));
    assert.match(section, /licensed as a whole under the GNU LGPL version 2\.1 or later, with no GPL component linked/);
    assert.doesNotMatch(section, /x264|GPL version 3|GPLv3/);
    // The permission and the README name the same license for it (the source's pointer is the zip's).
    assert.match(text('ADDITIONAL-PERMISSION.md'), /^- `ffmpeg\.exe`, .*\(LGPL v2\.1 or later\);$/m);
    assert.match(readFileSync(join(ROOT, 'README.md'), 'utf8'), /`ffmpeg\.exe` with its patches and build scripts \(LGPL v2\.1 or later\)/);
    // The Corresponding Source says the section of LGPL v2.1 that asks for it when the exe is distributed: 4, not 6.
    const sourceReadme = readFileSync(join(ROOT, 'app', 'ffmpeg', 'SOURCE-README.md'), 'utf8');
    assert.match(sourceReadme, /LGPL version 2\.1, section 4,/);
    assert.doesNotMatch(sourceReadme, /section 6/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// The App writes the same pointer into %LOCALAPPDATA%\Live6ix\notices from the copy it carries
// (app/build.rs's `source_pointer`): both must say the same, line for line.
test('the App\'s own FFMPEG-SOURCE.txt is the zip\'s, word for word', () => {
  const { dir, files } = artifacts();
  try {
    assert.equal(run(dir).status, 0);
    const pointer = unzip(readFileSync(join(dir, 'out', 'Live6ix-1.2.3.zip'))).get('FFMPEG-SOURCE.txt').toString();
    const tag = `ffmpeg-${readFileSync(join(ROOT, 'app', 'ffmpeg', 'release.txt'), 'utf8').trim()}-${sha(files.source).slice(0, 12)}`;
    const build = readFileSync(join(ROOT, 'app', 'build.rs'), 'utf8');
    const body = build.slice(build.indexOf('fn source_pointer('));
    // Each line as build.rs has it: a string literal, or a format! over REPO, the tag and the hash.
    const lines = [...body.slice(0, body.indexOf('.join("\\r\\n")')).matchAll(/^\s+(?:&format!\()?"((?:[^"\\]|\\.)*)"\)?,\r?$/gm)].map((m) => JSON.parse(`"${m[1]}"`)
      .replace('{REPO}', 'https://github.com/RafaelHGOliveira/live6ix-open').replaceAll('{tag}', tag).replace('{sha256}', sha(files.source)));
    assert.equal(lines.join('\r\n'), pointer);
    assert.match(pointer, /inside live6ix-open\.exe/);
    assert.ok(pointer.split('\r\n').every((line) => !line.includes('\n')), 'CRLF only');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the same artifacts give the same zip, byte for byte', () => {
  const { dir } = artifacts();
  try {
    assert.equal(run(dir).status, 0);
    const first = readFileSync(join(dir, 'out', 'Live6ix-1.2.3.zip'));
    assert.equal(run(dir).status, 0);
    assert.deepEqual(readFileSync(join(dir, 'out', 'Live6ix-1.2.3.zip')), first);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a missing artifact fails, names it, and leaves no zip', () => {
  const { dir } = artifacts();
  try {
    rmSync(join(dir, 'ci artifact', 'LICENSE.txt'));
    const r = run(dir);
    assert.notEqual(r.status, 0);
    assert.match(r.stderr, /LICENSE\.txt/);
    assert.equal(existsSync(join(dir, 'out', 'Live6ix-1.2.3.zip')), false);
    const flags = script('--app', join(dir, 'live6ix-open.exe'));
    assert.notEqual(flags.status, 0);
    assert.match(flags.stderr, /--ffmpeg-source/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the version defaults to the App crate\'s', () => {
  const { dir } = artifacts();
  try {
    const r = script(...artifactArgs(dir));
    assert.equal(r.status, 0, r.stderr);
    const version = readFileSync(join(ROOT, 'app', 'Cargo.toml'), 'utf8').match(/^version = "(.+)"$/m)[1];
    assert.ok(existsSync(join(dir, 'out', `Live6ix-${version}.zip`)), r.stdout);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a file that does not compress is stored', () => {
  const random = Buffer.from(Array.from({ length: 4096 }, (_, i) => (i * 2654435761) >>> 24));
  const entries = unzip(zip([{ name: 'a.bin', bytes: random }, { name: 'b.txt', bytes: Buffer.alloc(0) }]));
  assert.deepEqual(entries.get('a.bin'), random);
  assert.deepEqual(entries.get('b.txt'), Buffer.alloc(0));
});

test('the README\'s Notes for v1 list the zip\'s files', () => {
  const readme = readFileSync(join(ROOT, 'README.md'), 'utf8');
  const line = readme.split('\n').find((l) => l.startsWith('- **What the zip holds.**'));
  assert.ok(line, 'a "What the zip holds" note in README.md');
  const named = [...line.matchAll(/`([^`]+)`/g)].map((m) => m[1]);
  assert.deepEqual([...new Set(named)].sort(), [...ZIP_FILES].sort());
});
