import test from 'node:test';
import assert from 'node:assert/strict';
import { createPlugin } from '../src/controller.mjs';
import { OpenDelayClient, EngineChangedError } from '../src/client.mjs';

// F2: the engine restarts inside the same desktop process on a fixed port, so the discovery file
// keeps the same address and PID. Only the instance identity (and the token) change.
const BASE = 'http://127.0.0.1:54123';
const tick = () => new Promise(resolve => setImmediate(resolve));
const settle = async (n = 60) => { for (let i = 0; i < n; i++) await tick(); };
const route = (extra = {}) => ({ id:'custom',is_connected:true,include_in_group:true,transport_state:'connected',effective_mode:'live',effective_delay_ms:0,buffer:{degraded:false},...extra });
const status = (instance, sequence, routes) => ({ instance_id:instance,sequence,is_connected:routes.some(r => r.is_connected),effective_mode:'live',effective_delay_ms:0,transition_in_progress:false,routes });

function engine(name, { sequence, routes, dump, sse }) {
  return { name, token:`token-${name}-secret`, instance:`instance-${name}`, sequence, routes, dump, sse };
}
const json = (code, value) => ({ ok:code < 300, status:code, json:async () => value, headers:{ get:() => 'application/json' } });

// One address, whichever engine is current answers. `calls` records which engine saw which token.
function host(first) {
  const state = { current:first, calls:[] };
  state.fetchImpl = async (url, options = {}) => {
    const engine = state.current; const path = new URL(url).pathname;
    const token = options.headers?.['X-OpenDelay-Token'];
    state.calls.push({ engine:engine.name, path, token });
    if (path === '/api/v1/health') return json(200, { name:'Open-Delay', instance_id:engine.instance });
    if (path === '/api/v1/session') return json(200, { token:engine.token, instance_id:engine.instance });
    if (token !== engine.token) return json(401, { success:false, message:'Unauthorized' });
    const snapshot = status(engine.instance, engine.sequence, engine.routes);
    if (path === '/api/v1/status') return json(200, snapshot);
    if (path === '/api/v1/diagnostics') {
      if (engine.diagnostics) return engine.diagnostics();
      return json(200, { status:snapshot, capabilities:{ dump:engine.dump, ...(engine.panic ? { panic:true } : {}) } });
    }
    if (path === '/api/v1/commands') return engine.command(JSON.parse(options.body), snapshot);
    if (path === '/api/v1/events') {
      if (!engine.sse) return json(404, {});
      const signal = options.signal;
      const body = (async function* () {
        yield new TextEncoder().encode(`event: status\ndata: ${JSON.stringify(snapshot)}\n\n`);
        if (engine.sse === 'restart') { state.current = engine.next; return; } // engine shut down
        if (engine.sse === 'until-command') { await engine.streamClosed; return; } // SSE drops, engine stays
        await new Promise((resolve, reject) => {
          if (signal.aborted) reject(signal.reason);
          signal.addEventListener('abort', () => reject(signal.reason), { once:true });
        });
      })();
      return { ok:true, status:200, headers:{ get:() => 'text/event-stream' }, body };
    }
    throw new Error(`unexpected ${path}`);
  };
  return state;
}

function plugin(fetchImpl) {
  const client = new OpenDelayClient({ fetchImpl, readFileImpl:async () => JSON.stringify({ name:'Open-Delay', api_base:BASE, pid:42 }) });
  const sent = [];
  const instance = createPlugin({ client, send:value => sent.push(value), log:{ error:() => {}, warn:() => {} },
    exit:() => {}, uuid:() => 'cmd-1', sleep:() => tick(), now:(() => { let t = 0; return () => (t += 100); })() });
  const appear = (context, action = 'dev.opendelay.status') =>
    instance.handleMessage(JSON.stringify({ event:'willAppear', context, action, payload:{ settings:{} } }));
  const titles = context => sent.filter(m => m.event === 'setTitle' && m.context === context).map(m => m.payload.title);
  return { client, plugin:instance, appear, titles, sent };
}

test('F2: restart on the same port and PID refreshes titles and capabilities from the new instance', async () => {
  const fresh = engine('b', { sequence:1, routes:[route({ is_connected:false })], dump:true, sse:'hold' });
  const old = engine('a', { sequence:50, routes:[route({ effective_mode:'delayed', effective_delay_ms:15000 })], dump:false, sse:'restart' });
  old.next = fresh;
  const net = host(old);
  const h = plugin(net.fetchImpl);
  h.appear('key'); h.appear('dump', 'dev.opendelay.dump');
  const run = h.plugin.run(); await settle(); h.plugin.stop(); await run;
  assert(h.titles('key').includes('15s'), 'old instance was displayed first');
  assert.equal(h.titles('key').at(-1), 'OFF', 'fresh status despite a lower sequence');
  assert.equal(h.titles('dump').at(-1), 'OFF', 'capabilities re-read: Dump is no longer N/A');
  assert(net.calls.some(call => call.engine === 'b' && call.path === '/api/v1/diagnostics'));
  assert(net.calls.filter(call => call.engine === 'b').every(call => call.token !== old.token), 'old token never sent to the new instance');
  assert.equal(h.client.instanceId, fresh.instance);
});

