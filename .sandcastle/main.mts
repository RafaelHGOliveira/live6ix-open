import { run, claudeCode } from "@ai-hero/sandcastle";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { agentSandbox } from "./sandbox.mts";

// One ticket (label Sandcastle) per run, up to a reviewed PR:
//   0. host picks the ticket and the base: dependencies closed -> starts from main;
//      dependency with an open Sandcastle PR -> stacks on that PR's branch
//   1. planner (PLANNER) reads the ticket and its context and prints a plan; it changes nothing.
//      implementer (IMPLEMENTER, a fresh session per ticket) gets the ticket and that plan,
//      codes, runs the checks it can inside the sandbox and commits on its own branch (bwrap
//      sandbox, no push). The plan, with the implementer's deviations, goes in the PR body.
//   2. host runs the SUITE steps in a worktree of that branch, pushes and opens the PR
//      (draft while the suite is red). Merging is the owner's call.
//   3. red suite: the log goes back to the implementer's own session to fix; no review yet
//   4. green suite (or no fix rounds left): reviewer (REVIEWER). The first review is a fresh,
//      independent session that gets the issue, the plan, the diff and the suite result, never
//      the implementer's transcript. A re-review resumes the reviewer's own session, scoped to
//      "were the blockers resolved, and did the fix break anything?"
//   5. the verdict separates blockers from nits; only blockers trigger the fixer (IMPLEMENTER),
//      which resumes the implementer's session. A fresh fixer session only when the round-2
//      review repeats a blocker. Nits stay in the review on the PR for the owner.
//   Suite fixes and review fixes share FIX_ROUNDS.
//
// Needs @ai-hero/sandcastle and tsx installed (npm), plus gh logged in and the agents' tokens in
// .sandcastle/secrets.env, never in .sandcastle/.env (sandbox.mts).
// Run:                 npx tsx .sandcastle/main.mts
// Resume a branch/PR:  SANDCASTLE_BRANCH=<branch> npx tsx .sandcastle/main.mts
// Only rerun the suite: SANDCASTLE_BRANCH=<branch> SANDCASTLE_RETEST=1 npx tsx .sandcastle/main.mts

