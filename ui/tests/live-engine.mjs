// Isolated real engine for the live UI tests: its own data directory under the
// repository `.tmp/`, a minimal history ring, and a cleanup that always stops
// the engine and removes that directory (success, failure or interruption).
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

export async function startIsolatedEngine(root, prefix) {
  const tmpRoot = path.resolve(root, '.tmp');
  await mkdir(tmpRoot, { recursive: true });
  const dataDir = await mkdtemp(path.join(tmpRoot, prefix));
  // The default 2 GiB ring is useless here: no test ingests media.
  await writeFile(path.join(dataDir, 'config.json'), JSON.stringify({
    preferences: { disk_bytes: 16 * 1024 * 1024, cache_bytes: 1024 * 1024 },
  }));
  const service = spawn(path.join(root, 'target/debug/open-delay-service.exe'), [
    '--data-dir', dataDir, '--api-port', '0', '--rtmp-port', '0', '--ui-dir', path.join(root, 'ui/dist'),
  ], { cwd: root, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  const exited = new Promise(resolve => service.once('exit', resolve));
  let cleaned;
  const stop = ({ origin, token } = {}) => cleaned ??= (async () => {
    if (origin && token && service.exitCode === null) {
      await fetch(`${origin}/api/v1/shutdown`, { method: 'POST', headers: { Origin: origin, 'X-OpenDelay-Token': token, 'Content-Type': 'application/json' }, body: JSON.stringify({ force: true }) }).catch(() => undefined);
    }
    // A graceful stop removes the ring itself; a kill leaves it, the directory removal below does not.
    if (service.exitCode === null && service.signalCode === null) await Promise.race([exited, sleep(10000)]);
    if (service.exitCode === null && service.signalCode === null) {
      service.kill();
      await Promise.race([exited, sleep(10000)]);
    }
    const resolved = path.resolve(dataDir);
    if (path.dirname(resolved) !== tmpRoot || !path.basename(resolved).startsWith(prefix)) {
      throw new Error(`Refusing to remove ${resolved}: not a test directory under ${tmpRoot}`);
    }
    await rm(resolved, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  })();
  for (const signal of ['SIGINT', 'SIGTERM']) {
    process.once(signal, () => { stop().finally(() => process.exit(130)); });
  }
  return { service, dataDir, stop };
}
