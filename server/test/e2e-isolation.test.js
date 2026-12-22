// The Windows e2e scripts (app/tests/*-e2e.mjs) run the real App on the Broadcaster's own PC. Each
// gives it folders of the run's for config.json, the Clips and what a release build unpacks, so a run
// never writes the Broadcaster's own: a run without SCREEN_SHARE_CONFIG once left its test settings
// in %APPDATA%\screen-share\config.json (2026-12-20). Each also keeps it on loopback alone
// (app-core/src/interfaces.rs, issue #90): the exe of each worktree would raise a Firewall prompt.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';

const TESTS = new URL('../../app/tests/', import.meta.url);
const OWN = ['SCREEN_SHARE_CONFIG', 'SCREEN_SHARE_CLIPS', 'SCREEN_SHARE_LOCAL'];

test('every Windows e2e script gives the App its own config, Clips and local folders, and loopback alone', () => {
  // The ones that start the App: ffmpeg-control-e2e.mjs runs ffmpeg.exe alone, which keeps no settings.
  const scripts = readdirSync(TESTS).filter((name) => name.endsWith('-e2e.mjs')).map((name) => [name, readFileSync(new URL(name, TESTS), 'utf8')]).filter(([, source]) => source.includes('live6ix-open.exe'));
  assert.ok(scripts.length >= 3, scripts.map(([name]) => name).join(' '));
  for (const [name, source] of scripts) {
    const envs = source.split('\n').filter((line) => /^\s*env: \{ \.\.\.process\.env\b/.test(line));
    assert.ok(envs.length >= 1, `${name} starts the App with no env of its own`);
    for (const env of envs) {
      for (const key of OWN) assert.match(env, new RegExp(`\\b${key}: `), `${name} leaves ${key} to the Broadcaster's own`);
      assert.match(env, /\bSCREEN_SHARE_DIRECT_LOOPBACK: '1'/, `${name} opens ports outside loopback`);
    }
  }
  const core = readFileSync(new URL('../../app-core/src/interfaces.rs', import.meta.url), 'utf8');
  assert.match(core, /LOOPBACK_ONLY: &str = "SCREEN_SHARE_DIRECT_LOOPBACK"/, 'the variable the App reads');
});