// Models by alias, never a pinned id: the claude CLI resolves an alias to its newest version.
const PLANNER = "opus";
const IMPLEMENTER = "sonnet"; // also the suite fixer and the fixer
const REVIEWER = "opus";
// Effort for every agent: SANDCASTLE_EFFORT from /etc/vps-agents/sandcastle/<repo>.conf, else medium.
type Effort = "low" | "medium" | "high";
const EFFORTS: readonly Effort[] = ["low", "medium", "high"];
const EFFORT = (process.env.SANDCASTLE_EFFORT || "medium") as Effort;
if (!EFFORTS.includes(EFFORT)) throw new Error(`SANDCASTLE_EFFORT must be ${EFFORTS.join(", ")}; got "${EFFORT}"`);
// Every agent is built through this helper, so the effort lives in one place.
const agent = (model: string) => claudeCode(model, { effort: EFFORT });
const FIX_ROUNDS = 2;
const LABEL = "Sandcastle";
const MAIN = "main";
// Host suite, run in order from the root of a worktree of the branch, each under a 45 min timeout.
// `when`: the step runs only when the branch's diff against its PR base touches one of these paths.
// `result`: the step's summary line also shows the last line of its output that matches.
type Step = { name: string; cmd: string; when?: string[]; result?: RegExp };
// Add each build/test step here as the code lands (one entry per package or toolchain, with `when`
// for the slow ones), and update NOT_ON_LINUX and the Verify step of prompt.md (and the checks
// named in fix-prompt.md and suite-fix-prompt.md) with them.
// 4b825dc... is git's empty tree: the whitespace check covers every tracked file, not only the diff.
const SUITE: Step[] = [
  { name: "whitespace", cmd: "git diff --check 4b825dc642cb6eb9a060e54bf8d69288fbee4904 HEAD" },
  { name: "live6ix scan", cmd: "bash scripts/scan-live6ix.sh", result: /^scan: .*$/gm },
  { name: "pages test", cmd: "node --test server/test/*.test.js" },
  { name: "third-party notices", cmd: "node scripts/third-party-notices.mjs --check" },
  { name: "app-core clippy", cmd: "cd app-core && cargo clippy --locked --all-targets -- -D warnings" },
  { name: "app-core test", cmd: "cd app-core && cargo test --locked" },
  // the loop's own test (no token on a command line) needs the host checkout's node_modules
  { name: "sandcastle test", cmd: 'ln -s "$SANDCASTLE_HOST/node_modules" node_modules && node --import tsx --test .sandcastle/*.test.mts', when: [".sandcastle/"] },
];
// Said in every PR body: what the suite above cannot cover on this Linux VPS
const NOT_ON_LINUX = "`app/` (the Windows App: its build, clippy and `cargo test`), the FFmpeg build in `app/ffmpeg/` (a GitHub Actions workflow) and anything else that needs Windows cannot run on this VPS. If this PR touches them, check them on Windows before merging.";
// One suite step at a time across all Sandcastle loops on this VPS (2 vCPU / 8 GB)
const SUITE_LOCK = "/run/lock/sandcastle-suite.lock";
// Shared cargo target (and the sandbox's CARGO_HOME) so no step or agent rebuilds from scratch;
// CARGO_BUILD_JOBS=1 and loop.sh's nice keep it from starving the VPS's other services.
const TARGET = join(process.cwd(), "target");
mkdirSync(join(TARGET, "cargo-home"), { recursive: true });
const CARGO_ENV = { CARGO_TARGET_DIR: TARGET, CARGO_BUILD_JOBS: "1" };
// running as root: claude requires IS_SANDBOX=1 to skip permission prompts. The tokens: sandbox.mts
const sandbox = () => agentSandbox(process.cwd(), {
  env: { IS_SANDBOX: "1", ...CARGO_ENV, CARGO_HOME: join(TARGET, "cargo-home") },
  mounts: [{ hostPath: TARGET, sandboxPath: TARGET }],
});

const git = (...args: string[]) =>
  execFileSync("git", args, { encoding: "utf8" }).trim();
const gh = (...args: string[]) =>
  execFileSync("gh", args, { encoding: "utf8" }).trim();

type Suite = { passed: boolean; status: number | null; tail: string };

// Whether the branch's diff against its PR base (from their merge base) touches one of `paths`.
// A stacked base already deleted (merged) falls back to MAIN. A diff that fails (no merge base)
// counts as touching, with the reason in `why`, so the step runs and the loop goes on.
function touches(branch: string, base: string, paths: string[]): { ref: string; yes: boolean; why?: string } {
  const known = spawnSync("git", ["rev-parse", "-q", "--verify", baseRef(base)]).status === 0;
  const ref = known ? baseRef(base) : baseRef(MAIN);
  const d = spawnSync("git", ["diff", "--name-only", `${ref}...${branch}`, "--", ...paths], { encoding: "utf8" });
  if (d.status !== 0) return { ref, yes: true, why: `run anyway: \`git diff ${ref}...${branch}\` failed: ${d.stderr.trim().split("\n")[0]}` };
  return { ref, yes: d.stdout.trim() !== "" };
}

