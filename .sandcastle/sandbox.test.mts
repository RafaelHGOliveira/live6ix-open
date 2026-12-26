// The agents' tokens reach claude's environment and no process's argv (issue #53). Runs the real
// bwrap() sandbox, as the loop does, on a throwaway repo with canary tokens.
// Run from a checkout with node_modules: node --import tsx --test .sandcastle/*.test.mts
import { createSandbox, claudeCode } from "@ai-hero/sandcastle";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { agentSandbox, checkSecrets, SECRETS } from "./sandbox.mts";

const temps: string[] = [];
after(() => temps.forEach((d) => rmSync(d, { recursive: true, force: true })));
const temp = (prefix: string) => {
  const d = mkdtempSync(join(tmpdir(), prefix));
  temps.push(d);
  return d;
};
const canary = () => `canary-${randomBytes(16).toString("hex")}`;

// A git repo with one commit and a .sandcastle/ holding `files`
function repo(files: Record<string, string>, mode = 0o600) {
  const dir = temp("sandcastle-secrets-test-");
  const git = (...a: string[]) => execFileSync("git", ["-C", dir, ...a]);
  git("init", "-q", "-b", "main");
  git("-c", "user.name=test", "-c", "user.email=test@test.invalid", "commit", "-q", "--allow-empty", "-m", "init");
  mkdirSync(join(dir, ".sandcastle"));
  for (const [name, text] of Object.entries(files)) {
    writeFileSync(join(dir, ".sandcastle", name), text);
    chmodSync(join(dir, ".sandcastle", name), mode);
  }
  return dir;
}

// The pids, never the args, of the processes whose argv holds one of `values`
function argvHolding(values: string[]) {
  const pids: string[] = [];
  for (const pid of readdirSync("/proc").filter((p) => /^\d+$/.test(p))) {
    try {
      const argv = readFileSync(`/proc/${pid}/cmdline`, "utf8");
      if (values.some((v) => argv.includes(v))) pids.push(pid);
    } catch {
      // the process ended
    }
  }
  return pids;
}

test("the tokens reach claude's environment and no process's argv", async () => {
  const oauth = canary();
  const gh = canary();
  const dir = repo({ [SECRETS]: `# tokens\r\n  export CLAUDE_CODE_OAUTH_TOKEN = ${oauth}  \r\nGH_TOKEN="${gh}"\nANTHROPIC_API_KEY=`, ".env": "" });
  // a stand-in for the real claude, after the shim on PATH: says which tokens it got, then stays
  // up long enough for the argv scan
  const fake = temp("sandcastle-fake-claude-");
  writeFileSync(join(fake, "claude"), [
    "#!/bin/sh",
    `[ "$CLAUDE_CODE_OAUTH_TOKEN" = '${oauth}' ] && echo oauth-ok`,
    `[ "$GH_TOKEN" = '${gh}' ] && echo gh-ok`,
    `[ -z "\${ANTHROPIC_API_KEY+set}" ] && echo empty-unset`,
    "cat >/dev/null",
    "sleep 2",
  ].join("\n"), { mode: 0o700 });
  const path = process.env.PATH;
  process.env.PATH = `${fake}:${path}`;
  const sandbox = await createSandbox({ branch: "test", sandbox: agentSandbox(dir), cwd: dir })
    .finally(() => { process.env.PATH = path; });
  const seen = new Set<string>();
  const scan = setInterval(() => argvHolding([oauth, gh]).forEach((p) => seen.add(p)), 10);
  try {
    // the very command run() gives the sandbox for an agent
    const cmd = claudeCode("opus", { effort: "high" }).buildPrintCommand({ prompt: "hi", dangerouslySkipPermissions: true });
    assert.match(cmd.command, /--model 'opus'|--model opus/);
    const r = await sandbox.exec(cmd.command, { stdin: cmd.stdin });
    assert.equal(r.exitCode, 0, r.stderr);
    assert.deepEqual(r.stdout.trim().split("\n"), ["oauth-ok", "gh-ok", "empty-unset"]);
  } finally {
    clearInterval(scan);
    await sandbox.close();
  }
  assert.deepEqual([...seen], [], `a token was on the command line of pid(s) ${[...seen].join(", ")}`);
});

