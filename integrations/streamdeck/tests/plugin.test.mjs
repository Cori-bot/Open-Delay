import test from 'node:test';
import assert from 'node:assert/strict';
import { createPlugin } from '../src/controller.mjs';

const route = { id:'custom',is_connected:true,include_in_group:true,transport_state:'connected',effective_mode:'live',effective_delay_ms:0,buffer:{degraded:false,fill_ms:0,target_ms:0} };
const status = (sequence, routes = [route], extra = {}) => ({ sequence,is_connected:true,effective_mode:'live',effective_delay_ms:0,transition_in_progress:false,routes,...extra });
const tick = () => new Promise(resolve => setImmediate(resolve));
const settle = async (n = 10) => { for (let i = 0; i < n; i++) await tick(); };

function harness(clientOverrides = {}) {
  const sent = []; const errors = []; const exits = [];
  const client = {
    epoch: 1,
    status: async () => status(1),
    command: async () => ({ success:true,status:status(2) }),
    capabilities: async () => ({}),
    events: async function* ({ signal }) { await new Promise(resolve => signal.addEventListener('abort', resolve)); },
    ...clientOverrides,
  };
  const log = { error: (...args) => errors.push(args), warn: () => {} };
  const plugin = createPlugin({ client, send: value => sent.push(value), log, exit: code => exits.push(code), uuid: () => 'cmd-1',
    sleep: () => tick(), now: (() => { let t = 0; return () => (t += 100); })() });
  const appear = (context, action = 'dev.opendelay.status', settings = {}) =>
    plugin.handleMessage(JSON.stringify({ event:'willAppear', context, action, payload:{ settings } }));
  const titles = context => sent.filter(m => m.event === 'setTitle' && m.context === context).map(m => m.payload.title);
  return { plugin, client, sent, errors, exits, appear, titles };
}

test('unreachable engine shows ERR (not OFF), alerts once and logs the cause', async () => {
  const h = harness({ status: async () => { throw new Error('connect ECONNREFUSED'); },
    events: async function* () { throw new Error('connect ECONNREFUSED'); } });
  h.appear('key');
  const run = h.plugin.run(); await settle(20); h.plugin.stop(); await run;
  assert.equal(h.titles('key').at(-1), 'ERR');
  assert(!h.titles('key').includes('OFF'));
  assert.equal(h.sent.filter(m => m.event === 'showAlert').length, 1);
  assert(h.errors.some(args => String(args.at(-1)?.message ?? args.at(-1)).includes('ECONNREFUSED')));
});

test('refresh propagates the transport error instead of converting it', async () => {
  const h = harness({ status: async () => { throw new Error('transport lost'); } });
  h.appear('key');
  await assert.rejects(h.plugin.refresh(), /transport lost/);
});

test('reachable engine with no connected route still shows OFF', async () => {
  const h = harness({ status: async () => status(1, [{ ...route, is_connected:false }]),
    events: async function* () { throw new Error('no sse'); } });
  h.appear('key');
  const run = h.plugin.run(); await settle(20); h.plugin.stop(); await run;
  assert.equal(h.titles('key').at(-1), 'OFF');
  assert.equal(h.sent.filter(m => m.event === 'showAlert').length, 0);
});

test('a key that cannot be rendered logs the error', async () => {
  const h = harness({ events: async function* () { yield status(1); } });
  h.appear('key', 'dev.opendelay.status', { route_id:'../bad' });
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert.equal(h.titles('key').at(-1), 'ERR');
  assert(h.errors.length >= 1);
});

test('an SSE status event updates titles without polling', async () => {
  let polls = 0;
  const h = harness({ status: async () => { polls++; return status(1); },
    events: async function* ({ signal }) {
      yield status(5, [{ ...route, effective_delay_ms:15000, effective_mode:'delayed' }]);
      await new Promise(resolve => signal.addEventListener('abort', resolve));
    } });
  h.appear('key');
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert.equal(h.titles('key').at(-1), '15s');
  assert.equal(polls, 0);
});

test('SSE unavailable falls back to polling, then reconnects', async () => {
  let attempts = 0; let polls = 0;
  const h = harness({ status: async () => { polls++; return status(1); },
    events: async function* () { attempts++; throw new Error('Local engine refused event stream (404)'); } });
  h.appear('key');
  const run = h.plugin.run(); await settle(40); h.plugin.stop(); await run;
  assert(polls >= 1, 'polling fallback used');
  assert(attempts >= 2, 'SSE retried');
  assert.equal(h.titles('key').at(-1), 'LIVE');
});

test('fill percentage is shown while the delay builds', async () => {
  const building = { ...route, effective_mode:'building_delay', buffer:{ degraded:false, fill_ms:4500, target_ms:15000 } };
  const h = harness({ events: async function* ({ signal }) {
    yield status(1, [building]);
    await new Promise(resolve => signal.addEventListener('abort', resolve));
  } });
  h.appear('key');
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert.equal(h.titles('key').at(-1), '30%');
});