function runSuite(branch: string, base: string): Suite {
  const wt = mkdtempSync(join(tmpdir(), "sandcastle-test-"));
  git("worktree", "add", "-q", "--detach", wt, branch);
  const summary: string[] = [];
  const failures: string[] = [];
  let status: number | null = 0;
  for (const step of SUITE) {
    const diff = step.when && touches(branch, base, step.when);
    if (diff && !diff.yes) {
      summary.push(`skipped: ${step.name} (the diff against ${diff.ref} touches none of ${step.when!.map((p) => `\`${p}\``).join(", ")})`);
      continue;
    }
    console.log(`\nSuite step ${step.name} on ${branch}...`);
    // a hung step must not stall the loop (124 = timed out)
    // flock waits for the other loops' suites; the timeout starts once the lock is held.
    // -o: a daemon a step leaves behind (sccache, a test server) must not keep the lock
    const t = spawnSync("flock", ["-o", SUITE_LOCK, "timeout", "-k", "60", "2700", "bash", "-c", step.cmd], {
      cwd: wt,
      env: { ...process.env, ...CARGO_ENV, SANDCASTLE_HOST: process.cwd() },
      encoding: "utf8",
      maxBuffer: 256 * 1024 * 1024,
    });
    const ok = t.status === 0;
    const result = step.result && [...`${t.stdout}`.matchAll(step.result)].at(-1)?.[0];
    summary.push(`${ok ? "ok" : "FAILED"}: ${step.name} (\`${step.cmd}\`, status ${t.status}${t.status === 124 ? ", timed out" : ""}${diff && diff.why ? `; ${diff.why}` : ""})${result ? `: ${result}` : ""}`);
    if (!ok) {
      status = t.status;
      failures.push(`--- ${step.name} (last lines)`, ...`${t.stdout}${t.stderr}`.trim().split("\n").slice(-30));
    }
  }
  git("worktree", "remove", "--force", wt);
  rmSync(wt, { recursive: true, force: true });
  const suite = { passed: !failures.length, status, tail: [...summary, ...failures].join("\n") };
  console.log(suite.passed ? "Suite passed." : `Suite FAILED (status ${status}).`);
  return suite;
}

// Per-branch flow state (Claude session ids, plan, last review), kept under the git-ignored
// .sandcastle/logs/ so a resumed run (SANDCASTLE_BRANCH) continues the same sessions.
type Blocker = { id: string; summary: string; repeat?: boolean };
type State = {
  plan?: string; // the planner's plan as the implementer left it, shown in the PR body
  implementer?: string; // implementer's session id: suite and review fixes resume it
  reviewer?: string; // reviewer's session id: re-reviews resume it
  reviewedSha?: string; // the head the last review saw
  blockers?: Blocker[]; // blockers of the last review
  rounds?: number; // fix rounds spent so far
  suite?: { sha: string; passed: boolean }; // last suite result and the head it ran on
};
const LOGS = join(process.cwd(), ".sandcastle", "logs");
const stateFile = (branch: string) => join(LOGS, `state-${branch.replace(/[^\w.-]/g, "_")}.json`);
function loadState(branch: string): State {
  if (!existsSync(stateFile(branch))) return {};
  try {
    return JSON.parse(readFileSync(stateFile(branch), "utf8"));
  } catch (e) {
    console.log(`State file ${stateFile(branch)} is unreadable (${e}); starting from an empty state.`);
    return {};
  }
}
// write and rename: a run killed mid-write never leaves half a JSON file
const saveState = (branch: string, s: State) => {
  mkdirSync(LOGS, { recursive: true });
  writeFileSync(`${stateFile(branch)}.tmp`, JSON.stringify(s, null, 2));
  renameSync(`${stateFile(branch)}.tmp`, stateFile(branch));
};
const sessionOf = (r: { iterations: { sessionId?: string }[] }) => r.iterations.at(-1)?.sessionId;
// last <tag>...</tag> block the agent printed
const tagged = (out: string, tag: string) =>
  [...out.matchAll(new RegExp(`<${tag}>([\\s\\S]*?)</${tag}>`, "g"))].at(-1)?.[1].trim();

type RunOpts = Parameters<typeof run>[0];
type AgentOpts = Omit<RunOpts, "sandbox" | "resumeSession">;
// Runs an agent, resuming a Claude session when given one. If that session can no longer be
// resumed (its JSONL is gone from the host), falls back to a fresh session with freshOpts
// (a prompt that does not assume the old session's memory) instead of failing.
async function runAgent(opts: AgentOpts, resume?: string, freshOpts: AgentOpts = opts) {
  if (resume) {
    try {
      return { r: await run({ ...opts, sandbox: sandbox(), resumeSession: resume } as RunOpts), resumed: true };
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      if (!/resumeSession|Session resume failed/.test(msg)) throw e;
      console.log(`Could not resume session ${resume} (${msg}); starting a fresh one.`);
    }
  }
  return { r: await run({ ...freshOpts, sandbox: sandbox() } as RunOpts), resumed: false };
}

