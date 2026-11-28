// K6: Dump and Panic against the real engine binary (isolated data, loopback ports, no media).
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { OpenDelayClient } from '../src/client.mjs';
import { createPlugin } from '../src/controller.mjs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const binary = path.join(root, 'target/debug/open-delay-service.exe');
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
// AGY Mineur 11: the default history (2 GiB) would be preallocated on the system drive.
const HISTORY_BYTES = 64 * 1024 * 1024;
async function dataBytes(directory) {
  let total = 0;
  for (const entry of await readdir(directory, { recursive: true, withFileTypes: true })) {
    if (entry.isFile()) total += (await stat(path.join(entry.parentPath, entry.name))).size;
  }
  return total;
}

test('K6: Dump and Panic keys use the capabilities and command replies of the real engine', { skip: !existsSync(binary) && 'build open-delay-service first' }, async () => {
  const dataDir = await mkdtemp(path.join(tmpdir(), 'od-streamdeck-'));
  await writeFile(path.join(dataDir, 'config.json'), JSON.stringify({ preferences: { disk_bytes: HISTORY_BYTES, cache_bytes: 8 * 1024 * 1024 } }));
  const service = spawn(binary, ['--data-dir', dataDir, '--api-port', '0', '--rtmp-port', '0'], { windowsHide: true, stdio: 'ignore' });
  try {
    const discoveryPath = path.join(dataDir, 'runtime.json');
    for (let i = 0; i < 100 && !existsSync(discoveryPath); i++) await sleep(100);
    for (let i = 0; i < 50; i++) { try { JSON.parse(await readFile(discoveryPath, 'utf8')); break; } catch { await sleep(100); } }
    const client = new OpenDelayClient({ discoveryPath });
    const capabilities = await client.capabilities();
    assert.equal(capabilities.dump, true);
    assert.equal(capabilities.panic, true);
    assert((await dataBytes(dataDir)) <= 2 * HISTORY_BYTES, 'engine data must stay within the reduced history');
    const sent = []; const commands = [];
    const command = client.command.bind(client);
    client.command = async body => { commands.push(body); const result = await command(body); commands.push(result); return result; };
    let next = 0;
    const plugin = createPlugin({ client, send: value => sent.push(value), log: { error: () => {}, warn: () => {} }, exit: () => {}, uuid: () => `sd-${++next}` });
    plugin.handleMessage(JSON.stringify({ event:'willAppear', context:'dump', action:'dev.opendelay.dump', payload:{ settings:{ dump_seconds:10 } } }));
    plugin.handleMessage(JSON.stringify({ event:'willAppear', context:'panic', action:'dev.opendelay.panic', payload:{ settings:{} } }));
    await plugin.keyDown({ context:'dump' });
    await plugin.keyDown({ context:'panic' });
    assert.deepEqual(commands[0], { id:'sd-1', action:'dump', seconds:10 });
    assert.deepEqual(commands[2], { id:'sd-2', action:'panic' });
    // Nothing is streaming: the engine refuses both explicitly; the keys alert instead of claiming success.
    for (const reply of [commands[1], commands[3]]) {
      assert.equal(reply.success, false);
      assert.equal(reply.reason, 'stream_disconnected');
    }
    assert.equal(sent.filter(m => m.event === 'showAlert').map(m => m.context).join(','), 'dump,panic');
    assert(!sent.some(m => m.event === 'setTitle' && m.payload.title === 'N/A'), 'keys must not be shown unsupported');
  } finally {
    service.kill();
    await new Promise(resolve => service.once('exit', resolve));
    // Windows may hold the history ring briefly after exit: retry, then fail visibly.
    await rm(dataDir, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
  }
});
