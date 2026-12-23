// The Release zip (issue #35): scripts/release-zip.mjs run on dummy artifacts, read back with a
// small ZIP reader of its own (central directory, then each local header).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inflateRawSync } from 'node:zlib';
import { ZIP_FILES, sourceTag, zip } from '../../scripts/release-zip.mjs';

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
  const app = Buffer.alloc(300000, 'MZ the App ');
  writeFileSync(join(dir, 'live6ix-open.exe'), app);
  return { dir, app };
}

const artifactArgs = (dir) => ['--app', join(dir, 'live6ix-open.exe'), '--out', join(dir, 'out')];
const script = (...args) => spawnSync(process.execPath, [SCRIPT, ...args], { encoding: 'utf8' });
const run = (dir) => script(...artifactArgs(dir), '--version', '1.2.3');

test('the zip holds the App and nothing else', () => {
  const { dir, app } = artifacts();
  try {
    const r = run(dir);
    assert.equal(r.status, 0, r.stderr);
    const path = join(dir, 'out', 'Live6ix-1.2.3.zip');
    const entries = unzip(readFileSync(path));
    assert.deepEqual(ZIP_FILES, ['live6ix-open.exe'], 'the App alone (ADR 0007)');
    assert.deepEqual([...entries.keys()], ZIP_FILES);
    assert.deepEqual(entries.get('live6ix-open.exe'), app);
    // The App's SHA-256, then the zip's, as sha256sum prints them.
    assert.deepEqual(r.stdout.trim().split('\n'), [`${sha(app)}  live6ix-open.exe`, `${sha(readFileSync(path))}  Live6ix-1.2.3.zip`]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// What travels with the App is what app/build.rs embeds: with nothing beside the exe in the zip, these are
// the only copies of its licenses a download carries.
test('the App carries its licenses, the notices and the pointer to FFmpeg\'s source', () => {
  const build = readFileSync(join(ROOT, 'app', 'build.rs'), 'utf8');
  assert.match(build, /for name in \["LICENSE\.md", "ADDITIONAL-PERMISSION\.md", "THIRD-PARTY-NOTICES\.md"\]/);
  assert.match(build, /notices\.push\(\(name, std::fs::read\(root\.join\(name\)\)/);
  assert.match(build, /assert!\(license == std::fs::read\(pins\.join\("LICENSE\.txt"\)\)/, 'the license is the one in app/ffmpeg');
  assert.match(build, /notices\.push\(\("FFMPEG-LICENSE\.txt", license\)\)/);
  assert.match(build, /notices\.push\(\("FFMPEG-SOURCE\.txt", source_pointer\(/);
});

// ffmpeg.exe went from GPL v3 (libx264) to LGPL v2.1 or later (ADR 0005, #75): every text that names its
// license must say the same.
test('one story about ffmpeg.exe\'s license: LGPL v2.1 or later, no x264', () => {
  const text = (...path) => readFileSync(join(ROOT, ...path), 'utf8');
  assert.match(text('app', 'build.rs'), /licensed under the GNU LGPL version 2\.1 or later \(FFMPEG-LICENSE\.txt\)/);
  assert.match(text('app', 'ffmpeg', 'LICENSE.txt'), /^\s*GNU LESSER GENERAL PUBLIC LICENSE\s+Version 2\.1\b/);
  const notices = text('THIRD-PARTY-NOTICES.md');
  const section = notices.slice(notices.indexOf('## FFmpeg (`ffmpeg.exe`)'), notices.indexOf('\n## ', notices.indexOf('## FFmpeg (`ffmpeg.exe`)') + 1));
  assert.match(section, /licensed as a whole under the GNU LGPL version 2\.1 or later, with no GPL component linked/);
  assert.doesNotMatch(section, /x264|GPL version 3|GPLv3/);
  assert.match(text('ADDITIONAL-PERMISSION.md'), /^- `ffmpeg\.exe`, .*\(LGPL v2\.1 or later\);\r?$/m);
  assert.match(text('README.md'), /`ffmpeg\.exe` with its patches and build scripts \(LGPL v2\.1 or later\)/);
  // The Corresponding Source says the section of LGPL v2.1 that asks for it when the exe is distributed: 4, not 6.
  const sourceReadme = text('app', 'ffmpeg', 'SOURCE-README.md');
  assert.match(sourceReadme, /LGPL version 2\.1, section 4,/);
  assert.doesNotMatch(sourceReadme, /section 6/);
});

// The App's FFMPEG-SOURCE.txt (app/build.rs's `source_pointer`) names the release the tar goes to
// (`sourceTag`, #64): FFmpeg's version and the tar's hash, so two builds of one version never share it.
test('the App\'s FFMPEG-SOURCE.txt names the release that carries the source', () => {
  const hash = sha(Buffer.from('ffmpeg source tar'));
  const version = readFileSync(join(ROOT, 'app', 'ffmpeg', 'release.txt'), 'utf8').trim();
  assert.equal(sourceTag(hash), `ffmpeg-${version}-${hash.slice(0, 12)}`);
  const build = readFileSync(join(ROOT, 'app', 'build.rs'), 'utf8');
  const start = build.indexOf('fn source_pointer(');
  const body = build.slice(start, build.indexOf('.join("\\r\\n")', start));
  assert.ok(body.includes('format!("ffmpeg-{version}-{}", &sha256[..12])'), body);
  // Each line as build.rs has it: a string literal, or a format! over REPO, the tag and the hash.
  const pointer = [...body.matchAll(/^\s+(?:&format!\()?"((?:[^"\\]|\\.)*)"\)?,\r?$/gm)].map((m) => JSON.parse(`"${m[1]}"`)
    .replace('{REPO}', 'https://github.com/RafaelHGOliveira/live6ix-open').replaceAll('{tag}', sourceTag(hash)).replace('{sha256}', hash)).join('\r\n');
  assert.match(pointer, /inside live6ix-open\.exe/);
  assert.ok(pointer.includes(`https://github.com/RafaelHGOliveira/live6ix-open/releases/download/${sourceTag(hash)}/ffmpeg-source.tar`), pointer);
  assert.ok(pointer.includes(`https://github.com/RafaelHGOliveira/live6ix-open/releases/tag/${sourceTag(hash)}`), pointer);
  assert.ok(pointer.includes(`SHA-256 ${hash}`), pointer);
});

test('the same App gives the same zip, byte for byte', () => {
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

test('a missing App fails, names it, and leaves no zip', () => {
  const { dir } = artifacts();
  try {
    rmSync(join(dir, 'live6ix-open.exe'));
    const r = run(dir);
    assert.notEqual(r.status, 0);
    assert.match(r.stderr, /live6ix-open\.exe does not exist/);
    assert.equal(existsSync(join(dir, 'out', 'Live6ix-1.2.3.zip')), false);
    const flags = script('--out', join(dir, 'out'));
    assert.notEqual(flags.status, 0);
    assert.match(flags.stderr, /no --app/);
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

test('the README\'s Notes for v1 say the zip holds the App alone, and where its licenses are', () => {
  const readme = readFileSync(join(ROOT, 'README.md'), 'utf8');
  const line = readme.split('\n').find((l) => l.startsWith('- **What the zip holds.**'));
  assert.ok(line, 'a "What the zip holds" note in README.md');
  assert.ok(line.includes('`live6ix-open.exe`, and nothing else') && line.includes('`%LOCALAPPDATA%\\Live6ix\\notices`'), line);
});