// PR base: MAIN or the branch of another Sandcastle PR (stacked)
const baseRef = (base: string) => `origin/${base}`;
// This branch's own commits: not in the base and not in MAIN (a stacked branch that merged
// MAIN in would otherwise list all of its history), oldest first, merges left out
const ownLog = (branch: string, base: string, format: string) =>
  git("log", "--reverse", "--no-merges", `--format=${format}`, branch, `^${baseRef(base)}`, `^${baseRef(MAIN)}`);

// GitHub refuses a PR body or comment over 65536 characters; keep a margin
const BODY_MAX = 60000;
const CUT_NOTE = "\n\n_[Commit messages truncated here to fit GitHub's limit; the full text is in the comments below.]_";
const PLAN_MAX = BODY_MAX / 4; // the plan's share of the body
const PLAN_CUT_NOTE = "\n\n_[Plan truncated here to fit GitHub's limit; the full text is in the comments below.]_";
const chunks = (text: string) => {
  const out: string[] = [];
  for (let i = 0; i < text.length; i += BODY_MAX) out.push(text.slice(i, i + BODY_MAX));
  return out;
};

// The PR body, and the full commit log and plan when either had to be cut to fit (post them
// as comments)
function prBody(branch: string, base: string, s: Suite, issue?: string): { body: string; full?: string } {
  const log = ownLog(branch, base, "%B%x00").split("\x00").map((c) => c.trim()).filter(Boolean).join("\n\n---\n\n");
  const stacked = base === MAIN ? "" :
    `> Stacked on \`${base}\`. Merge the PR below first; GitHub retargets this one to ${MAIN}.\n`;
  const planText = state.plan ?? "_(no plan: no agent printed one, or this branch predates the plan)_";
  const planCut = planText.length > PLAN_MAX;
  const plan = ["", "## Plan", "",
    planCut ? planText.slice(0, PLAN_MAX - PLAN_CUT_NOTE.length) + PLAN_CUT_NOTE : planText].join("\n");
  const tail = [
    plan,
    "",
    "## Suite (on the host, Linux)",
    s.passed ? "Passed." : `**Failed** (status ${s.status}).`,
    "",
    "```",
    // a suite tail full of long lines must not crowd out the rest
    s.tail.length > BODY_MAX / 2 ? `...\n${s.tail.slice(-BODY_MAX / 2)}` : s.tail,
    "```",
    "",
    `**Not tested on Linux:** ${NOT_ON_LINUX}`,
    "",
    issue ? (s.passed ? `Closes #${issue}` : `Refs #${issue}`) : "",
    "",
    "_Opened by Sandcastle. Do not merge without the owner's review._",
  ].join("\n");
  const room = BODY_MAX - stacked.length - tail.length - 2;
  const full = planCut ? `${log}\n\n## Plan\n\n${planText}` : log;
  if (log.length <= room) return { body: [stacked, log, tail].join("\n"), full: planCut ? full : undefined };
  const cut = log.slice(0, room - CUT_NOTE.length) + CUT_NOTE;
  return { body: [stacked, cut, tail].join("\n"), full };
}

function postFullLog(pr: string, full?: string) {
  if (!full) return;
  const parts = chunks(full);
  parts.forEach((p, i) =>
    gh("pr", "comment", pr, "--body", `Full text of what was cut from the PR body (${i + 1}/${parts.length}):\n\n${p}`));
}

const reviewBodies = (pr: string): string[] =>
  JSON.parse(gh("pr", "view", pr, "--json", "reviews", "--jq", "[.reviews[].body]"));
const verdictLine = (body = "") => body.split("\n")[0].toLowerCase();
const lastVerdict = (pr: string) => verdictLine(reviewBodies(pr).at(-1));

