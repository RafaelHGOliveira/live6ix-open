import { bwrap, type BwrapOptions } from "@ai-hero/sandcastle/sandboxes/bwrap";
import { existsSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

// The agents' tokens never go through Sandcastle's env: it reads every variable of
// .sandcastle/.env, and bwrap() passes each one, like its own `env`, as `--setenv KEY VALUE` on
// bwrap's command line, which ps, /proc/<pid>/cmdline and `systemctl status` show to every user
// (issue #53). They live in .sandcastle/secrets.env (mode 600, git-ignored; keys in
// secrets.env.example), mounted read-only into the sandbox. bin/claude, first on the sandbox's
// PATH, loads them into its own environment and runs the real claude; gh, run by the agent,
// inherits them.
export const SECRETS = "secrets.env";
const TOKENS = ["CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY", "GH_TOKEN", "GITHUB_TOKEN"];
// any other name that looks like a credential
const CREDENTIAL = /TOKEN|SECRET|PASSW|KEY|PAT|AUTH|CRED/i;
const BIN = join(import.meta.dirname, "bin");

// Keys of a .env file, read as Sandcastle reads .sandcastle/.env, without an `export ` prefix
// (Sandcastle keeps it in the key, and still passes the value)
const envKeys = (file: string) => !existsSync(file) ? [] : readFileSync(file, "utf8").split("\n")
  .map((l) => l.trim()).filter((l) => l && !l.startsWith("#") && l.includes("="))
  .map((l) => l.slice(0, l.indexOf("=")).trim().replace(/^export\s+/, ""));

// The path of the secrets file of `repo`, once it is safe to start an agent
export function checkSecrets(repo: string): string {
  const file = join(repo, ".sandcastle", SECRETS);
  if (!existsSync(file)) throw new Error(`${file} is missing: put the agents' tokens there (mode 600; keys in .sandcastle/${SECRETS}.example).`);
  if (statSync(file).mode & 0o077) throw new Error(`${file} is readable by group or others: chmod 600 it.`);
  // an empty file, or the example not filled in: without this the agent starts and fails as "not logged in"
  if (!readFileSync(file, "utf8").split("\n").some((l) => /^\s*[^#=\s][^=]*=\s*(?!(?:""|'')?\s*$)/.test(l))) {
    throw new Error(`${file} has no token: fill in the keys of .sandcastle/${SECRETS}.example.`);
  }
  const secret = new Set([...TOKENS, ...envKeys(file)]);
  const leaked = envKeys(join(repo, ".sandcastle", ".env")).filter((k) => secret.has(k) || CREDENTIAL.test(k));
  if (leaked.length) {
    throw new Error(`.sandcastle/.env defines ${leaked.join(", ")}: Sandcastle would put ${leaked.length > 1 ? "them" : "it"} on bwrap's command line. Move ${leaked.length > 1 ? "them" : "it"} to .sandcastle/${SECRETS}.`);
  }
  return file;
}

// A bwrap() sandbox for an agent of `repo`, with the tokens of its secrets file reaching claude's
// environment only. The sandbox's PATH is the host's when it starts, hence bin/ first on it.
export function agentSandbox(repo: string, options: BwrapOptions = {}) {
  const file = checkSecrets(repo);
  const path = process.env.PATH ?? "";
  if (path.split(":")[0] !== BIN) process.env.PATH = `${BIN}:${path}`;
  return bwrap({
    ...options,
    env: { ...options.env, SANDCASTLE_SECRETS: file },
    mounts: [...(options.mounts ?? []), { hostPath: file, sandboxPath: file, readonly: true }],
  });
}