test('F2: without the event stream, a 401 drops the old session once and the new instance is shown', async () => {
  const old = engine('a', { sequence:50, routes:[route({ effective_mode:'delayed', effective_delay_ms:15000 })], dump:false });
  const fresh = engine('b', { sequence:1, routes:[route({ is_connected:false })], dump:false });
  const net = host(old);
  const h = plugin(net.fetchImpl);
  h.appear('key');
  await h.plugin.refresh();
  assert.equal(h.titles('key').at(-1), '15s');
  net.current = fresh;
  await assert.rejects(h.plugin.refresh(), /401/);
  await h.plugin.refresh();
  assert.equal(h.titles('key').at(-1), 'OFF');
  assert.equal(net.calls.filter(call => call.engine === 'b' && call.token === old.token).length, 1, 'old token not reused after the refusal');
});

test('F2: a status from another instance invalidates the session instead of being displayed', async () => {
  const old = engine('a', { sequence:5, routes:[route()], dump:false });
  const net = host(old);
  const client = new OpenDelayClient({ fetchImpl:net.fetchImpl, readFileImpl:async () => JSON.stringify({ name:'Open-Delay', api_base:BASE, pid:42 }) });
  await client.status();
  const epoch = client.epoch;
  old.instance = 'instance-other'; // same token accepted, different identity: never trust it
  await assert.rejects(client.status(), EngineChangedError);
  assert.equal(client.token, null);
  assert(client.epoch > epoch);
});

test('TR1: capabilities that cannot be re-read after a restart are unsupported: Panic sends nothing, N/A + alert, retried later', async () => {
  const old = engine('a', { sequence:5, routes:[route()], dump:true });
  old.panic = true;
  const fresh = engine('b', { sequence:1, routes:[route()], dump:true });
  fresh.panic = true;
  fresh.diagnostics = () => json(500, { success:false });
  const commands = [];
  for (const e of [old, fresh]) e.command = (body, snapshot) => { commands.push({ engine:e.name, body }); return json(200, { success:true, status:snapshot }); };
  const net = host(old);
  const h = plugin(net.fetchImpl);
  h.appear('panic', 'dev.opendelay.panic');
  await h.plugin.refresh();
  assert.equal(h.titles('panic').at(-1), 'LIVE', 'v1 engine advertises panic');
  net.current = fresh;
  await assert.rejects(h.plugin.refresh(), /401/);
  await h.plugin.refresh(); // new instance: capabilities read fails (500)
  await h.plugin.keyDown({ context:'panic' });
  assert.deepEqual(commands, [], 'stale capabilities of the previous instance are never used');
  assert.equal(h.titles('panic').at(-1), 'N/A');
  assert(h.sent.some(m => m.event === 'showAlert' && m.context === 'panic'), 'unreadable capabilities are signalled');
  fresh.diagnostics = null; // engine answers again: the next press retries
  await h.plugin.keyDown({ context:'panic' });
  assert.deepEqual(commands.map(c => [c.engine, c.body.action]), [['b', 'panic']]);
});

test('TR2: a toggle answered by the targeted instance is shown even if the event stream closes meanwhile', async () => {
  const only = engine('a', { sequence:5, routes:[route()], dump:false, sse:'until-command' });
  let closeStream;
  only.streamClosed = new Promise(resolve => { closeStream = resolve; });
  only.command = async (body, snapshot) => {
    closeStream(); await settle(); // SSE ends while the POST is in flight: the client epoch moves on
    only.sequence += 1; only.routes = [route({ effective_mode:'delayed', effective_delay_ms:15000 })];
    return json(200, { success:true, status:status(only.instance, only.sequence, only.routes) });
  };
  const net = host(only);
  const h = plugin(net.fetchImpl);
  h.appear('toggle', 'dev.opendelay.toggle');
  const run = h.plugin.run();
  try {
    await settle(20);
    const epoch = h.client.epoch;
    await h.plugin.keyDown({ context:'toggle' });
    assert(h.client.epoch > epoch, 'the stream closure invalidated the session during the command');
    assert.equal(h.titles('toggle').at(-1), '15s', 'title reflects the command result');
  } finally { h.plugin.stop(); await run; }
  assert(!h.titles('toggle').includes('ERR'));
  assert.equal(h.sent.filter(m => m.event === 'showAlert').length, 0);
  assert.equal(net.calls.filter(c => c.path === '/api/v1/commands').length, 1, 'never repeated');
});