// The blockers of the review just posted (its body is `posted`). The <verdict> JSON gives the
// ids; when it is missing or invalid, or says "no blockers" while the review says "needs
// changes", the review wins. A fresh session's "repeat" flags mean nothing: dropped.
function parseBlockers(out: string, posted: string, resumed: boolean): Blocker[] {
  const needsChanges = verdictLine(posted).includes("needs changes");
  const raw = tagged(out, "verdict");
  let list: Blocker[] | undefined;
  if (raw) {
    try {
      const v = JSON.parse(raw);
      if (Array.isArray(v.blockers)) {
        list = v.blockers.map((b: Partial<Blocker>, n: number) =>
          ({ id: String(b.id ?? `B${n + 1}`), summary: String(b.summary ?? ""), repeat: resumed && b.repeat === true }));
      }
    } catch {
      // no valid JSON: fall back to the verdict line of the posted review
    }
  }
  if (list?.length) return list;
  return needsChanges ? [{ id: "unparsed", summary: "see the latest review" }] : [];
}

// First review: a fresh, independent session (issue, plan in the PR body, diff, suite result;
// never the implementer's transcript). Re-review: resumes the reviewer's own session; if that
// session is gone, a fresh full review instead. Returns false when no review was posted.
async function review(pr: string, branch: string, issue?: string): Promise<boolean> {
  const head = git("rev-parse", branch);
  const again = Boolean(state.reviewer && state.reviewedSha);
  const before = reviewBodies(pr).length;
  const opts = (re: boolean): AgentOpts => ({
    name: re ? "re-reviewer" : "reviewer",
    agent: agent(REVIEWER),
    promptFile: re ? "./.sandcastle/re-review-prompt.md" : "./.sandcastle/review-prompt.md",
    promptArgs: { PR: pr, BRANCH: branch, ISSUE: issue ?? "", REVIEWED: state.reviewedSha ?? "" },
    maxIterations: 1,
    branchStrategy: { type: "branch", branch },
  });
  const { r, resumed } = await runAgent(opts(again), again ? state.reviewer : undefined, opts(false));
  state.reviewer = sessionOf(r) ?? state.reviewer;
  const bodies = reviewBodies(pr);
  if (bodies.length <= before) {
    // nothing posted: do not read "no review" as "no blockers"; the next run reviews this head again
    saveState(branch, state);
    console.log("Review missing: the reviewer posted no review on the PR.");
    return false;
  }
  state.reviewedSha = head;
  state.blockers = parseBlockers(r.stdout, bodies.at(-1) ?? "", resumed);
  saveState(branch, state);
  console.log(`Review: ${state.blockers.length} blocker(s)${state.blockers.some((b) => b.repeat) ? ", some repeated" : ""}.`);
  return true;
}

// Fixes resume the implementer's session (IMPLEMENTER). Review blockers go to the fixer in a
// fresh session only when the reviewer repeated a blocker it had already raised.
async function fix(kind: "suite" | "review", pr: string, branch: string) {
  const repeated = kind === "review" && (state.blockers ?? []).some((b) => b.repeat);
  if (repeated) console.log("The reviewer repeated a blocker: fresh fixer session.");
  const { r } = await runAgent({
    name: kind === "suite" ? "suite-fixer" : "fixer",
    agent: agent(IMPLEMENTER),
    promptFile: kind === "suite" ? "./.sandcastle/suite-fix-prompt.md" : "./.sandcastle/fix-prompt.md",
    promptArgs: { PR: pr, BRANCH: branch },
    maxIterations: 1,
    branchStrategy: { type: "branch", branch },
  }, repeated ? undefined : state.implementer);
  if (!repeated) {
    // a fresh fallback session becomes the one the next fix resumes
    state.implementer = sessionOf(r) ?? state.implementer;
    saveState(branch, state);
  }
  return r.commits.length > 0;
}

