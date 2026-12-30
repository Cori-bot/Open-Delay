import type { Command, Preferences, RouteConfig, ServerDiscovery, ServerProbe, Status } from './types';
import { invoke } from '@tauri-apps/api/core';
import { timeoutSignal } from './abort';
import { parseStatus, parseRoutes, parseRouteList, parsePreferences, parseCommandResult, parseSavedPreferences, parseDiagnostics, parseLan, parseServerDiscovery, parseServerProbe } from './validation';
import { parseOverlayControl } from './overlayControl';
import { parseMetrics, parseTwitchIngests } from './resources';
import type { OverlayState } from './overlayControl';
import type { OverlayConfig } from './overlay';
import { nativeProblems } from './engineLogic';
import type { Problem } from './engineLogic';
export class ApiError extends Error { constructor(message: string, public readonly status: number, public readonly reason?: string) { super(message); } }
export const apiErrorReasons: Record<string, { fr: string; en: string }> = {
  invalid_backup: { fr: 'sauvegarde invalide ou incompatible', en: 'invalid or incompatible backup' },
};
function apiErrorMessage(reason: string | undefined, message: unknown, status: number): string {
  if (reason && Object.hasOwn(apiErrorReasons, reason)) {
    const translated = apiErrorReasons[reason];
    return `${translated.fr} / ${translated.en}`;
  }
  return typeof message === 'string' ? message : `HTTP ${status}`;
}
let session: Promise<string> | undefined;
const base = '/api/v1';
let origin: Promise<string> | undefined;
export const isDesktop = () => '__TAURI_INTERNALS__' in window;
export function getApiBase(): Promise<string> {
  origin ??= (async () => {
    const service = isDesktop() ? await invoke<{ api_base: string; error?: string }>('service_info') : null;
    if (service?.error) throw new ApiError(service.error, 503);
    const candidate = service?.api_base || import.meta.env.VITE_OPEN_DELAY_API || location.origin;
    const parsed = new URL(candidate);
    if (parsed.protocol !== 'http:' || !['127.0.0.1', 'localhost', '[::1]'].includes(parsed.hostname) || parsed.username || parsed.password) throw new ApiError('The engine must use a local HTTP address.', 400);
    return parsed.origin;
  })().catch(error => { origin = undefined; throw error; });
  return origin;
}
export async function retryService(apiPort: number, rtmpPort: number) {
  if (!isDesktop()) throw new ApiError('Restart the engine with the desired ports.', 409);
  // A failed restart may already have stopped the old engine: forget its address and token either way.
  try { await invoke('retry_service', { apiPort, rtmpPort }); } finally { origin = undefined; session = undefined; }
}
export async function applyDesktopPreferences(): Promise<Problem[]> {
  if (!isDesktop()) return [];
  return nativeProblems(await invoke<unknown>('apply_desktop_preferences'));
}
export type AlertSoundKind = 'hotkey' | 'incident';
// Plays an alert preview sound through the Tauri shell (desktop mode only).
export async function testAlertSound(kind: AlertSoundKind): Promise<void> {
  if (!isDesktop()) throw new ApiError('Alert sound preview requires the desktop app.', 409);
  await invoke('test_alert_sound', { kind });
}
async function token(): Promise<string> {
  session ??= getApiBase().then(apiBase => reach(`${apiBase}${base}/session`, { cache: 'no-store', signal: timeoutSignal(10000) })).then(async response => {
    if (!response.ok) throw new ApiError('Session indisponible / session unavailable', response.status);
    const value: unknown = await response.json();
    if (!value || typeof value !== 'object' || !('token' in value) || typeof value.token !== 'string') throw new ApiError('Invalid session response', 502);
    return value.token;
  }).catch(error => { session = undefined; throw error; });
  return session;
}
/** a request that never reached the engine (restarted on another port or with a new token after a failed update) forgets the cached address and session, so the next call asks the shell again. */
async function reach(input: string, init: RequestInit): Promise<Response> {
  try { return await fetch(input, init); } catch (error) {
    if (error instanceof TypeError) { origin = undefined; session = undefined; }
    throw error;
  }
}
async function request<T>(path: string, parse: (value: unknown) => T, body?: unknown, signal?: AbortSignal, method?: string): Promise<T> {
  return (await exchange(path, parse, body, signal, method)).value;
}
/** One API call; `ifMatch` makes a write conditional and `etag` is the revision the engine returned. */
async function exchange<T>(path: string, parse: (value: unknown) => T, body?: unknown, signal?: AbortSignal, method?: string, ifMatch?: string | null): Promise<{ value: T; etag: string | null }> {
  const response = await reach(`${await getApiBase()}${base}${path}`, { method: method ?? (body === undefined ? 'GET' : 'POST'), cache: 'no-store', signal: timeoutSignal(10000, signal), headers: { 'Content-Type': 'application/json', 'X-OpenDelay-Token': await token(), ...(ifMatch ? { 'If-Match': ifMatch } : {}) }, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
  if (response.status === 401) session = undefined;
  let value: unknown;
  try {
    value = await response.json();
  } catch (cause) {
    if (!(cause instanceof SyntaxError)) throw cause;
    throw new ApiError('Invalid JSON response from the local engine', response.ok ? 502 : response.status);
  }
  if (!response.ok) {
    const error = value && typeof value === 'object' ? value as Record<string, unknown> : {};
    const reason = typeof error.reason === 'string' ? error.reason : undefined;
    throw new ApiError(apiErrorMessage(reason, error.message, response.status), response.status, reason);
  }
  try { return { value: parse(value), etag: response.headers.get('ETag') }; } catch (error) { throw new ApiError(error instanceof Error ? error.message : 'Invalid engine response', 502); }
}
export const api = {
  overlayControl: (signal?: AbortSignal) => request('/overlay-control', parseOverlayControl, undefined, signal),
  saveOverlay: (config: OverlayConfig) => request('/overlay-control', parseOverlayControl, config),
  testOverlay: (state: OverlayState | 'stop', delay_ms = 15000) => request('/overlay-test', parseOverlayControl, { state, delay_ms }),
  status: (signal?: AbortSignal) => request('/status', parseStatus, undefined, signal),
  routes: (signal?: AbortSignal) => request('/routes', parseRoutes, undefined, signal),
  routeList: (signal?: AbortSignal) => request('/routes', parseRouteList, undefined, signal),
  saveRoute: (route: RouteConfig) => request('/routes', parseRoutes, { ...route, mirrors: route.mirrors ?? [] }),
  removeRoute: (id: string) => request(`/routes/${encodeURIComponent(id)}`, parseRoutes, undefined, undefined, 'DELETE'),
  setMirrorKey: (routeId: string, mirrorId: string, key: string) => request(`/routes/${encodeURIComponent(routeId)}/mirrors/${encodeURIComponent(mirrorId)}/key`, value => value && typeof value === 'object' && (value as Record<string, unknown>).success === true ? { success: true } : (() => { throw new Error('Invalid mirror key response'); })(), { key }),
  deleteMirrorKey: (routeId: string, mirrorId: string) => request(`/routes/${encodeURIComponent(routeId)}/mirrors/${encodeURIComponent(mirrorId)}/key`, value => value && typeof value === 'object' && (value as Record<string, unknown>).success === true ? { success: true } : (() => { throw new Error('Invalid mirror key response'); })(), undefined, undefined, 'DELETE'),
  preferences: (signal?: AbortSignal) => request('/preferences', parsePreferences, undefined, signal),
  savePreferences: (preferences: Preferences) => request('/preferences', parseSavedPreferences, preferences),
  command: (value: Omit<Command, 'id'>, id: string = crypto.randomUUID()) => request('/commands', parseCommandResult, { id, ...value }),
  diagnostics: () => request('/diagnostics', parseDiagnostics),
  lan: (signal?: AbortSignal) => request('/lan', parseLan, undefined, signal),
  regenerateLan: () => request('/lan/regenerate', parseLan, {}),
  /** C-7: the engine asks Twitch for its servers; only on an explicit click. */
  twitchIngests: (signal?: AbortSignal) => request('/twitch/ingests', parseTwitchIngests, {}, signal),
  /** Reads the local OBS profile or asks Twitch for ingest servers, only on explicit click. */
  discoverServers: (platform: string, online: boolean, signal?: AbortSignal): Promise<ServerDiscovery> => request('/servers/discover', parseServerDiscovery, { platform, online }, signal),
  /** Probes at most 16 server URLs, only on explicit click. */
  probeServers: (urls: string[], signal?: AbortSignal): Promise<ServerProbe> => request('/servers/probe', parseServerProbe, { urls: urls.slice(0, 16) }, signal),
  metrics: (signal?: AbortSignal) => request('/metrics', parseMetrics, undefined, signal),
  /** G: whether a desktop window is attached to the engine (the dock then brings it forward). */
  focusAvailable: (signal?: AbortSignal) => request('/focus', value => flag(value, 'available'), undefined, signal),
  /** G: brings the desktop window forward on `page`; an engine without it answers 409 `no_desktop`. */
  focus: (page?: string) => request('/focus', value => flag(value, 'accepted'), page ? { page } : {}),
  exportBackup: (signal?: AbortSignal) => request('/backup/export', parseBackupExport, undefined, signal),
  importBackup: (payload: unknown) => request('/backup/import', parseBackupImport, payload, undefined, 'POST'),
  resetAll: () => request('/reset', parseResetResult, {}, undefined, 'POST'),
  summary: (signal?: AbortSignal) => request('/summary', parseSummary, undefined, signal),
  supportReport: (signal?: AbortSignal) => request('/support-report', parseSupportReport, undefined, signal),
};
export type TimelineEventKind = 'started' | 'ended' | 'delay_changed' | 'go_live' | 'dump' | 'panic' | 'drain' | 'disconnect' | 'degraded' | 'recovering' | 'recovered';
export type TimelineEvent = {
  at: string;
  offset_ms: number;
  kind: TimelineEventKind;
  route_id?: string;
  route_name?: string;
  delay_ms?: number;
  seconds?: number;
  detail?: string;
};
export type RouteSummary = {
  id: string;
  name: string;
  platform: string;
  connected_ms: number;
  bytes_received: number;
  bytes_sent: number;
  peak_delay_ms: number;
  incidents: number;
  ended_with_error: boolean;
};
export type StreamSummary = {
  schema_version: 1;
  started_at: string;
  ended_at: string;
  duration_ms: number;
  active: boolean;
  peak_delay_ms: number;
  dump_count: number;
  panic_count: number;
  incident_count: number;
  routes: RouteSummary[];
  timeline: TimelineEvent[];
};
export type SummaryResponse = {
  active: StreamSummary | null;
  last: StreamSummary | null;
};
export type SupportReportResponse = {
  generated_at: string;
  report: string;
};
const timelineEventKinds = new Set<TimelineEventKind>([
  'started',
  'ended',
  'delay_changed',
  'go_live',
  'dump',
  'panic',
  'drain',
  'disconnect',
  'degraded',
  'recovering',
  'recovered',
]);
const MAX_SUMMARY_ROUTES = 64;
const MAX_SUMMARY_EVENTS = 2000;
const MAX_SUPPORT_REPORT_LENGTH = 524288;
function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}
function isNonNegativeInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}
function isBoundedString(value: unknown, max: number, min = 0): value is string {
  return typeof value === 'string' && value.length >= min && value.length <= max;
}
function parseOptionalString(value: unknown, max: number, label: string): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (!isBoundedString(value, max)) throw new Error(label);
  return value;
}
function parseOptionalInt(value: unknown, label: string): number | undefined {
  if (value === undefined || value === null) return undefined;
  if (!isNonNegativeInt(value)) throw new Error(label);
  return value;
}
function parseRouteSummary(value: unknown): RouteSummary {
  if (!isRecord(value)) throw new Error('Invalid summary response');
  if (
    !isBoundedString(value.id, 128)
    || !isBoundedString(value.name, 128)
    || !isBoundedString(value.platform, 128)
    || !isNonNegativeInt(value.connected_ms)
    || !isNonNegativeInt(value.bytes_received)
    || !isNonNegativeInt(value.bytes_sent)
    || !isNonNegativeInt(value.peak_delay_ms)
    || !isNonNegativeInt(value.incidents)
    || typeof value.ended_with_error !== 'boolean'
  ) {
    throw new Error('Invalid summary response');
  }
  return {
    id: value.id,
    name: value.name,
    platform: value.platform,
    connected_ms: value.connected_ms,
    bytes_received: value.bytes_received,
    bytes_sent: value.bytes_sent,
    peak_delay_ms: value.peak_delay_ms,
    incidents: value.incidents,
    ended_with_error: value.ended_with_error,
  };
}
function parseTimelineEvent(value: unknown): TimelineEvent {
  if (!isRecord(value)) throw new Error('Invalid summary response');
  if (
    !isBoundedString(value.at, 64, 1)
    || !isNonNegativeInt(value.offset_ms)
    || typeof value.kind !== 'string'
    || !timelineEventKinds.has(value.kind as TimelineEventKind)
  ) {
    throw new Error('Invalid summary response');
  }
  const route_id = parseOptionalString(value.route_id, 128, 'Invalid summary response');
  const route_name = parseOptionalString(value.route_name, 128, 'Invalid summary response');
  const delay_ms = parseOptionalInt(value.delay_ms, 'Invalid summary response');
  const seconds = parseOptionalInt(value.seconds, 'Invalid summary response');
  const detail = parseOptionalString(value.detail, 512, 'Invalid summary response');
  return {
    at: value.at,
    offset_ms: value.offset_ms,
    kind: value.kind as TimelineEventKind,
    ...(route_id !== undefined ? { route_id } : {}),
    ...(route_name !== undefined ? { route_name } : {}),
    ...(delay_ms !== undefined ? { delay_ms } : {}),
    ...(seconds !== undefined ? { seconds } : {}),
    ...(detail !== undefined ? { detail } : {}),
  };
}
function parseStreamSummary(value: unknown): StreamSummary {
  if (!isRecord(value)) throw new Error('Invalid summary response');
  if (
    value.schema_version !== 1
    || !isBoundedString(value.started_at, 64, 1)
    || !isBoundedString(value.ended_at, 64)
    || !isNonNegativeInt(value.duration_ms)
    || typeof value.active !== 'boolean'
    || !isNonNegativeInt(value.peak_delay_ms)
    || !isNonNegativeInt(value.dump_count)
    || !isNonNegativeInt(value.panic_count)
    || !isNonNegativeInt(value.incident_count)
    || !Array.isArray(value.routes)
    || value.routes.length > MAX_SUMMARY_ROUTES
    || !Array.isArray(value.timeline)
    || value.timeline.length > MAX_SUMMARY_EVENTS
  ) {
    throw new Error('Invalid summary response');
  }
  return {
    schema_version: 1,
    started_at: value.started_at,
    ended_at: value.ended_at,
    duration_ms: value.duration_ms,
    active: value.active,
    peak_delay_ms: value.peak_delay_ms,
    dump_count: value.dump_count,
    panic_count: value.panic_count,
    incident_count: value.incident_count,
    routes: value.routes.map(parseRouteSummary),
    timeline: value.timeline.map(parseTimelineEvent),
  };
}
// Validates GET /api/v1/summary strictly so malformed engine payloads fail fast.
export function parseSummary(value: unknown): SummaryResponse {
  if (!isRecord(value) || !('active' in value) || !('last' in value)) {
    throw new Error('Invalid summary response');
  }
  const active = value.active === null ? null : parseStreamSummary(value.active);
  const last = value.last === null ? null : parseStreamSummary(value.last);
  return { active, last };
}
// Validates GET /api/v1/support-report strictly and caps report size.
export function parseSupportReport(value: unknown): SupportReportResponse {
  if (
    !isRecord(value)
    || !isBoundedString(value.generated_at, 64, 1)
    || !isBoundedString(value.report, MAX_SUPPORT_REPORT_LENGTH)
  ) {
    throw new Error('Invalid support report response');
  }
  return { generated_at: value.generated_at, report: value.report };
}
export type BackupPayload = {
  schema_version: 1;
  app: 'Open-Delay';
  version: string;
  preferences: Preferences;
  routes: RouteConfig[];
  overlay: OverlayConfig | null;
};
export type BackupImportResult = {
  success: true;
  restart_required: boolean;
  preferences: Preferences;
  routes: RouteConfig[];
};
export type ResetResult = {
  success: true;
  restart_required: boolean;
  secrets_cleared: number;
};
function parseBackupRoutes(value: unknown): RouteConfig[] {
  if (!Array.isArray(value)) throw new Error('Invalid backup routes');
  return parseRoutes(value);
}
function parseBackupExport(value: unknown): BackupPayload {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Invalid backup response');
  const record = value as Record<string, unknown>;
  if (record.schema_version !== 1 || record.app !== 'Open-Delay' || typeof record.version !== 'string') throw new Error('Invalid backup response');
  const preferences = parsePreferences(record.preferences);
  const routes = parseBackupRoutes(record.routes);
  // Reuse overlay control parsing so backup validation stays aligned with /overlay-control.
  const overlay = record.overlay === null
    ? null
    : parseOverlayControl({ config: record.overlay, revision: 0, source_recent: false, test: null }).config;
  return { schema_version: 1, app: 'Open-Delay', version: record.version, preferences, routes, overlay };
}
function parseBackupImport(value: unknown): BackupImportResult {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Invalid backup import response');
  const record = value as Record<string, unknown>;
  if (record.success !== true || typeof record.restart_required !== 'boolean') throw new Error('Invalid backup import response');
  return {
    success: true,
    restart_required: record.restart_required,
    preferences: parsePreferences(record.preferences),
    routes: parseBackupRoutes(record.routes),
  };
}
function parseResetResult(value: unknown): ResetResult {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Invalid reset response');
  const record = value as Record<string, unknown>;
  if (record.success !== true || typeof record.restart_required !== 'boolean' || typeof record.secrets_cleared !== 'number' || !Number.isSafeInteger(record.secrets_cleared) || record.secrets_cleared < 0) {
    throw new Error('Invalid reset response');
  }
  return { success: true, restart_required: record.restart_required, secrets_cleared: record.secrets_cleared };
}
function flag(value: unknown, key: string): boolean {
  if (!value || typeof value !== 'object' || typeof (value as Record<string, unknown>)[key] !== 'boolean') throw new Error(`Invalid ${key} response`);
  return (value as Record<string, boolean>)[key];
}
export async function statusEvents(signal: AbortSignal, receive: (status: Status) => void): Promise<void> {
  const response = await reach(`${await getApiBase()}${base}/events`, { signal, cache: 'no-store', headers: { 'X-OpenDelay-Token': await token(), Accept: 'text/event-stream' } });
  if (response.status === 401) session = undefined;
  if (!response.ok || !response.body) throw new ApiError(`Status event stream unavailable (HTTP ${response.status})`, response.status);
  const reader = response.body.getReader(); const decoder = new TextDecoder(); let pending = '';
  try {
    while (!signal.aborted) {
      const { value, done } = await new Promise<ReadableStreamReadResult<Uint8Array>>((resolve,reject) => {
        const deadline=setTimeout(()=>reject(new ApiError('Status event stream is stale',503)),20000);
        reader.read().then(value=>{clearTimeout(deadline);resolve(value);},error=>{clearTimeout(deadline);reject(error);});
      }); if (done) break;
      pending = (pending + decoder.decode(value, { stream: true })).replace(/\r\n/g, '\n');
      if (pending.length > 1048576) throw new ApiError('Status event exceeds size limit', 502);
      let boundary: number;
      while ((boundary = pending.indexOf('\n\n')) !== -1) {
        const block = pending.slice(0, boundary); pending = pending.slice(boundary + 2);
        const data = block.split('\n').filter(line => line.startsWith('data:')).map(line => line.slice(5).trimStart()).join('\n');
        if (data) {
          let value: unknown;
          try { value = JSON.parse(data); } catch { throw new ApiError('Invalid status event JSON', 502); }
          receive(parseStatus(value));
        }
      }
    }
  } finally { await reader.cancel().catch(() => undefined); reader.releaseLock(); }
  if (!signal.aborted) throw new ApiError('Status event stream closed', 503);
}

