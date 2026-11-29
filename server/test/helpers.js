import { readFileSync } from 'node:fs';

// live6ix's helpers.js, cut to what the page tests use: its socket helpers served live-control's tests.
export const fixture = (n) => JSON.parse(readFileSync(new URL(`../../docs/protocol/${n}.json`, import.meta.url), 'utf8'));
