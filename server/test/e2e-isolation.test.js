// The Windows e2e scripts (app/tests/*-e2e.mjs) run the real App on the Broadcaster's own PC. Each
// gives it folders of the run's for config.json, the Clips and what a release build unpacks, so a run
// never writes the Broadcaster's own: a run without SCREEN_SHARE_CONFIG once left its test settings
// in %APPDATA%\screen-share\config.json (2026-12-20).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';

const TESTS = new URL('../../app/tests/', import.meta.url);
const OWN = ['SCREEN_SHARE_CONFIG', 'SCREEN_SHARE_CLIPS', 'SCREEN_SHARE_LOCAL'];

test('every Windows e2e script gives the App its own config, Clips and local folders', () => {
  // The ones that start the App: ffmpeg-control-e2e.mjs runs ffmpeg.exe alone, which keeps no settings.
  const scripts = readdirSync(TESTS).filter((name) => name.endsWith('-e2e.mjs')).map((name) => [name, readFileSync(new URL(name, TESTS), 'utf8')]).filter(([, source]) => source.includes('live6ix-open.exe'));
  assert.ok(scripts.length >= 3, scripts.map(([name]) => name).join(' '));
  for (const [name, source] of scripts) {
    const envs = source.split('\n').filter((line) => /^\s*env: \{ \.\.\.process\.env\b/.test(line));
    assert.ok(envs.length >= 1, `${name} starts the App with no env of its own`);
    for (const env of envs) {
      for (const key of OWN) assert.match(env, new RegExp(`\\b${key}: `), `${name} leaves ${key} to the Broadcaster's own`);
    }
  }
});