let preferencesQueue: Promise<unknown> = Promise.resolve();
const conflictAttempts = 3;
/**
 * Read-modify-write of the preferences, conditional on the revision that was read:
 * when another client saved in between, the engine answers 409 `preferences_conflict`
 * and the edit is reapplied to the fresh values. `edit` must only change the fields the
 * user edited (see `rebasePreferences`). Engines without revisions get a plain write.
 */
export function editPreferences(edit: (current: Preferences) => Preferences) {
  const save = preferencesQueue.then(async () => {
    for (let attempt = 1; ; attempt++) {
      const current = await exchange('/preferences', parsePreferences);
      try {
        return (await exchange('/preferences', parseSavedPreferences, edit(current.value), undefined, undefined, current.etag)).value;
      } catch (cause) {
        if (attempt >= conflictAttempts || !(cause instanceof ApiError) || cause.reason !== 'preferences_conflict') throw cause;
      }
    }
  });
  preferencesQueue = save.catch(() => undefined);
  return save;
}

/** Official download page of the Stream Deck plugin, used outside the desktop app. */
export const streamDeckReleasesUrl = 'https://github.com/Cori-bot/Open-Delay/releases/latest';

/**
 * Downloads the Stream Deck plugin from the official GitHub release. The desktop
 * app opens the plugin built for its own version (the URL is fixed natively);
 * a browser opens the latest release page.
 */
export async function openStreamDeckPluginDownload() {
  if (isDesktop()) { await invoke('open_streamdeck_plugin_download'); return; }
  window.open(streamDeckReleasesUrl, '_blank', 'noopener,noreferrer');
}
