import { readFile } from 'node:fs/promises';
import path from 'node:path';

export function localBase(value) {
  if (typeof value !== 'string') throw new Error('Invalid discovery address');
  const url = new URL(value);
  if (url.protocol !== 'http:' || !['127.0.0.1', 'localhost'].includes(url.hostname)
      || url.username || url.password || url.pathname !== '/' || url.search || url.hash
      || !url.port || Number(url.port) < 1 || Number(url.port) > 65535) {
    throw new Error('Open-Delay must use a loopback HTTP address');
  }
  return url.origin;
}

function secondsSetting(value, fallback, min, label) {
  if (value !== undefined && typeof value !== 'number'
    && (typeof value !== 'string' || !/^\d+$/.test(value))) throw new Error(`Invalid ${label} value`);
  const seconds = value === undefined ? fallback : Number(value);
  if (!Number.isInteger(seconds) || seconds < min || seconds > 600) throw new Error(`${label} must be an integer from ${min} to 600`);
  return seconds;
}

export function normalizeSettings(settings = {}) {
  if (!settings || typeof settings !== 'object' || Array.isArray(settings)) throw new Error('Invalid action settings');
  const seconds = secondsSetting(settings.delay_seconds, 15, 0, 'delay');
  const dump = secondsSetting(settings.dump_seconds, 5, 1, 'dump');
  const route = typeof settings.route_id === 'string' ? settings.route_id.trim() : '';
  if (route && !/^[a-zA-Z0-9_-]{1,64}$/.test(route)) throw new Error('Invalid route identity');
  return { delay_seconds: seconds, dump_seconds: dump, route_id: route };
}

export function commandFor(action, settings, id) {
  const normalized = normalizeSettings(settings);
  const selected = normalized.route_id ? { route_ids: [normalized.route_id] } : {};
  if (action === 'dev.opendelay.golive' || action === 'dev.opendelay.setdelay' && normalized.delay_seconds === 0) {
    return { id, action: 'go_live', ...selected };
  }
  if (action === 'dev.opendelay.setdelay') return { id, action: 'prepare_delay', delay_ms: normalized.delay_seconds * 1000, ...selected };
  if (action === 'dev.opendelay.toggle') return { id, action: 'toggle_delay', delay_ms: normalized.delay_seconds * 1000, ...selected };
  // K6: skip N seconds of the delayed output (rounded up to the next keyframe).
  if (action === 'dev.opendelay.dump') return { id, action: 'dump', seconds: normalized.dump_seconds, ...selected };
  // K6: live now, nothing delayed sent while the live keyframe is awaited.
  if (action === 'dev.opendelay.panic') return { id, action: 'panic', ...selected };
  return null;
}

const actionIds = new Set(['dev.opendelay.setdelay', 'dev.opendelay.golive', 'dev.opendelay.toggle', 'dev.opendelay.status', 'dev.opendelay.dump', 'dev.opendelay.panic']);
const eventIds = new Set(['willAppear', 'willDisappear', 'didReceiveSettings', 'keyDown']);
export function parseStreamDeckEvent(raw) {
  if (typeof raw !== 'string' || raw.length > 1024 * 1024) return null;
  let message;
  try { message = JSON.parse(raw); } catch { return null; }
  if (!message || typeof message !== 'object' || Array.isArray(message)
      || !eventIds.has(message.event) || typeof message.context !== 'string'
      || !message.context || message.context.length > 256) return null;
  if ((message.event === 'willAppear' || message.event === 'keyDown') && !actionIds.has(message.action)) return null;
  return message;
}