test('Dump shows N/A and sends nothing without capability', async () => {
  let commands = 0;
  const h = harness({ command: async () => { commands++; return { success:true,status:status(2) }; },
    events: async function* () { yield status(1); } });
  h.appear('dump', 'dev.opendelay.dump', { dump_seconds:5 });
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert.equal(h.titles('dump').at(-1), 'N/A');
  await h.plugin.keyDown({ context:'dump' });
  assert.equal(commands, 0);
  assert.equal(h.sent.filter(m => m.event === 'showAlert').length, 0);
  assert.equal(h.titles('dump').at(-1), 'N/A');
});

test('Dump sends {action:"dump", seconds} once the API advertises the capability', async () => {
  const received = [];
  const h = harness({ capabilities: async () => ({ dump:true }),
    command: async body => { received.push(body); return { success:true,status:status(2) }; },
    events: async function* () { yield status(1); } });
  h.appear('dump', 'dev.opendelay.dump', { dump_seconds:7, route_id:'custom' });
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert.equal(h.titles('dump').at(-1), 'LIVE');
  await h.plugin.keyDown({ context:'dump' });
  assert.deepEqual(received, [{ id:'cmd-1', action:'dump', seconds:7, route_ids:['custom'] }]);
});

test('status-level capabilities enable Dump', async () => {
  const h = harness({ events: async function* () { yield status(1, [route], { capabilities:{ dump:true } }); } });
  h.appear('dump', 'dev.opendelay.dump');
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert.equal(h.titles('dump').at(-1), 'LIVE');
});

test('Panic is gated on capabilities.panic and sends {action:"panic"}', async () => {
  const received = [];
  const h = harness({ capabilities: async () => ({ dump:true }),
    command: async body => { received.push(body); return { success:true,status:status(2) }; },
    events: async function* () { yield status(1); } });
  h.appear('panic', 'dev.opendelay.panic', { route_id:'custom' });
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert.equal(h.titles('panic').at(-1), 'N/A');
  await h.plugin.keyDown({ context:'panic' });
  assert.deepEqual(received, []);
  h.client.capabilities = async () => ({ dump:true, panic:true });
  await h.plugin.keyDown({ context:'panic' });
  assert.deepEqual(received, [{ id:'cmd-1', action:'panic', route_ids:['custom'] }]);
});

test('Stream Deck socket loss logs the cause, marks keys ERR and exits non-zero', () => {
  const h = harness();
  h.appear('key');
  h.plugin.socketLost('closed', { code:1006, reason:'abnormal' });
  assert.deepEqual(h.exits, [1]);
  assert.equal(h.titles('key').at(-1), 'ERR');
  assert(h.errors.some(args => JSON.stringify(args).includes('1006')));
  h.plugin.socketLost('failed', 'again');
  assert.deepEqual(h.exits, [1], 'exit only once');
});

test('command transport failure shows ERR and alerts', async () => {
  const h = harness({ command: async () => { throw new Error('transport lost'); } });
  h.appear('live', 'dev.opendelay.golive');
  await h.plugin.keyDown({ context:'live' });
  assert.equal(h.titles('live').at(-1), 'ERR');
  assert.equal(h.sent.filter(m => m.event === 'showAlert').length, 1);
  assert(h.errors.length >= 1);
});

test('a status refused by the cursor does not clear the failure state', async () => {
  let next = () => status(5);
  const h = harness({ status: async () => next(), events: async function* () { throw new Error('no stream'); } });
  h.appear('key');
  await h.plugin.refresh();
  assert.equal(h.titles('key').at(-1), 'LIVE');
  next = () => { throw new Error('connect ECONNREFUSED'); };
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert.equal(h.titles('key').at(-1), 'ERR');
  next = () => status(3); // older than what is displayed: rejected
  await h.plugin.refresh();
  assert.equal(h.titles('key').at(-1), 'ERR');
});

test('a status is filed under the epoch it was fetched in', async () => {
  const fetched = new WeakMap();
  const h = harness({ epochOf: value => fetched.get(value) });
  h.client.status = async () => { const value = status(1); fetched.set(value, h.client.epoch); h.client.epoch += 1; return value; };
  h.appear('key');
  await h.plugin.refresh();
  assert.notEqual(h.titles('key').at(-1), 'LIVE', 'a status of the previous epoch is not shown as current');
});

test('a second Toggle press while a command is in flight sends nothing', async () => {
  const commands = [];
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const h = harness({ command: async command => { commands.push(command); await gate; return { success:true,status:status(2) }; } });
  h.appear('toggle', 'dev.opendelay.toggle');
  const first = h.plugin.keyDown({ context:'toggle' });
  await settle();
  const second = h.plugin.keyDown({ context:'toggle' });
  await second;
  assert.equal(commands.length, 1, 'the second press must be ignored while busy');
  release();
  await first;
  assert.equal(commands.length, 1);
  // Once the first command is done, the key accepts a new press.
  await h.plugin.keyDown({ context:'toggle' });
  assert.equal(commands.length, 2);
});
