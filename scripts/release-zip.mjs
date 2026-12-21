// Assembles the Release zip (issue #35, ADR 0007) from built artifacts, and prints each file's
// SHA-256 and the zip's, as sha256sum does.
//
//   node scripts/release-zip.mjs --app <live6ix-open.exe> --ffmpeg-license <LICENSE.txt>
//                                --ffmpeg-source <ffmpeg-source.tar> [--version <x.y.z>] [--out <dir>]
//
// --ffmpeg-license is the LICENSE.txt of the ffmpeg-exe artifact of .github/workflows/ffmpeg-windows.yml,
// --ffmpeg-source its ffmpeg-source artifact's tar. The zip, <dir>/Live6ix-<version>.zip (default
// build/release, version from app/Cargo.toml), holds exactly ZIP_FILES at its root: the App, its only
// program, which carries FFmpeg inside itself (app/build.rs), then the license with its additional
// permission, the third-party notices, FFmpeg's own LICENSE.txt (its LGPL and the notices of what it
// links), and a pointer to FFmpeg's Corresponding Source: `ffmpeg-source.tar` on its own release,
// `ffmpeg-<app/ffmpeg/release.txt>-<the tar's SHA-256, 12 digits>` (issue #64), with its SHA-256. The same
// artifacts give the same zip, byte for byte (fixed dates). Checking the artifacts' hashes, and
// that the App carries the pinned FFmpeg, is the release script's (#39).
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { crc32, deflateRawSync } from 'node:zlib';

const ROOT = fileURLToPath(new URL('../', import.meta.url));
const REPO = 'https://github.com/RafaelHGOliveira/live6ix-open';

// One program, the App (ADR 0007): the Apps of 0.6.1 to 0.7.0 also took an ffmpeg.exe out of the
// zip (0.6.1 a mediamtx.exe too), so they can't update themselves to a zip of these (issue #78).
export const ZIP_FILES = ['live6ix-open.exe', 'LICENSE.md', 'ADDITIONAL-PERMISSION.md', 'THIRD-PARTY-NOTICES.md', 'FFMPEG-LICENSE.txt', 'FFMPEG-SOURCE.txt'];

export const zipName = (version) => `Live6ix-${version}.zip`;

// FFmpeg's version as the build names it (app/ffmpeg/release.txt), and the tag of the release that
// carries its Corresponding Source, the tar of SHA-256 `hash`: one per FFmpeg build, shared by every
// Live6ix release that ships it. The hash's first 12 digits tell apart two builds of one version (a
// new patch, a new toolchain), so a new build never meets an older build's release.
export const ffmpegVersion = () => readFileSync(join(ROOT, 'app', 'ffmpeg', 'release.txt'), 'utf8').trim();
export const sourceTag = (hash, ffmpeg = ffmpegVersion()) => `ffmpeg-${ffmpeg}-${hash.slice(0, 12)}`;

// FFMPEG-SOURCE.txt: where ffmpeg-source.tar is, `source` = { tag, sha256 }.
export function sourcePointer({ tag, sha256 }) {
  return [
    'Corresponding Source of the ffmpeg.exe inside live6ix-open.exe',
    '',
    `live6ix-open.exe carries ffmpeg.exe inside itself and unpacks it to %LOCALAPPDATA%\\Live6ix\\bin. It is FFmpeg,`,
    `licensed under the GNU LGPL version 2.1 or later (FFMPEG-LICENSE.txt). Its complete Corresponding Source, with`,
    `the patches and build scripts that made it, is ffmpeg-source.tar, on its own release of this repository:`,
    '',
    `  ${REPO}/releases/tag/${tag}`,
    `  ${REPO}/releases/download/${tag}/ffmpeg-source.tar`,
    `  SHA-256 ${sha256}`,
    '',
    "Its README.md says how to rebuild ffmpeg.exe from it, and Live6ix's README (Your own FFmpeg) how to run yours.",
    '',
  ].join('\r\n');
}

// 1980-01-01 00:00, the first MS-DOS date: no build's clock gets into the zip.
const DOS_TIME = 0;
const DOS_DATE = (0 << 9) | (1 << 5) | 1;