export function validStatus(status) {
  const delay = value => Number.isSafeInteger(value) && value >= 0;
  return !!status && typeof status === 'object' && typeof status.is_connected === 'boolean'
    && delay(status.sequence)
    && typeof status.effective_mode === 'string' && delay(status.effective_delay_ms)
    && typeof status.transition_in_progress === 'boolean' && Array.isArray(status.routes)
    && status.routes.length <= 32
    && status.routes.every(route => route && typeof route.id === 'string'
      && typeof route.include_in_group === 'boolean'
      && typeof route.is_connected === 'boolean' && typeof route.transport_state === 'string'
      && typeof route.effective_mode === 'string' && delay(route.effective_delay_ms)
      && route.buffer && typeof route.buffer.degraded === 'boolean');
}

export class EngineChangedError extends Error {
  constructor() { super('Engine changed during request'); }
}

// TR2: a command reached an engine and was answered, but not by (or not provably by) the
// instance it targeted. Its effect is unknown: never shown as a failure, never retried.
export class CommandOutcomeUncertainError extends Error {
  constructor(result) { super('Command answered by another engine instance: outcome uncertain'); this.result = result; }
}

export class StatusCursor {
  constructor() { this.epoch = -1; this.sequence = -1; }
  accept(status, epoch) {
    if (!validStatus(status) || epoch < this.epoch) return false;
    if (epoch > this.epoch) { this.epoch = epoch; this.sequence = -1; }
    if (status.sequence < this.sequence) return false;
    this.sequence = status.sequence;
    return true;
  }
}

// Lowest fill percentage among building routes, capped at 99 while building; null when unknown.
function buildProgress(routes) {
  const values = routes.map(route => route.buffer).filter(buffer => Number.isSafeInteger(buffer.fill_ms)
    && Number.isSafeInteger(buffer.target_ms) && buffer.fill_ms >= 0 && buffer.target_ms > 0)
    .map(buffer => Math.min(99, Math.floor(buffer.fill_ms * 100 / buffer.target_ms)));
  return values.length ? Math.min(...values) : null;
}

export function buttonState(status, settings = {}) {
  // An unreadable status is an engine failure, never "delay off".
  if (!validStatus(status)) return { title: 'ERR', active: false };
  const { route_id: routeId } = normalizeSettings(settings);
  const selected = routeId ? status.routes.filter(route => route.id === routeId)
    : status.routes.filter(route => route.is_connected && route.include_in_group !== false);
  if (!selected.length || !selected.some(route => route.is_connected)) return { title: 'OFF', active: false };
  if (selected.some(route => route.transport_state === 'recovering' || route.recovery === 'retrying')) return { title: 'REC', active: false };
  if (selected.some(route => route.buffer.degraded || route.effective_mode === 'degraded')) return { title: 'DEG', active: false };
  const building = selected.filter(route => route.effective_mode === 'building_delay');
  if (building.length) {
    const percent = buildProgress(building);
    return { title: percent === null ? 'BUILD' : `${percent}%`, active: false };
  }
  if (selected.some(route => ['transitioning', 'preparing'].includes(route.effective_mode))) return { title: 'WAIT', active: false };
  const delay = Math.min(...selected.filter(route => route.is_connected).map(route => route.effective_delay_ms));
  return delay > 0 ? { title: `${Math.floor(delay / 1000)}s`, active: true } : { title: 'LIVE', active: false };
}

