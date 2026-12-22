// scripts/pre-merge.mjs on a throwaway repo and its origin, with a stand-in scripts/suites.mjs.
import { after, test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { suitesFor } from '../../scripts/suites.mjs';

const dir = mkdtempSync(join(tmpdir(), 'pre-merge-'));
after(() => rmSync(dir, { recursive: true, force: true }));
const repo = join(dir, 'repo');
// A git hook (pre-push) exports GIT_DIR and the like: this repo is its own.
for (const name of Object.keys(process.env)) if (/^GIT_/.test(name)) delete process.env[name];
const git = (...args) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', '-c', 'core.autocrlf=false', ...args], { cwd: repo, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const commit = (file, body) => { writeFileSync(join(repo, file), body); git('add', '-A'); git('commit', '-qm', file); return git('rev-parse', 'HEAD'); };

mkdirSync(join(repo, 'scripts'), { recursive: true });
execFileSync('git', ['init', '-q', '--bare', join(dir, 'origin.git')]);
git('init', '-q', '-b', 'main');
git('remote', 'add', 'origin', join(dir, 'origin.git'));
const script = join(repo, 'scripts', 'pre-merge.mjs');
copyFileSync(fileURLToPath(new URL('../../scripts/pre-merge.mjs', import.meta.url)), script);
// A suite due for .js files; it fails while the checkout has a `broken` line in one.
writeFileSync(join(repo, 'scripts', 'suites.mjs'), `
import { readFileSync } from 'node:fs';
export const suitesFor = (root, changed) => changed.filter((f) => f.endsWith('.js')).map((name) => ({ name }));
export const runSuites = (root, suites) => suites.some((s) => readFileSync(root + '/' + s.name, 'utf8').includes('broken')) ? 'js failed' : null;
`);
commit('a.txt', 'one\n');
git('push', '-q', 'origin', 'main');
const { runAndRecord, uncovered } = await import(pathToFileURL(script));
const run = () => runAndRecord(repo, () => {});
const branch = (name) => git('switch', '-q', '-C', name, 'origin/main');

test('a merge is covered once its own tree passed, and not before', () => {
  branch('one');
  const head = commit('x.js', 'fine\n');
  assert.match(uncovered(repo, head), /no suite run is recorded.*x\.js/);
  assert.equal(run(), null);
  assert.equal(uncovered(repo, head), null);
  assert.match(uncovered(repo, commit('x.js', 'another\n')), /no suite run/);
});

test('GitHub\'s two ci jobs cover a merge too, on the tree that lands and from this repo only', () => {
  const check = (name, conclusion, startedAt = '2026-12-22T10:00:00Z') => ({ name, workflowName: 'ci', conclusion, status: conclusion ? 'COMPLETED' : 'IN_PROGRESS', startedAt });
  const pr = (conclusions, more) => ({ isCrossRepository: false, statusCheckRollup: Object.entries(conclusions).map(([name, conclusion]) => check(name, conclusion)), ...more });
  const later = '2026-12-22T10:05:00Z';
  const green = { linux: 'SUCCESS', windows: 'SUCCESS' };
  branch('gh');
  const head = commit('g.js', 'fine\n');
  assert.equal(uncovered(repo, head, pr(green)), null);
  for (const [what, given] of [
    ['windows still running', pr({ linux: 'SUCCESS', windows: '' })], ['windows failed', pr({ linux: 'SUCCESS', windows: 'FAILURE' })], ['no windows job', pr({ linux: 'SUCCESS' })],
    ['a fork', pr(green, { isCrossRepository: true })], ['no checks', pr({})], ['another workflow', pr({}, { statusCheckRollup: ['linux', 'windows'].map((name) => ({ ...check(name, 'SUCCESS'), workflowName: 'other' })) })],
    ['passed, then cancelled', pr({}, { statusCheckRollup: [check('linux', 'SUCCESS'), check('windows', 'CANCELLED', later), check('windows', 'SUCCESS')] })],
    ['passed, and running again', pr({}, { statusCheckRollup: [check('linux', 'SUCCESS'), check('windows', 'SUCCESS'), check('windows', '', later)] })],
  ]) assert.match(uncovered(repo, head, given), /no suite run/, what);
  // Cancelled by a move to another base, then run again: in either order.
  const again = [check('windows', 'CANCELLED'), check('windows', 'SUCCESS', later)];
  for (const runs of [again, again.toReversed()]) assert.equal(uncovered(repo, head, pr({}, { statusCheckRollup: [check('linux', 'SUCCESS'), ...runs] })), null);
  // A PR that changes the workflow could have it test nothing.
  mkdirSync(join(repo, '.github', 'workflows'), { recursive: true });
  const changed = commit('.github/workflows/ci.yml', 'jobs: {}\n');
  for (const folder of [repo, join(repo, 'scripts')]) assert.match(uncovered(folder, changed, pr(green)), /no suite run/, folder);
  // Main moved after the jobs ran, then took that back: the same tree lands, but it isn't the one they ran on.
  branch('gh-other');
  commit('b.txt', 'moved\n');
  const push = () => { git('push', '-q', 'origin', 'HEAD:main'); git('fetch', '-q', 'origin'); };
  push();
  assert.match(uncovered(repo, head, pr(green)), /no suite run/);
  git('revert', '--no-edit', 'HEAD');
  push();
  assert.match(uncovered(repo, head, pr(green)), /no suite run/);
});

test('ci.yml runs every suite pre-merge runs: --check takes its word for them', () => {
  const ci = readFileSync(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8');
  const [linux, windows] = ci.split(/^ {2}windows:$/m);
  for (const { name, dir, args } of suitesFor('.', ['app/src/lib.rs'])) {
    const job = dir === '.' && name !== 'pages test' ? linux : windows;
    const step = job.split('- name: ').find((s) => s.startsWith(`${name}\n`));
    assert.ok(step?.includes(args.join(' ')), `ci.yml has no step "${name}" running ${args.join(' ')}`);
    if (dir !== '.') assert.ok(step.includes(`working-directory: ${dir}\n`), name);
  }
});

test('an edit of a PR\'s text skips ci\'s jobs under another name, and cancels no run', () => {
  const ci = readFileSync(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8');
  const text = "github.event.action == 'edited' && !github.event.changes.base.ref.from";
  assert.ok(ci.includes(`\n  group: ci-\${{ github.ref }}\${{ ${text} && '-text' || '' }}\n`), 'the run of a text edit would cancel the suites');
  const [linux, windows] = ci.split(/^ {2}windows:$/m);
  for (const [name, job] of Object.entries({ linux, windows })) {
    assert.ok(job.includes(`\n    if: \${{ !(${text}) }}\n`), `${name} runs for a text edit`);
    // A required check that is skipped counts as passed, over a failure on the same commit too.
    assert.ok(job.includes(`\n    name: \${{ ${text} && 'text edit' || '${name}' }}\n`), `a text edit would pass ${name}`);
  }
});

test('a failed suite, an uncommitted edit and an untracked file record nothing', () => {
  branch('two');
  const bad = commit('y.js', 'broken\n');
  assert.equal(run(), 'js failed');
  assert.match(uncovered(repo, bad), /no suite run/);
  const head = commit('y.js', 'fine\n');
  writeFileSync(join(repo, 'y.js'), 'edited\n');
  assert.match(run(), /uncommitted changes/);
  git('checkout', '-q', '--', 'y.js');
  writeFileSync(join(repo, 'stray.log'), 'x');
  assert.match(run(), /untracked files/);
  rmSync(join(repo, 'stray.log'));
  assert.match(uncovered(repo, head), /no suite run/);
  // Only its line endings: no edit.
  writeFileSync(join(repo, 'y.js'), 'fine\r\n');
  assert.equal(run(), null);
  git('checkout', '-q', '--', 'y.js');
});

test('once main moves, the merge is covered again only after main is merged in and the suites rerun', () => {
  branch('three');
  const head = commit('z.js', 'fine\n');
  assert.equal(run(), null);
  branch('other');
  commit('a.txt', 'two\n');
  git('push', '-q', 'origin', 'HEAD:main');
  git('fetch', '-q', 'origin');
  assert.match(uncovered(repo, head), /no suite run/);
  git('switch', '-q', 'three');
  assert.match(run(), /behind origin\/main/);
  git('merge', '-q', '--no-edit', 'origin/main');
  assert.equal(run(), null);
  assert.equal(uncovered(repo, git('rev-parse', 'HEAD')), null);
});

test('a change with no suite needs no run, and a conflict is left to GitHub', () => {
  branch('four');
  assert.equal(uncovered(repo, commit('notes.txt', 'x\n')), null);
  branch('five');
  const head = commit('a.txt', 'mine\n');
  branch('six');
  commit('a.txt', 'theirs\n');
  git('push', '-q', 'origin', 'HEAD:main');
  git('fetch', '-q', 'origin');
  assert.equal(uncovered(repo, head), null);
  git('switch', '-q', 'five');
  assert.match(run(), /conflicts with origin\/main/);
});

test('the command says why on stderr and exits 1', () => {
  branch('seven');
  commit('w.js', 'broken\n');
  const r = spawnSync(process.execPath, [script], { cwd: repo, encoding: 'utf8' });
  assert.equal(r.status, 1);
  assert.match(r.stderr, /pre-merge: js failed/);
});

test('the Rust suites run for whatever a crate builds in or reads, and for a folder nobody listed', () => {
  const names = (...changed) => suitesFor('.', changed).map((s) => s.name).filter((n) => n.startsWith('app-core'));
  for (const f of ['app-core/src/lib.rs', 'app/Cargo.lock', 'server/public/page.js', 'docs/protocol/state.json', 'README.md', 'new/file.txt']) assert.equal(names(f).length, 2, f);
  for (const f of ['docs/release.md', 'scripts/release.mjs', 'server/test/release.test.js', 'AGENTS.md', 'CODING_STANDARDS.md', '.github/workflows/cla.yml']) assert.equal(names(f).length, 0, f);
});
