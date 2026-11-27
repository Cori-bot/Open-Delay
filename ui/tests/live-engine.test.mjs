// TR4: the isolated-engine helper of the live UI tests cleans up even when the engine cannot start.
import { existsSync } from 'node:fs';
import { mkdtemp, readdir, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, expect, test } from 'vitest';
import { startIsolatedEngine } from './live-engine.mjs';

let root;
afterEach(async () => { if (root) await rm(root, { recursive: true, force: true }); root = undefined; });

test('an engine that cannot be spawned is reported, not awaited, and its directory is removed', async () => {
  root = await mkdtemp(path.join(os.tmpdir(), 'live-engine-')); // no target/debug binary here
  const engine = await startIsolatedEngine(root, 'missing-');
  const started = Date.now();
  await engine.stop();
  expect(Date.now() - started).toBeLessThan(3000);
  expect(existsSync(engine.dataDir)).toBe(false);
  expect(await readdir(path.join(root, '.tmp'))).toEqual([]);
});
