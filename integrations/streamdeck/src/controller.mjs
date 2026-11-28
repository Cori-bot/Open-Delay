import { randomUUID } from 'node:crypto';
import { keySvg, dataUrl } from './keys.mjs';
import { buttonState, commandFor, parseStreamDeckEvent, StatusCursor, EngineChangedError, CommandOutcomeUncertainError } from './client.mjs';

// Actions that need an engine capability (K6): absent capability → N/A, nothing sent.
const GATED = { 'dev.opendelay.dump': 'dump', 'dev.opendelay.panic': 'panic' };
const ERR = { title: 'ERR', active: false };
const UNSUPPORTED = { title: 'N/A', active: false };
const PENDING = { title: '...', active: false };
const UNCERTAIN = { title: '?', active: false };
const defaultSleep = ms => new Promise(resolve => setTimeout(resolve, ms).unref());
const describe = error => error?.message ?? String(error);

// Stream Deck key logic, independent of the WebSocket and the process so it can be tested.
// Status comes from the SSE subscription; polling is only a fallback while SSE is unavailable.
export function createPlugin({
  client, send, log = console, exit = code => process.exit(code), uuid = randomUUID, language = 'en',
  sleep = defaultSleep, now = Date.now, pollMs = 500, idleMs = 1500, backoffMs = 500, maxBackoffMs = 10000,
}) {
  const contexts = new Map();
  const cursor = new StatusCursor();
  let lastStatus = null;
  let statusEpoch = -1;
  let failing = false;
  let stopped = false;
  let feedAbort = null;
  let supported = {};
  let capabilitiesEpoch = -1;
  let lastFeedError = '';
  let capabilitiesRead = null;
  const epochOf = value => client.epochOf?.(value) ?? client.epoch;

  const alert = context => send({ event: 'showAlert', context });
  // Localized key faces (the manifest images are the English fallback).
  function paint(context, action) {
    for (const state of [0, 1]) {
      try { send({ event: 'setImage', context, payload: { image: dataUrl(keySvg(action, { active: state === 1, language })), target: 0, state } }); }
      catch { return; }
    }
  }
  function render(context, state) {
    const entry = contexts.get(context);
    if (!entry || entry.title === state.title && entry.active === state.active) return;
    entry.title = state.title; entry.active = state.active;
    send({ event: 'setTitle', context, payload: { title: state.title, target: 0 } });
    send({ event: 'setState', context, payload: { state: state.active ? 1 : 0 } });
  }
  function stateFor(context, entry) {
    if (failing) return ERR;
    // A status from a previous engine instance is never shown as current (F2).
    if (!lastStatus || statusEpoch !== client.epoch) return PENDING;
    const capability = GATED[entry.action];
    // TR1: capabilities of a previous instance are not shown as current; until this instance's
    // are read, the key is pending, not unsupported (AGY-m9).
    if (capability && capabilitiesEpoch !== client.epoch) return PENDING;
    if (capability && supported[capability] !== true) return UNSUPPORTED;
    return display(context, entry, lastStatus);
  }
  function display(context, entry, status) {
    try {
      const state = buttonState(status, entry.settings);
      entry.renderError = '';
      return state;
    } catch (error) {
      if (entry.renderError !== describe(error)) {
        entry.renderError = describe(error);
        log.error(`Open-Delay: cannot render key ${context}:`, error);
      }
      return ERR;
    }
  }
  function renderAll() { for (const [context, entry] of contexts) render(context, stateFor(context, entry)); }
  function healthy() { failing = false; }
  // TR4: a status is filed under the epoch it was fetched in, not the current one.
  function accept(status, epoch = epochOf(status)) {
    if (!cursor.accept(status, epoch)) return false;
    lastStatus = status; statusEpoch = epoch;
    const capabilities = status.capabilities;
    if (capabilities && typeof capabilities === 'object' && !Array.isArray(capabilities)) {
      supported = capabilities; capabilitiesEpoch = epoch;
    }
    return true;
  }
  function failure(error) {
    if (error instanceof EngineChangedError) return;
    if (!failing) {
      failing = true;
      log.error('Open-Delay: engine unavailable:', error);
      for (const context of contexts.keys()) alert(context);
    }
    renderAll();
  }
  // TR1: the capability epoch only moves after a successful read. A failed read leaves this
  // instance's capabilities unknown, i.e. unsupported, and the next key press or status retries.
  // Resolves to the capability map, or null when it could not be read.
  // AGY-I20: a read in flight is only shared within the epoch it started in; a read started on a
  // previous instance is never the answer for the current one.
  function checkCapabilities(force = false) {
    if (!force && capabilitiesEpoch === client.epoch) return Promise.resolve(supported);
    if (capabilitiesRead?.epoch === client.epoch) return capabilitiesRead.promise;
    const read = { epoch: client.epoch };
    read.promise = (async () => {
      try {
        const capabilities = await client.capabilities();
        const epoch = epochOf(capabilities);
        if (epoch !== client.epoch) return null; // read from an instance that is gone
        supported = capabilities; capabilitiesEpoch = epoch;
        return supported;
      } catch (error) {
        if (capabilitiesEpoch !== client.epoch) supported = {};
        if (!(error instanceof EngineChangedError)) log.error('Open-Delay: cannot read engine capabilities:', error);
        return null;
      } finally { if (capabilitiesRead === read) capabilitiesRead = null; }
    })();
    capabilitiesRead = read;
    return read.promise;
  }
  async function refreshCapabilitiesIfNeeded() {
    if (capabilitiesEpoch === client.epoch || ![...contexts.values()].some(entry => GATED[entry.action])) return;
    await checkCapabilities();
    renderAll();
  }
  async function received(status) {
    // TR4: only a status actually taken as current clears the failure state.
    if (accept(status)) healthy();
    renderAll();
    await refreshCapabilitiesIfNeeded();
  }
  // Propagates transport errors: callers decide how a failure is shown.
  async function refresh() {
    const status = await client.status();
    await received(status);
  }
  async function keyDown(message) {
    const entry = contexts.get(message.context);
    if (!entry || entry.busy) return;
    entry.busy = true;
    try {
      const capability = GATED[entry.action];
      let checked;
      if (capability) {
        // AGY-m9: notice an engine that replaced the discovered one before checking, and send
        // only to the instance whose capabilities were checked (nothing is sent otherwise).
        await client.discover?.();
        if (supported[capability] !== true || capabilitiesEpoch !== client.epoch) {
          const capabilities = await checkCapabilities(true);
          if (capabilities?.[capability] !== true) {
            render(message.context, UNSUPPORTED);
            if (!capabilities) alert(message.context); // unknown, not known-absent
            return;
          }
        }
        checked = { epoch: capabilitiesEpoch };
      }
      const command = commandFor(entry.action, entry.settings, uuid());
      if (command) {
        const result = await client.command(command, checked);
        // TR2: answered by the targeted instance after the session moved on: show the result on
        // this key without filing a previous session's status as current.
        if (result.stale) render(message.context, display(message.context, entry, result.status));
        else await received(result.status);
        if (!result.success) alert(message.context);
      } else await refresh();
    } catch (error) {
      if (error instanceof CommandOutcomeUncertainError) {
        log.warn(`Open-Delay: ${entry.action} outcome uncertain (engine instance changed); not retried`);
        render(message.context, UNCERTAIN);
        alert(message.context);
        return;
      }
      log.error(`Open-Delay: ${entry.action} failed:`, error);
      render(message.context, ERR);
      alert(message.context);
    } finally { entry.busy = false; }
  }
  function handleMessage(raw) {
    const message = parseStreamDeckEvent(raw);
    if (!message) return;
    if (message.event === 'willAppear') {
      const entry = { settings: message.payload?.settings ?? {}, action: message.action, busy: false };
      contexts.set(message.context, entry);
      paint(message.context, message.action);
      render(message.context, stateFor(message.context, entry));
      if (GATED[message.action] && lastStatus) void refreshCapabilitiesIfNeeded();
    } else if (message.event === 'willDisappear') contexts.delete(message.context);
    else if (message.event === 'didReceiveSettings') {
      const entry = contexts.get(message.context);
      if (entry) {
        entry.settings = message.payload?.settings ?? {}; entry.title = undefined;
        render(message.context, stateFor(message.context, entry));
      }
    } else if (message.event === 'keyDown') void keyDown(message);
  }
  function feedError(text) {
    if (text !== lastFeedError) log.warn(`Open-Delay: ${text}; polling until the event stream reconnects`);
    lastFeedError = text;
  }
  async function run() {
    let backoff = backoffMs;
    while (!stopped) {
      if (!contexts.size) { await sleep(idleMs); continue; }
      const abort = new AbortController();
      feedAbort = abort;
      let streamed = false;
      try {
        for await (const status of client.events({ signal: abort.signal })) {
          if (stopped) break;
          streamed = true; backoff = backoffMs; lastFeedError = '';
          await received(status);
        }
        if (!stopped) feedError('event stream closed');
      } catch (error) {
        if (stopped) break;
        if (!(error instanceof EngineChangedError)) feedError(`event stream unavailable (${describe(error)})`);
      } finally { if (feedAbort === abort) feedAbort = null; }
      if (stopped) break;
      const until = now() + backoff;
      do {
        try { await refresh(); } catch (error) { failure(error); }
        if (stopped) break;
        await sleep(contexts.size ? pollMs : idleMs);
      } while (!stopped && now() < until);
      if (!streamed) backoff = Math.min(backoff * 2, maxBackoffMs);
    }
  }
  function stop() { stopped = true; feedAbort?.abort(); }
  // The Stream Deck software relaunches a plugin that exits; a plugin left running without
  // its socket would keep stale titles forever.
  function socketLost(kind, detail) {
    if (stopped) return;
    log.error(`Open-Delay: Stream Deck connection ${kind}:`, detail);
    for (const context of contexts.keys()) render(context, ERR);
    stop();
    exit(1);
  }
  return { handleMessage, keyDown, refresh, run, stop, socketLost, contexts };
}