// A ZIP of `entries` ({ name, bytes }) in that order: deflated, or stored when that is no smaller.
// No ZIP64: a zip of 4 GiB or more is an error.
export function zip(entries) {
  const locals = [];
  const central = [];
  let offset = 0;
  for (const { name, bytes } of entries) {
    const nameBytes = Buffer.from(name, 'utf8');
    const deflated = deflateRawSync(bytes, { level: 9 });
    const stored = deflated.length >= bytes.length;
    const data = stored ? bytes : deflated;
    const crc = crc32(bytes);
    const fields = (header) => {
      header.writeUInt16LE(20, 0); // version needed: 2.0
      header.writeUInt16LE(0x0800, 2); // UTF-8 names
      header.writeUInt16LE(stored ? 0 : 8, 4);
      header.writeUInt16LE(DOS_TIME, 6);
      header.writeUInt16LE(DOS_DATE, 8);
      header.writeUInt32LE(crc, 10);
      header.writeUInt32LE(data.length, 14);
      header.writeUInt32LE(bytes.length, 18);
      header.writeUInt16LE(nameBytes.length, 22);
    };
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    fields(local.subarray(4));
    const entry = Buffer.alloc(46);
    entry.writeUInt32LE(0x02014b50, 0);
    entry.writeUInt16LE(20, 4); // made by: MS-DOS, 2.0
    fields(entry.subarray(6));
    entry.writeUInt32LE(offset, 42);
    locals.push(local, nameBytes, data);
    central.push(entry, nameBytes);
    offset += local.length + nameBytes.length + data.length;
  }
  const directory = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  if (offset + directory.length >= 2 ** 32) throw new Error('the zip would be 4 GiB or more: ZIP64 is not supported');
  return Buffer.concat([...locals, directory, end]);
}

export const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

// The zip at <out>/Live6ix-<version>.zip, and each of its files' SHA-256 then its own. `source` is
// FFmpeg's source release, { tag, sha256 }, for FFMPEG-SOURCE.txt.
export function assemble({ app, ffmpegLicense, source, version, out }) {
  const read = (path, what) => {
    if (!path) throw new Error(`no ${what}`);
    if (!existsSync(path)) throw new Error(`${what}: ${path} does not exist`);
    return readFileSync(path);
  };
  const files = {
    'live6ix-open.exe': read(app, '--app (live6ix-open.exe)'),
    'LICENSE.md': read(join(ROOT, 'LICENSE.md'), 'LICENSE.md'),
    'ADDITIONAL-PERMISSION.md': read(join(ROOT, 'ADDITIONAL-PERMISSION.md'), 'ADDITIONAL-PERMISSION.md'),
    'THIRD-PARTY-NOTICES.md': read(join(ROOT, 'THIRD-PARTY-NOTICES.md'), 'THIRD-PARTY-NOTICES.md'),
    'FFMPEG-LICENSE.txt': read(ffmpegLicense, "--ffmpeg-license (ffmpeg.exe's LICENSE.txt)"),
    'FFMPEG-SOURCE.txt': Buffer.from(sourcePointer(source)),
  };
  const entries = ZIP_FILES.map((name) => ({ name, bytes: files[name] }));
  const bytes = zip(entries);
  const path = join(out, zipName(version));
  mkdirSync(out, { recursive: true });
  rmSync(path, { force: true });
  writeFileSync(path, bytes);
  const sums = [...entries.map(({ name, bytes }) => `${sha256(bytes)}  ${name}`), `${sha256(bytes)}  ${zipName(version)}`];
  return { path, sums };
}

// MAJOR.MINOR.PATCH as the App writes it back (update.rs parses each part as a u32 and prints it):
// no leading zero, nothing past u32, so the tag checked here is the tag the App downloads from.
export const isVersion = (v) => /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(`${v}`) && `${v}`.split('.').every((n) => Number(n) <= 0xffffffff);

export const appVersion = () => readFileSync(join(ROOT, 'app', 'Cargo.toml'), 'utf8').match(/^version = "(\d+\.\d+\.\d+)"$/m)[1];

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const arg = (name) => { const i = args.indexOf(name); return i >= 0 ? args[i + 1] : undefined; };
  const version = arg('--version') ?? appVersion();
  try {
    if (!isVersion(version)) throw new Error(`--version ${version} is not MAJOR.MINOR.PATCH`);
    const tar = arg('--ffmpeg-source');
    if (!tar || !existsSync(tar)) throw new Error(`--ffmpeg-source (ffmpeg-source.tar): ${tar ?? 'no ffmpeg-source.tar'} does not exist`);
    const hash = sha256(readFileSync(tar));
    const { path, sums } = assemble({
      app: arg('--app'), ffmpegLicense: arg('--ffmpeg-license'), version,
      source: { tag: sourceTag(hash), sha256: hash },
      out: resolve(arg('--out') ?? join(ROOT, 'build', 'release')),
    });
    console.log(sums.join('\n'));
    console.error(`Release zip: ${path}`);
  } catch (e) {
    console.error(`release-zip: ${e.message}`);
    console.error('usage: node scripts/release-zip.mjs --app <live6ix-open.exe> --ffmpeg-license <LICENSE.txt> --ffmpeg-source <ffmpeg-source.tar> [--version <x.y.z>] [--out <dir>]');
    process.exit(1);
  }
}
