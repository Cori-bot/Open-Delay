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
    if (path === '/api/v1/diagnostics') return json(200, { status:snapshot, capabilities:{ dump:engine.dump } });
    if (path === '/api/v1/events') {
      if (!engine.sse) return json(404, {});
      const signal = options.signal;
      const body = (async function* () {
        yield new TextEncoder().encode(`event: status\ndata: ${JSON.stringify(snapshot)}\n\n`);
        if (engine.sse === 'restart') { state.current = engine.next; return; } // engine shut down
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
  return { client, plugin:instance, appear, titles };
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