export class OpenDelayClient {
  constructor({ discoveryPath, fetchImpl = fetch, readFileImpl = readFile } = {}) {
    this.discoveryPath = discoveryPath ?? path.join(process.env.LOCALAPPDATA ?? '', 'Open-Delay', 'runtime.json');
    this.fetchImpl = fetchImpl;
    this.readFileImpl = readFileImpl;
    this.base = null;
    this.token = null;
    this.sessionPromise = null;
    this.epoch = 0;
    this.pid = null;
    this.instanceId = null;
    this.epochs = new WeakMap();
  }
  // TR4: the epoch a value was fetched in (the one whose session sent the request).
  epochOf(value) { return value && typeof value === 'object' ? this.epochs.get(value) : undefined; }
  // F2: forget everything tied to the current engine instance. The next request opens a new
  // session, and the epoch bump resets the status cursor and the capability cache.
  invalidate() {
    this.epoch += 1; this.token = null; this.sessionPromise = null; this.instanceId = null;
  }
  // A restart on the same address and PID is only visible through `instance_id` (F2).
  checkInstance(value, base, epoch) {
    const instance = value?.instance_id ?? value?.status?.instance_id;
    if (this.epoch !== epoch || this.base !== base) throw new EngineChangedError();
    if (typeof instance === 'string' && this.instanceId && instance !== this.instanceId) {
      this.invalidate();
      throw new EngineChangedError();
    }
    // TR4: an engine whose /session gives no identity is still bound to the first one it reports.
    if (typeof instance === 'string' && !this.instanceId) this.instanceId = instance;
  }
  async discover() {
    const text = await this.readFileImpl(this.discoveryPath, 'utf8');
    if (text.length > 4096) throw new Error('Invalid discovery file');
    const runtime = JSON.parse(text);
    if (runtime?.name !== 'Open-Delay' || !Number.isInteger(runtime.pid) || runtime.pid < 1) throw new Error('Invalid discovery file');
    const base = localBase(runtime.api_base);
    if (base !== this.base || runtime.pid !== this.pid) {
      this.invalidate(); this.base = base; this.pid = runtime.pid;
    }
    return base;
  }
  async session(base) {
    const epoch = this.epoch;
    if (this.token) return this.token;
    if (this.sessionPromise?.epoch === epoch && this.sessionPromise.base === base) return this.sessionPromise.promise;
    const promise = (async () => {
      const response = await this.fetchImpl(`${base}/api/v1/session`, { headers: { Origin: base }, signal: AbortSignal.timeout(1500), redirect: 'error' });
      if (!response.ok) throw new Error('Local session unavailable');
      const data = await response.json();
      if (typeof data?.token !== 'string' || data.token.length < 8 || data.token.length > 256) throw new Error('Invalid local session');
      if (this.base !== base || this.epoch !== epoch) throw new EngineChangedError();
      this.token = data.token;
      this.instanceId = typeof data.instance_id === 'string' ? data.instance_id : null;
      return data.token;
    })().finally(() => { if (this.sessionPromise?.promise === promise) this.sessionPromise = null; });
    this.sessionPromise = { base, epoch, promise };
    return promise;
  }
  // Sends one request; the instance may have changed before the answer: callers check it.
  // `expected.epoch` (AGY-m9): send nothing unless the session is still that one.
  async send(endpoint, body, expected) {
    const base = await this.discover();
    const epoch = this.epoch;
    if (expected && expected.epoch !== epoch) throw new EngineChangedError();
    const token = await this.session(base);
    // Instance changed before sending: nothing is sent.
    if (this.epoch !== epoch || this.base !== base) throw new EngineChangedError();
    const target = this.instanceId;
    const response = await this.fetchImpl(`${base}/api/v1/${endpoint}`, {
      method: body === undefined ? 'GET' : 'POST', redirect: 'error', signal: AbortSignal.timeout(2000),
      headers: { Origin: base, 'X-OpenDelay-Token': token, 'Content-Type': 'application/json' },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
    // A refused token belongs to a previous instance: never present it again.
    if (response.status === 401 && this.epoch === epoch && this.base === base) this.invalidate();
    if (!response.ok) throw new Error(`Local engine refused request (${response.status})`);
    const value = await response.json();
    return { value, base, epoch, target };
  }
  async request(endpoint, body) {
    const { value, base, epoch } = await this.send(endpoint, body);
    this.checkInstance(value, base, epoch);
    if (value && typeof value === 'object') this.epochs.set(value, epoch);
    return value;
  }
  async capabilities() {
    const value = await this.request('diagnostics');
    const capabilities = value?.capabilities;
    const result = capabilities && typeof capabilities === 'object' && !Array.isArray(capabilities) ? capabilities : {};
    this.epochs.set(result, this.epochOf(value));
    return result;
  }
  // Authenticated SSE subscription (`event: status`). Yields validated statuses, returns when the
  // engine closes the stream, throws on refusal, malformed data or idle timeout (missed keepalives).
  async *events({ signal, idleMs = 40000 } = {}) {
    const base = await this.discover();
    const epoch = this.epoch;
    const token = await this.session(base);
    if (this.epoch !== epoch || this.base !== base) throw new EngineChangedError();
    const controller = new AbortController();
    const abort = () => controller.abort(signal.reason);
    if (signal?.aborted) abort(); else signal?.addEventListener('abort', abort, { once: true });
    let timer;
    const arm = () => {
      clearTimeout(timer);
      timer = setTimeout(() => controller.abort(new Error('Event stream idle timeout')), idleMs);
      timer.unref?.();
    };
    try {
      arm();
      const response = await this.fetchImpl(`${base}/api/v1/events`, {
        method: 'GET', redirect: 'error', signal: controller.signal,
        headers: { Origin: base, 'X-OpenDelay-Token': token, Accept: 'text/event-stream' },
      });
      if (response.status === 401 && this.epoch === epoch && this.base === base) this.invalidate();
      if (!response.ok) throw new Error(`Local engine refused event stream (${response.status})`);
      if (!String(response.headers?.get?.('content-type') ?? '').includes('text/event-stream') || !response.body) {
        throw new Error('Event stream unavailable');
      }
      const decoder = new TextDecoder();
      let buffer = ''; let event = ''; let data = [];
      for await (const chunk of response.body) {
        arm();
        buffer += decoder.decode(chunk, { stream: true });
        if (buffer.length > 1024 * 1024) throw new Error('Event stream line too long');
        let newline;
        while ((newline = buffer.indexOf('\n')) >= 0) {
          const line = buffer.slice(0, newline).replace(/\r$/, '');
          buffer = buffer.slice(newline + 1);
          if (line === '') {
            if (data.length && (event || 'message') === 'status') {
              let value;
              try { value = JSON.parse(data.join('\n')); } catch { throw new Error('Invalid event payload'); }
              if (!validStatus(value)) throw new Error('Invalid local status');
              this.checkInstance(value, base, epoch);
              this.epochs.set(value, epoch);
              yield value;
            }
            event = ''; data = [];
          } else if (!line.startsWith(':')) {
            const colon = line.indexOf(':');
            const field = colon < 0 ? line : line.slice(0, colon);
            const content = colon < 0 ? '' : line.slice(colon + 1).replace(/^ /, '');
            if (field === 'event') event = content;
            else if (field === 'data') data.push(content);
          }
        }
      }
      // The engine closes the stream when it stops: the next contact may be a restarted
      // instance on the same address, so do not offer it this session's token.
      if (this.epoch === epoch && this.base === base) this.invalidate();
    } finally {
      clearTimeout(timer);
      signal?.removeEventListener('abort', abort);
      controller.abort();
    }
  }
  async status() {
    const value = await this.request('status');
    if (!validStatus(value)) throw new Error('Invalid local status');
    return value;
  }
  async command(body, expected) {
    // Never automatically repeat a toggle after an ambiguous transport failure.
    // The same caller-supplied id can be reused explicitly for a deduplicated retry.
    const { value: result, base, epoch, target } = await this.send('commands', body, expected);
    if (!result || typeof result.success !== 'boolean' || !validStatus(result.status)) throw new Error('Invalid command response');
    try {
      this.checkInstance(result, base, epoch);
    } catch (error) {
      if (!(error instanceof EngineChangedError)) throw error;
      // TR2: the session moved on during the call (e.g. the event stream closed), but the engine
      // answered. If the answer comes from the instance the request targeted, it is the result.
      const answered = result.status.instance_id ?? result.instance_id;
      if (target && answered === target) return { ...result, stale: true };
      throw new CommandOutcomeUncertainError(result);
    }
    this.epochs.set(result.status, epoch);
    return result;
  }
}