test('TR2: a command answered by another instance is shown as uncertain, never ERR, never repeated', async () => {
  const old = engine('a', { sequence:5, routes:[route()], dump:false });
  old.command = async (body, snapshot) => {
    old.instance = 'instance-other'; // the answer comes from an instance the request did not target
    return json(200, { success:true, status:status(old.instance, 6, old.routes) });
  };
  const net = host(old);
  const h = plugin(net.fetchImpl);
  h.appear('toggle', 'dev.opendelay.toggle');
  await h.plugin.refresh();
  await h.plugin.keyDown({ context:'toggle' });
  assert.equal(h.titles('toggle').at(-1), '?');
  assert(!h.titles('toggle').includes('ERR'));
  assert.equal(net.calls.filter(c => c.path === '/api/v1/commands').length, 1);
  assert.equal(h.client.token, null, 'session of the other instance dropped');
});

test('TR4: without instance_id from /session, the first status binds the session to its instance', async () => {
  const old = engine('a', { sequence:5, routes:[route()], dump:false });
  const net = host(old);
  const fetchImpl = async (url, options) => {
    const response = await net.fetchImpl(url, options);
    if (new URL(url).pathname !== '/api/v1/session') return response;
    const { token } = await response.json();
    return json(200, { token });
  };
  const client = new OpenDelayClient({ fetchImpl, readFileImpl:async () => JSON.stringify({ name:'Open-Delay', api_base:BASE, pid:42 }) });
  await client.status();
  assert.equal(client.instanceId, old.instance);
  old.instance = 'instance-other';
  await assert.rejects(client.status(), EngineChangedError);
  assert.equal(client.token, null);
});

test('AGY-I20: a capability read still in flight on the previous instance is not reused for a press on the new one', async () => {
  const old = engine('a', { sequence:5, routes:[route()], dump:true });
  let releaseOld;
  old.diagnostics = () => new Promise(resolve => { releaseOld = () => resolve(json(200, { capabilities:{ dump:true, panic:true } })); });
  const fresh = engine('b', { sequence:1, routes:[route()], dump:true });
  fresh.panic = true;
  const commands = [];
  for (const e of [old, fresh]) e.command = (body, snapshot) => { commands.push({ engine:e.name, body }); return json(200, { success:true, status:snapshot }); };
  const net = host(old);
  const h = plugin(net.fetchImpl);
  h.appear('panic', 'dev.opendelay.panic');
  const first = h.plugin.refresh(); // reads /diagnostics on A, which is slow
  await settle();
  assert.equal(typeof releaseOld, 'function', 'capability read on A in flight');
  net.current = fresh;
  await assert.rejects(h.client.status(), /401/); // the engine restarted: new epoch
  const press = h.plugin.keyDown({ context:'panic' });
  await settle();
  releaseOld();
  await press; await first;
  assert.deepEqual(commands.map(c => [c.engine, c.body.action]), [['b', 'panic']], 'Panic read B and was sent to B');
  assert(!h.titles('panic').includes('N/A'), 'never N/A on an instance that supports Panic');
});

test('AGY-m9: a gated key shows "..." (never N/A) until this instance\'s capabilities are read', async () => {
  const only = engine('a', { sequence:5, routes:[route()], dump:true });
  let release;
  only.diagnostics = () => new Promise(resolve => { release = () => resolve(json(200, { capabilities:{ dump:true } })); });
  const net = host(only);
  const h = plugin(net.fetchImpl);
  h.appear('dump', 'dev.opendelay.dump');
  const pending = h.plugin.refresh();
  await settle();
  assert.equal(h.titles('dump').at(-1), '...', 'unknown, not unsupported');
  release(); await pending;
  assert.equal(h.titles('dump').at(-1), 'LIVE');
  assert(!h.titles('dump').includes('N/A'), 'no N/A flash before the first read');
});

test('AGY-m9: a press never sends a gated command to an instance whose capabilities were not checked (discovery changed)', async () => {
  const old = engine('a', { sequence:5, routes:[route()], dump:true });
  old.panic = true;
  const fresh = engine('b', { sequence:1, routes:[route()], dump:true }); // no panic
  const commands = [];
  for (const e of [old, fresh]) e.command = (body, snapshot) => { commands.push({ engine:e.name, body }); return json(200, { success:true, status:snapshot }); };
  const net = host(old);
  let pid = 42;
  const client = new OpenDelayClient({ fetchImpl:net.fetchImpl, readFileImpl:async () => JSON.stringify({ name:'Open-Delay', api_base:BASE, pid }) });
  const sent = [];
  const instance = createPlugin({ client, send:value => sent.push(value), log:{ error:() => {}, warn:() => {} }, exit:() => {}, uuid:() => 'cmd-1', sleep:() => tick() });
  instance.handleMessage(JSON.stringify({ event:'willAppear', context:'panic', action:'dev.opendelay.panic', payload:{ settings:{} } }));
  await instance.refresh();
  const titles = () => sent.filter(m => m.event === 'setTitle').map(m => m.payload.title);
  assert.equal(titles().at(-1), 'LIVE', 'A supports Panic');
  net.current = fresh; pid = 43; // another engine process took over the discovery file
  await instance.keyDown({ context:'panic' });
  assert.deepEqual(commands, [], 'Panic never sent to B, which does not support it');
  assert.equal(titles().at(-1), 'N/A');
});