function publish(pr: string, branch: string, base: string, s: Suite, issue?: string) {
  git("push", "-q", "origin", branch);
  const b = prBody(branch, base, s, issue);
  gh("pr", "edit", pr, "--body", b.body);
  postFullLog(pr, b.full);
  const draft = gh("pr", "view", pr, "--json", "isDraft", "--jq", ".isDraft") === "true";
  if (s.passed && draft) gh("pr", "ready", pr);
  if (!s.passed && !draft) gh("pr", "ready", pr, "--undo");
}

// --- 0. pick the ticket and the base -----------------------------------------
type Issue = { number: number; title: string; body: string; labels: { name: string }[] };

function pickTicket(): { issue: number; base: string; on?: number } | "empty" | "wait" {
  const open: Issue[] = JSON.parse(gh("issue", "list", "--state", "open", "--limit", "300",
    "--json", "number,title,body,labels"));
  const openNums = new Set(open.map((i) => i.number));
  const prs: { number: number; headRefName: string; body: string }[] = JSON.parse(
    gh("pr", "list", "--state", "open", "--limit", "100", "--json", "number,headRefName,body"));
  const prByIssue = new Map<number, { number: number; branch: string }>();
  for (const p of prs) {
    // the body's own "Closes/Refs #N" line, the last one: the plan above it is free text
    const m = p.headRefName.startsWith("sandcastle/") && [...p.body.matchAll(/^(?:Closes|Refs) #(\d+)\r?$/gm)].at(-1);
    if (m) prByIssue.set(+m[1], { number: p.number, branch: p.headRefName });
  }
  const isSpec = (i: Issue) => /^## Problem Statement/m.test(i.body) && !/^## What to build/m.test(i.body);
  const series = (t: string) => t.match(/^(.+?)\s+(\d+)\/(\d+):/);
  const parent = (b: string) => b.match(/^## Parent\s+#(\d+)/m)?.[1];
  const section = (b: string, h: string) => {
    const at = b.indexOf(`## ${h}`);
    if (at < 0) return "";
    const next = b.indexOf("\n## ", at + 3);
    return b.slice(at, next < 0 ? undefined : next);
  };
  const deps = (i: Issue) => {
    const d = new Set([...section(i.body, "Blocked by").matchAll(/#(\d+)/g)].map((m) => +m[1]));
    const s = series(i.title);
    if (s) {
      const prev = open.find((o) => {
        const t = series(o.title);
        return t && t[1] === s[1] && +t[2] === +s[2] - 1 && t[3] === s[3] && parent(o.body) === parent(i.body);
      });
      if (prev) d.add(prev.number);
    }
    // GitHub's native dependencies (this repo's way of saying "Blocked by")
    const native: number[] = JSON.parse(gh("api", `repos/{owner}/{repo}/issues/${i.number}/dependencies/blocked_by`,
      "--jq", "[.[].number]"));
    for (const n of native) d.add(n);
    return [...d];
  };

  const queue = open
    .filter((i) => i.labels.some((l) => l.name === LABEL) && !isSpec(i) && !prByIssue.has(i.number))
    .sort((a, b) => a.number - b.number);
  if (!queue.length) return "empty";
  for (const i of queue) {
    let ready = true;
    const stacks = new Map<string, number>();
    for (const d of deps(i)) {
      if (!openNums.has(d)) continue; // closed: already in main
      const p = prByIssue.get(d);
      if (p) stacks.set(p.branch, p.number);
      else ready = false; // open dependency with no PR yet
    }
    // two different stacks cannot be stacked: wait for one of the merges
    if (ready && stacks.size <= 1) {
      const [b, on] = [...stacks][0] ?? [MAIN, undefined];
      return { issue: i.number, base: b, on };
    }
  }
  return "wait";
}

// --- 1. implement -------------------------------------------------------------
git("fetch", "-q", "--prune", "origin");
let branch = process.env.SANDCASTLE_BRANCH ?? "";
let state: State = branch ? loadState(branch) : {};
let base = MAIN;
let issue: string | undefined;
if (!branch) {
  const pick = pickTicket();
  if (process.env.SANDCASTLE_DRYRUN) {
    console.log("dry-run:", JSON.stringify(pick));
    process.exit(0);
  }
  if (pick === "empty") {
    console.log(`No open ticket with the label ${LABEL}. Done.`);
    process.exit(0);
  }
  if (pick === "wait") {
    console.log("No eligible ticket now (dependencies without a PR or on different stacks). Waiting for merges.");
    process.exit(0);
  }
  issue = String(pick.issue);
  base = pick.base;
  console.log(`Ticket #${issue}, base ${base}${pick.on ? ` (stacked on PR #${pick.on})` : ""}`);
  const stamp = new Date().toISOString().replace(/\D/g, "").slice(0, 14);
  branch = `sandcastle/${issue}-${stamp}`;
  const args = {
    ISSUE: issue,
    BASE: base,
    BASE_NOTE: pick.on
      ? `It already contains the work of PR #${pick.on}, which is not merged yet: build on it, do not redo it.`
      : "It is the current main.",
  };
  // Both agents start from this commit, even if the base moves or is deleted while the planner works.
  const start = git("rev-parse", baseRef(base));
  // The planner gets a throwaway local branch: whatever it might write never reaches the implementer.
  const planBranch = `${branch}-plan`;
  const planned = await run({
    name: "planner",
    sandbox: sandbox(),
    agent: agent(PLANNER),
    promptFile: "./.sandcastle/plan-prompt.md",
    promptArgs: args,
    maxIterations: 1,
    branchStrategy: { type: "branch", branch: planBranch, baseBranch: start },
  });
  if (planned.preservedWorktreePath) git("worktree", "remove", "--force", planned.preservedWorktreePath);
  git("branch", "-q", "-D", planBranch);
  const plan = tagged(planned.stdout, "plan");
  if (!plan) console.log("The planner printed no <plan>; the implementer writes its own.");
  const branchStrategy = { type: "branch", branch, baseBranch: start } as const;
  const work = await run({
    name: "worker",
    sandbox: sandbox(),
    agent: agent(IMPLEMENTER),
    promptFile: "./.sandcastle/prompt.md",
    promptArgs: { ...args, PLAN: plan ?? "(The planner printed no plan: write your own in step 2.)" },
    maxIterations: 1,
    branchStrategy,
  });
  // fresh implementer session per ticket; its id and the plan are kept for the fixes and the PR body
  state = { implementer: sessionOf(work), plan: tagged(work.stdout, "plan") ?? plan };
  if (!state.plan) console.log("No agent printed a <plan>; the PR body says so.");
  saveState(branch, state);
  if (!work.commits.length) {
    // otherwise the same ticket would be picked again on the next loop
    gh("issue", "edit", issue, "--remove-label", LABEL);
    gh("issue", "comment", issue, "--body",
      "Sandcastle: the agent finished without a commit (probably blocked; see its comment). Label removed; add it back to retry.");
    console.log(`Agent made no commit on #${issue}. Label removed; moving on.`);
    process.exit(0);
  }
} else {
  base = process.env.SANDCASTLE_BASE ??
    (gh("pr", "list", "--head", branch, "--state", "open", "--json", "baseRefName", "--jq", ".[0].baseRefName // empty") || MAIN);
}

// on resume, the issue comes from the first commit (the worker's); fix commits cite the PR
const firstLog = ownLog(branch, base, "%B");
if (!firstLog) throw new Error(`${branch} has no commits beyond ${baseRef(base)} and ${MAIN}`);
issue ??= firstLog.match(/#(\d+)/)?.[1];

// --- 2–5. suite, PR, review and fix rounds (skips what already exists on resume) ---
const head = () => git("rev-parse", branch);
function suite(): Suite {
  const s = runSuite(branch, base);
  state.suite = { sha: head(), passed: s.passed };
  saveState(branch, state);
  return s;
}
let pr = gh("pr", "list", "--head", branch, "--state", "open", "--json", "number", "--jq", ".[0].number // empty");
let passed: boolean;
if (!pr) {
  const s = suite();
  passed = s.passed;
  git("push", "-q", "-u", "origin", branch);
  // the stacked-on PR may have merged (and its branch been deleted) while this one ran
  if (base !== MAIN && spawnSync("git", ["ls-remote", "--exit-code", "--heads", "origin", base]).status !== 0) {
    console.log(`Base ${base} is gone (merged?); opening the PR against ${MAIN}.`);
    git("fetch", "-q", "origin", MAIN);
    base = MAIN;
  }
  const subject = ownLog(branch, base, "%s").split("\n")[0].replace(/^RALPH:\s*/, "");
  const b = prBody(branch, base, s, issue);
  let url: string;
  try {
    url = gh("pr", "create", "--base", base, "--head", branch, "--title", subject,
      "--body", b.body, ...(s.passed ? [] : ["--draft"]));
  } catch (e) {
    // the branch is pushed: leave the ticket for a resume instead of killing the loop
    const err = String((e as { stderr?: string }).stderr || e).trim().slice(0, 2000);
    if (issue) {
      gh("issue", "edit", issue, "--remove-label", LABEL);
      gh("issue", "comment", issue, "--body",
        `Sandcastle: opening the PR failed. The branch \`${branch}\` is pushed (suite ${s.passed ? "passed" : "failed"}).\n\n` +
        `\`\`\`\n${err}\n\`\`\`\n\nResume on the VPS with \`SANDCASTLE_BRANCH=${branch} SANDCASTLE_BASE=${base} npx tsx .sandcastle/main.mts\`. Label removed so the loop moves on.`);
    }
    console.log(`PR create failed on ${branch} (#${issue ?? "?"}): ${err.split("\n")[0]}. Left for a resume; moving on.`);
    process.exit(0);
  }
  pr = url.split("/").pop()!;
  console.log(`PR opened: ${url}`);
  postFullLog(pr, b.full);
} else if (process.env.SANDCASTLE_RETEST || state.suite?.sha !== head()) {
  // resumed: rerun the suite unless the last result is for this very head
  const s = suite();
  passed = s.passed;
  publish(pr, branch, base, s, issue);
} else {
  passed = state.suite.passed;
}
// only reruns the suite and updates the PR, no agent
if (process.env.SANDCASTLE_RETEST) process.exit(0);

let rounds = state.rounds ?? 0;
let missing = false; // the reviewer posted no review on the last head
const spendRound = () => {
  rounds++;
  state.rounds = rounds;
  saveState(branch, state);
};
for (;;) {
  if (!passed && rounds < FIX_ROUNDS) {
    // red suite: no review; the log goes back to the implementer
    spendRound();
    console.log(`\nFix round ${rounds}/${FIX_ROUNDS}: the suite failed, back to the implementer`);
    if (!(await fix("suite", pr, branch))) {
      console.log("The implementer made no commit for the suite. No rounds left for it.");
      rounds = FIX_ROUNDS;
      state.rounds = rounds;
      saveState(branch, state);
      continue;
    }
    const s = suite();
    passed = s.passed;
    publish(pr, branch, base, s, issue);
    continue;
  }
  // green suite, or no rounds left: one review per head
  if (state.reviewedSha !== head() && !(await review(pr, branch, issue))) {
    missing = true;
    break;
  }
  const blockers = state.blockers ?? [];
  if (!blockers.length || rounds >= FIX_ROUNDS) break;
  spendRound();
  console.log(`\nFix round ${rounds}/${FIX_ROUNDS}: ${blockers.map((b) => b.id).join(", ")}`);
  if (!(await fix("review", pr, branch))) {
    console.log("Fixer made no commit. Ending the rounds.");
    break;
  }
  const s = suite();
  passed = s.passed;
  publish(pr, branch, base, s, issue);
}

const url = gh("pr", "view", pr, "--json", "url", "--jq", ".url");
const left = state.blockers?.length ?? 0;
const verdict = missing ? "review missing, resume to review again" : `verdict: ${lastVerdict(pr)}; ${left} blocker(s) left`;
console.log(`\nDone: ${url} (${verdict}${passed ? "" : ", suite red"}; merging is up to you)`);
