// Isolated real engine for the live UI tests: its own data directory under the
// repository `.tmp/`, a minimal history ring, and a cleanup that always stops
// the engine and removes that directory (success, failure or interruption).
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';

// Never keeps the test process alive by itself.
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms).unref());

export async function startIsolatedEngine(root, prefix) {
  const tmpRoot = path.resolve(root, '.tmp');
  await mkdir(tmpRoot, { recursive: true });
  const dataDir = await mkdtemp(path.join(tmpRoot, prefix));
  const removeDataDir = async () => {
    const resolved = path.resolve(dataDir);
    if (path.dirname(resolved) !== tmpRoot || !path.basename(resolved).startsWith(prefix)) {
      throw new Error(`Refusing to remove ${resolved}: not a test directory under ${tmpRoot}`);
    }
    await rm(resolved, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  };
  let service;
  try {
    // The default 2 GiB ring is useless here: no test ingests media.
    await writeFile(path.join(dataDir, 'config.json'), JSON.stringify({
      preferences: { disk_bytes: 16 * 1024 * 1024, cache_bytes: 1024 * 1024 },
    }));
    service = spawn(path.join(root, 'target/debug/open-delay-service.exe'), [
      '--data-dir', dataDir, '--api-port', '0', '--rtmp-port', '0', '--ui-dir', path.join(root, 'ui/dist'),
    ], { cwd: root, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  } catch (error) {
    await removeDataDir().catch(() => undefined);
    throw error;
  }
  // A process that could not be spawned emits `error` and never `exit`.
  let spawnError = null;
  const exited = new Promise(resolve => {
    service.once('exit', resolve);
    service.once('error', error => { spawnError = error; resolve(); });
  });
  const running = () => !spawnError && service.exitCode === null && service.signalCode === null;
  let known = {};
  // The live test calls this once it holds a session, so an interruption can still stop gracefully.
  const remember = (origin, token) => { known = { origin, token }; };
  let cleaned;
  const onSignal = () => { stop(known).finally(() => process.exit(130)); };
  const stop = ({ origin, token } = {}) => cleaned ??= (async () => {
    for (const signal of ['SIGINT', 'SIGTERM']) process.off(signal, onSignal);
    let requested = false;
    if (origin && token && running()) {
      requested = await fetch(`${origin}/api/v1/shutdown`, {
        method: 'POST', signal: AbortSignal.timeout(5000),
        headers: { Origin: origin, 'X-OpenDelay-Token': token, 'Content-Type': 'application/json' },
        body: JSON.stringify({ force: true }),
      }).then(response => response.ok, () => false);
    }
    // A graceful stop removes the ring itself; a kill leaves it, the directory removal below does not.
    // Without an accepted shutdown request there is nothing to wait for: kill at once.
    if (requested && running()) await Promise.race([exited, sleep(10000)]);
    if (running()) {
      service.kill();
      await Promise.race([exited, sleep(10000)]);
    }
    await removeDataDir();
  })();
  for (const signal of ['SIGINT', 'SIGTERM']) process.once(signal, onSignal);
  return { service, dataDir, stop, remember };
}