test("no agent while .sandcastle/.env defines a token", () => {
  const dir = repo({ [SECRETS]: `GH_TOKEN=${canary()}\n`, ".env": `IS_SANDBOX=1\nCLAUDE_CODE_OAUTH_TOKEN=\nGH_TOKEN=${canary()}\n` });
  assert.throws(() => checkSecrets(dir), /\.env defines CLAUDE_CODE_OAUTH_TOKEN, GH_TOKEN: .*command line/);
});

test("no agent while .sandcastle/.env defines a key of the secrets file", () => {
  const dir = repo({ [SECRETS]: `OTHER_SECRET=${canary()}\n`, ".env": "OTHER_SECRET=\n" });
  assert.throws(() => checkSecrets(dir), /\.env defines OTHER_SECRET/);
});

test("no agent while .sandcastle/.env defines a token behind `export` or another credential name", () => {
  const dir = repo({ [SECRETS]: `GH_TOKEN=${canary()}\n`, ".env": `export GH_TOKEN=${canary()}\n  ANTHROPIC_AUTH_TOKEN = ${canary()}\nGH_PAT=\n` });
  assert.throws(() => checkSecrets(dir), /\.env defines GH_TOKEN, ANTHROPIC_AUTH_TOKEN, GH_PAT:/);
});

test("no agent without the secrets file", () => {
  assert.throws(() => checkSecrets(repo({})), /secrets\.env is missing/);
});

test("no agent while the secrets file has no value", () => {
  for (const text of ["", "# GH_TOKEN=x\nCLAUDE_CODE_OAUTH_TOKEN=\nGH_TOKEN= \r\n", "GH_TOKEN=\"\"\n", "export GH_TOKEN = \"\"\nCLAUDE_CODE_OAUTH_TOKEN=  '' \r\n"]) {
    assert.throws(() => checkSecrets(repo({ [SECRETS]: text })), /secrets\.env has no token/);
  }
  checkSecrets(repo({ [SECRETS]: `CLAUDE_CODE_OAUTH_TOKEN=\n  export GH_TOKEN = "${canary()}"\r\n` }));
});

test("a bad line of the secrets file stops claude without showing it", async () => {
  const token = canary();
  const dir = repo({ [SECRETS]: `# tokens\nGH-TOKEN=${token}\n` });
  const sandbox = await createSandbox({ branch: "test", sandbox: agentSandbox(dir), cwd: dir });
  try {
    const r = await sandbox.exec("claude --version");
    assert.equal(r.exitCode, 2);
    assert.match(r.stderr, /line 2: not KEY=value/);
    assert.ok(!`${r.stdout}${r.stderr}`.includes(token), "the bad line was shown");
  } finally {
    await sandbox.close();
  }
});

test("no agent while the secrets file is readable by others", () => {
  const dir = repo({ [SECRETS]: `GH_TOKEN=${canary()}\n` }, 0o644);
  assert.throws(() => checkSecrets(dir), /readable by group or others/);
});

test("the prompts' gh lines, run before claude starts, get GH_TOKEN", async () => {
  const gh = canary();
  const dir = repo({ [SECRETS]: `GH_TOKEN=${gh}\n`, ".env": "" });
  // a stand-in for the real gh, after the shim on PATH
  const fake = temp("sandcastle-fake-gh-");
  writeFileSync(join(fake, "gh"), ["#!/bin/sh", `[ "$GH_TOKEN" = '${gh}' ] && echo gh-ok`].join("\n"), { mode: 0o700 });
  const path = process.env.PATH;
  process.env.PATH = `${fake}:${path}`;
  const sandbox = await createSandbox({ branch: "test", sandbox: agentSandbox(dir), cwd: dir })
    .finally(() => { process.env.PATH = path; });
  try {
    // as Sandcastle expands a prompt's !`gh issue view ...`
    const r = await sandbox.exec("gh issue view 1");
    assert.equal(r.exitCode, 0, r.stderr);
    assert.equal(r.stdout.trim(), "gh-ok");
  } finally {
    await sandbox.close();
  }
});
