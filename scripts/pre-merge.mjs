// The suites before a merge: what lands on main is what was tested, here or on GitHub (ci.yml).
//   node scripts/pre-merge.mjs              in the branch's checkout, committed, with origin/main merged in: runs the
//                                           suites of what it changes (scripts/suites.mjs) and records its tree
//   node scripts/pre-merge.mjs --check [n]  exit 0 when the tree that merging PR n (default: this branch's) puts on
//                                           main is recorded, or passed on GitHub (`onGithub`), or nothing it
//                                           changes has a suite; else 1, and why
// The record is <git dir>/suites-passed/<tree>: local, shared by the clone's worktrees, and any new commit on either
// side makes another tree. Test: pre-merge.test
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { runSuites, suitesFor } from './suites.mjs';

const MAIN = 'origin/main';
const git = (cwd, ...args) => execFileSync('git', ['-c', 'core.quotepath=off', ...args], { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 1 << 28 }).trim();
const recordOf = (cwd, tree) => join(resolve(cwd, git(cwd, 'rev-parse', '--git-common-dir')), 'suites-passed', tree);

// The tree that merging `head` puts on main (null on a conflict) and the suites of what it changes there.
function landing(cwd, head) {
  const r = spawnSync('git', ['merge-tree', '--write-tree', MAIN, head], { cwd, encoding: 'utf8' });
  if (r.status === 1) return { tree: null, suites: [] };
  if (r.status !== 0) throw new Error(`git merge-tree failed: ${r.stderr}`);
  const tree = r.stdout.split('\n')[0].trim();
  const changed = git(cwd, 'diff', '--name-only', '--no-renames', MAIN, tree).split('\n').filter(Boolean);
  return { tree, suites: suitesFor(git(cwd, 'rev-parse', '--show-toplevel'), changed) };
}

const CI = ':/.github/workflows/ci.yml'; // from the root, whatever folder `cwd` is
const JOBS = ['linux', 'windows'];

// Whether both of ci.yml's jobs passed on `tree`, what merging the PR (gh's `isCrossRepository` and
// `statusCheckRollup`) at `head` puts on main. They ran on the merge with the main of that moment: that is this
// tree for sure only when the head has main's tip in it (equal trees alone aren't enough: main may have had a
// commit then that it took back since). A PR from a fork, or one that changes ci.yml, could pass by testing
// nothing: those run here.
export function onGithub(cwd, head, tree, pr) {
  if (!pr || pr.isCrossRepository || git(cwd, 'rev-parse', `${head}^{tree}`) !== tree) return false;
  if (spawnSync('git', ['merge-base', '--is-ancestor', MAIN, head], { cwd }).status !== 0) return false;
  if (git(cwd, 'diff', '--name-only', MAIN, tree, '--', CI)) return false;
  return JOBS.every((job) => {
    // The newest run of each counts: moving the PR to another base cancels the jobs and starts them again on the same head.
    const runs = (pr.statusCheckRollup ?? []).filter((c) => c.workflowName === 'ci' && c.name === job);
    const newest = runs.reduce((a, b) => (a && a.startedAt > b.startedAt ? a : b), null);
    return newest?.conclusion === 'SUCCESS' && runs.every((c) => c.status === 'COMPLETED');
  });
}

// Why merging `head` isn't covered, or null when it is.
export function uncovered(cwd, head, pr) {
  const { tree, suites } = landing(cwd, head);
  // A conflict is GitHub's to refuse.
  if (!tree || !suites.length || existsSync(recordOf(cwd, tree)) || onGithub(cwd, head, tree, pr)) return null;
  return `no suite run is recorded for what this merge puts on main (due: ${suites.map((s) => s.name).join(', ')}). In the branch's checkout: git fetch origin, git merge origin/main if it is behind, commit and push, then wait for ci's linux and windows jobs on GitHub (not for a fork's PR, nor one that changes ci.yml), or node scripts/pre-merge.mjs (minutes: run it in the background), then merge.`;
}

// Runs the suites on the checkout at `cwd` and records its tree. Returns what is wrong, or null.
export function runAndRecord(cwd, say = console.error) {
  const { tree, suites } = landing(cwd, 'HEAD');
  const own = () => git(cwd, 'rev-parse', 'HEAD^{tree}');
  // Line endings that autocrlf changed are no edit.
  const dirty = () => {
    const stray = git(cwd, 'ls-files', '--others', '--exclude-standard', ':/').split('\n').filter(Boolean);
    return [git(cwd, 'diff', '--ignore-cr-at-eol', 'HEAD') && 'uncommitted changes', stray.length && `untracked files (${stray.slice(0, 5).join(', ')})`].filter(Boolean).join(' and ');
  };
  if (!tree) return `HEAD conflicts with ${MAIN}: merge it in first`;
  if (tree !== own()) return `HEAD is behind ${MAIN}: git merge ${MAIN} first, so that what runs here is what lands`;
  if (dirty()) return `the checkout has ${dirty()}: the suites would test something else than the commit`;
  const wrong = runSuites(git(cwd, 'rev-parse', '--show-toplevel'), suites, say);
  if (wrong) return wrong;
  if (tree !== own() || dirty()) return 'the checkout changed while the suites ran: run them again';
  const record = recordOf(cwd, tree);
  mkdirSync(join(record, '..'), { recursive: true });
  writeFileSync(record, `${new Date().toISOString()} ${suites.map((s) => s.name).join(', ') || 'no suite due'}\n`);
  say(`pre-merge: ${suites.length} suites passed; ${tree} recorded`);
  return null;
}

function main(args) {
  const cwd = process.cwd();
  if (args[0] !== '--check') {
    git(cwd, 'fetch', '-q', 'origin', 'main');
    return runAndRecord(cwd);
  }
  const pr = JSON.parse(execFileSync('gh', ['pr', 'view', ...args.slice(1, 2), '--json', 'baseRefName,headRefOid,isCrossRepository,statusCheckRollup'], { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }));
  if (pr.baseRefName !== 'main') return null;
  git(cwd, 'fetch', '-q', 'origin', 'main', pr.headRefOid);
  return uncovered(cwd, pr.headRefOid, pr);
}

const isMain = (() => { try { return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url)); } catch { return false; } })();
if (isMain) {
  let wrong;
  try { wrong = main(process.argv.slice(2)); } catch (e) { wrong = (e.stderr || e.message).toString().trim(); }
  if (wrong) { console.error(`pre-merge: ${wrong}`); process.exitCode = 1; }
}
