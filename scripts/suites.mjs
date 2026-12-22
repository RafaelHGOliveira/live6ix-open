// The suites scripts/pre-merge.mjs runs before a merge: the Sandcastle loop's (SUITE in .sandcastle/main.mts), plus the
// Windows App's, which that Linux host can't run. A new suite step goes in both, and in
// .github/workflows/ci.yml, in the job of each system it runs on.
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, utimesSync } from 'node:fs';
import { homedir } from 'node:os';
import { delimiter, dirname, join, resolve } from 'node:path';

const windows = process.platform === 'win32';
const cargoBin = join(homedir(), '.cargo', 'bin');
// `bash` on a Windows PATH can be WSL's: Git's own is beside its exec path.
const bash = () => {
  if (!windows) return 'bash';
  const git = resolve(execFileSync('git', ['--exec-path'], { encoding: 'utf8' }).trim(), '../../..');
  return [join(git, 'bin', 'bash.exe'), 'bash'].find((f) => f === 'bash' || existsSync(f));
};
const EMPTY_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';
// What no crate builds in or reads in a test. Anything else, a new folder included, runs the Rust suites.
const NO_RUST = /^(?:docs\/(?!protocol\/)|scripts\/|server\/test\/|\.github\/|\.sandcastle\/|(?!README)[A-Z_-]+\.md$)/;

// The suites due when `changed` (paths from the repo's root) lands: { name, dir, cmd, args }.
export function suitesFor(root, changed) {
  const rust = changed.some((f) => !NO_RUST.test(f));
  const app = rust && windows;
  if (rust && !windows) console.error("pre-merge: app/'s own suites run only on Windows");
  if (changed.some((f) => f.startsWith('.sandcastle/'))) console.error('pre-merge: .sandcastle/ changed; its test runs only on the loop\'s host');
  const lint = ['clippy', '--locked', '--all-targets', '--', '-D', 'warnings'];
  return [
    { name: 'whitespace', dir: '.', cmd: 'git', args: ['diff', '--check', EMPTY_TREE, 'HEAD'] },
    { name: 'live6ix scan', dir: '.', cmd: bash(), args: ['scripts/scan-live6ix.sh'] },
    { name: 'pages test', dir: '.', cmd: 'node', args: ['--test', 'server/test/*.test.js'] },
    { name: 'third-party notices', dir: '.', cmd: 'node', args: ['scripts/third-party-notices.mjs', '--check'] },
    rust && { name: 'app-core clippy', dir: 'app-core', cmd: 'cargo', args: lint },
    rust && { name: 'app-core test', dir: 'app-core', cmd: 'cargo', args: ['test', '--locked'] },
    app && { name: 'app clippy', dir: 'app', cmd: 'cargo', args: lint },
    app && { name: 'app test', dir: 'app', cmd: 'cargo', args: ['test', '--locked'] },
  ].filter(Boolean);
}

// Runs them in order; returns what failed, or null.
export function runSuites(root, suites, say) {
  // A worktree builds into the main checkout's target/, where the dependencies are built already.
  const main = dirname(resolve(root, execFileSync('git', ['rev-parse', '--git-common-dir'], { cwd: root, encoding: 'utf8' }).trim()));
  const PATH = `${process.env.PATH}${delimiter}${cargoBin}`;
  let cleaned = false;
  for (const { name, dir, cmd, args } of suites) {
    say(`pre-merge: ${name}`);
    const env = { ...process.env, PATH, ...(cmd === 'cargo' && { CARGO_TARGET_DIR: process.env.CARGO_TARGET_DIR ?? join(main, dir, 'target') }) };
    // app-core is its own workspace root, so cargo gives every worktree's the same unit and tells them apart by mtime
    // alone: without this, a checkout older than the last build passes on another worktree's binaries. app/ takes
    // app-core from outside its workspace, by its absolute path, which sets its units apart, all but build.rs's.
    if (cmd === 'cargo' && dir === 'app-core' && !cleaned) {
      cleaned = true;
      const r = spawnSync('cargo', ['clean', '--locked', '-p', 'screen-share-core'], { cwd: join(root, dir), env, stdio: ['ignore', 'ignore', 'inherit'] });
      if (r.status !== 0) return `app-core: cargo clean could not run (${r.error?.message ?? 'is another build using target/?'}): try again`;
    }
    if (cmd === 'cargo' && dir === 'app') utimesSync(join(root, dir, 'build.rs'), new Date(), new Date());
    const r = spawnSync(cmd, args, { cwd: join(root, dir), env, stdio: ['ignore', 'inherit', 'inherit'] });
    if (r.status !== 0) return `${name} failed${r.error ? `: ${r.error.message}` : ''}`;
  }
  return null;
}
