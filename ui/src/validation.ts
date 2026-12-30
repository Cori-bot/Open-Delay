import type { CommandResult, LanInfo, MirrorStatus, Preferences, RouteConfig, RouteMirror, RouteStatus, ServerDiscovery, ServerProbe, Status } from './types';

type RecordValue = Record<string, unknown>;
const object = (value: unknown): value is RecordValue => value !== null && typeof value === 'object' && !Array.isArray(value);
const number = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
const text = (value: unknown): value is string => typeof value === 'string';
const optionalText = (value: unknown) => value === undefined || value === null || text(value);
const optionalBoolean = (value: unknown) => value === undefined || typeof value === 'boolean';
const mode = (value: unknown) => value === 'instant' || value === 'overlay';
const port = (value: unknown) => number(value) && value <= 65535;

function invalid(label: string): never { throw new Error(`Invalid ${label} response from the local engine`); }

function isAlerts(value: unknown): boolean {
  if (value === undefined) return true;
  if (!object(value)) return false;
  return ['sound_on_hotkey', 'sound_on_incident', 'notify_on_incident'].every(key => typeof value[key] === 'boolean');
}

export function isPreferences(value: unknown): value is Preferences {
  if (!object(value) || !object(value.hotkeys)) return false;
  const keys = value.hotkeys;
  return (value.language === 'fr' || value.language === 'en') && mode(value.mode)
    && number(value.buffer_ms) && value.buffer_ms >= 1000 && value.buffer_ms <= 600000
    && number(value.disk_bytes) && number(value.cache_bytes) && port(value.api_port) && port(value.rtmp_port)
    && ['lan_ingest', 'startup', 'quit_on_close', 'onboarding_complete'].every(key => typeof value[key] === 'boolean')
    && optionalBoolean(value.drain_on_stop)
    && ['start_delay', 'go_live', 'toggle_overlay', 'custom_delay'].every(key => keys[key] === null || text(keys[key]) && keys[key].length <= 80)
    && (keys.mode === undefined || keys.mode === 'standard' || keys.mode === 'low_level')
    && number(keys.custom_delay_ms) && keys.custom_delay_ms >= 1000 && keys.custom_delay_ms <= 600000
    // K6 fields are absent on older engines.
    && ['dump', 'panic'].every(key => keys[key] === undefined || keys[key] === null || text(keys[key]) && keys[key].length <= 80)
    && (keys.dump_seconds === undefined || number(keys.dump_seconds) && keys.dump_seconds >= 1 && keys.dump_seconds <= 600)
    // Alert preferences are absent on older engines and strictly typed when present.
    && isAlerts(value.alerts);
}
export function parsePreferences(value: unknown): Preferences {
  if (!isPreferences(value)) return invalid('preferences');
  // Engines and backups created before hotkey capture modes omit this field.
  return { ...value, drain_on_stop: value.drain_on_stop ?? true, hotkeys: { ...value.hotkeys, mode: value.hotkeys.mode ?? 'standard' } };
}

function isMirror(value: unknown): value is RouteMirror {
  return object(value) && ['id', 'name', 'platform', 'upstream_url'].every(key => text(value[key]))
    && typeof value.enabled === 'boolean' && (value.key_storage === 'credential_manager' || value.key_storage === 'session_only');
}
function isRouteConfig(value: unknown): value is RouteConfig {
  return object(value) && ['id', 'name', 'platform', 'local_app', 'upstream_url'].every(key => text(value[key]))
    && typeof value.enabled === 'boolean' && typeof value.include_in_group === 'boolean'
    && (value.mirrors === undefined || Array.isArray(value.mirrors) && value.mirrors.length <= 7 && value.mirrors.every(isMirror));
}
export function parseRoutes(value: unknown): RouteConfig[] {
  const routes = Array.isArray(value) ? value : object(value) ? value.routes : undefined;
  return Array.isArray(routes) && routes.length <= 32 && routes.every(isRouteConfig) ? routes.map(route => ({ ...route, mirrors: route.mirrors ?? [] })) : invalid('routes');
}
const revision = (value: unknown) => value === undefined || text(value) && value.length <= 64;
/** Routes with the configuration revision they were read at (absent on older engines). */
export function parseRouteList(value: unknown): { routes: RouteConfig[]; revision: string | null } {
  const routes = parseRoutes(value);
  const found = object(value) ? value.revision : undefined;
  return revision(found) ? { routes, revision: typeof found === 'string' ? found : null } : invalid('routes');
}
/** C-3: optional on older engines; when present every diagnostic must be well formed. */
function isRouteWarnings(value: unknown): boolean {
  return value === undefined || Array.isArray(value) && value.length <= 32 && value.every(item => object(item)
    && text(item.code) && item.code.length <= 64 && text(item.severity) && item.severity.length <= 16
    && optionalText(item.detail) && (item.params === undefined || object(item.params)));
}
function isMirrorStatus(value: unknown): value is MirrorStatus {
  return object(value) && text(value.id) && ['disabled', 'missing_key', 'connecting', 'connected', 'retrying', 'error'].includes(String(value.state)) && typeof value.key_set === 'boolean';
}
function isRouteStatus(value: unknown): value is RouteStatus {
  if (!object(value) || !object(value.buffer)) return false;
  return text(value.id) && typeof value.is_connected === 'boolean' && number(value.generation)
    && text(value.transport_state) && text(value.effective_mode) && number(value.desired_delay_ms)
    && number(value.effective_delay_ms) && number(value.bytes_received) && number(value.bytes_sent)
    && number(value.buffer.fill_ms) && number(value.buffer.target_ms) && number(value.buffer.size_bytes)
    && typeof value.buffer.ready === 'boolean' && typeof value.buffer.degraded === 'boolean' && optionalText(value.error)
    // K4 fields are optional so an older engine stays readable, but must be well-typed when present.
    && optionalBoolean(value.enabled) && optionalBoolean(value.include_in_group) && optionalText(value.name)
    && optionalText(value.platform) && optionalText(value.recovery) && optionalBoolean(value.bandwidth_test) && optionalBoolean(value.draining)
    && (value.drain_remaining_ms === undefined || number(value.drain_remaining_ms)) && (value.revision === undefined || number(value.revision))
    && isRouteWarnings(value.warnings)
    && (value.mirrors === undefined || Array.isArray(value.mirrors) && value.mirrors.length <= 7 && value.mirrors.every(isMirrorStatus));
}
export function parseServerDiscovery(value: unknown): ServerDiscovery {
  if (!object(value) || !Array.isArray(value.servers) || value.servers.length > 128
    || !value.servers.every(server => object(server) && text(server.name) && server.name.length <= 256 && text(server.url) && server.url.length <= 2048)
    || !(value.active_url === null || text(value.active_url) && value.active_url.length <= 2048)) return invalid('server discovery');
  return value as ServerDiscovery;
}
export function parseServerProbe(value: unknown): ServerProbe {
  if (!object(value) || !Array.isArray(value.results) || value.results.length > 16
    || !value.results.every(result => object(result) && text(result.url) && result.url.length <= 2048
      && (result.rtt_ms === null || typeof result.rtt_ms === 'number' && Number.isFinite(result.rtt_ms) && result.rtt_ms >= 0))
    || !(value.recommended_url === null || text(value.recommended_url) && value.recommended_url.length <= 2048)) return invalid('server probe');
  return value as ServerProbe;
}
function isEndpoints(value: unknown): boolean {
  if (!object(value) || !text(value.api_base) || !port(value.rtmp_port) || value.rtmp_port === 0) return false;
  try {
    const url = new URL(value.api_base);
    return url.protocol === 'http:' && ['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname)
      && !url.username && !url.password && !!url.port && url.pathname === '/' && !url.search && !url.hash;
  } catch { return false; }
}
export function parseStatus(value: unknown): Status {
  if (!object(value) || !number(value.sequence) || !mode(value.mode) || !text(value.effective_mode)
    || typeof value.is_connected !== 'boolean' || !number(value.desired_delay_ms) || !number(value.effective_delay_ms)
    || typeof value.transition_in_progress !== 'boolean' || typeof value.overlay_hidden !== 'boolean'
    || !Array.isArray(value.routes) || value.routes.length > 32 || !value.routes.every(isRouteStatus)
    || !isPreferences(value.preferences) || !revision(value.routes_revision) || !revision(value.preferences_revision) || value.endpoints !== undefined && !isEndpoints(value.endpoints)) return invalid('status');
  return value as Status;
}
export function parseCommandResult(value: unknown): CommandResult {
  if (!object(value) || typeof value.success !== 'boolean' || !optionalText(value.message) || !optionalText(value.reason)
    || value.results !== undefined && (!Array.isArray(value.results) || !value.results.every(result => object(result)
      && text(result.route_id) && typeof result.success === 'boolean' && optionalText(result.reason)))) return invalid('command');
  const status = parseStatus(value.status);
  return { ...value, status } as CommandResult;
}
export function parseSavedPreferences(value: unknown): { success: boolean; restart_required: boolean; preferences: Preferences } {
  if (!object(value) || value.success !== true || typeof value.restart_required !== 'boolean' || !revision(value.revision)) return invalid('saved preferences');
  return { success: true, restart_required: value.restart_required, preferences: parsePreferences(value.preferences) };
}
export function parseDiagnostics(value: unknown): { entries: { at: string; level: string; message: string }[] } {
  if (!object(value)) return invalid('diagnostics');
  const entries = value.entries ?? value.logs;
  if (!Array.isArray(entries) || !entries.every(entry => object(entry) && text(entry.at) && text(entry.level) && text(entry.message))) return invalid('diagnostics');
  return { entries: entries as { at: string; level: string; message: string }[] };
}

export type OverlayStatus = { effective_mode: string; effective_delay_ms: number; desired_delay_ms: number; mode: 'instant' | 'overlay'; overlay_hidden: boolean; is_connected: boolean; buffer?: { fill_ms: number; target_ms: number } };
export function parseOverlayStatus(value: unknown): OverlayStatus {
  if (!object(value) || !text(value.effective_mode) || !number(value.effective_delay_ms) || !number(value.desired_delay_ms)
    || !mode(value.mode) || typeof value.overlay_hidden !== 'boolean' || typeof value.is_connected !== 'boolean'
    || value.buffer !== undefined && (!object(value.buffer) || !number(value.buffer.fill_ms) || !number(value.buffer.target_ms))) return invalid('overlay status');
  return value as OverlayStatus;
}

const lanUrl = (value: unknown) => text(value) && value.length <= 256 && /^rtmp:\/\/[0-9.]+:\d{1,5}\/[A-Za-z0-9_-]+~[A-Za-z0-9]+$/.test(value);
const ipv4 = (value: unknown) => text(value) && /^(\d{1,3}\.){3}\d{1,3}$/.test(value);
/** `GET /api/v1/lan` and `POST /api/v1/lan/regenerate` (C-6). */
export function parseLan(value: unknown): LanInfo {
  if (!object(value) || !['enabled', 'configured', 'restart_required'].every(key => typeof value[key] === 'boolean') || !port(value.rtmp_port)) invalid('LAN');
  const { addresses, routes } = value;
  if (!Array.isArray(addresses) || addresses.length > 32 || !addresses.every(item => object(item) && ipv4(item.ip) && (item.interface === undefined || text(item.interface) && item.interface.length <= 64))) invalid('LAN');
  if (!Array.isArray(routes) || routes.length > 32 || !routes.every(item => object(item) && ['id', 'name', 'platform'].every(key => text(item[key])) && typeof item.enabled === 'boolean'
    && (item.url === null || lanUrl(item.url)) && Array.isArray(item.urls) && item.urls.length === addresses.length && item.urls.every(lanUrl))) invalid('LAN');
  return value as LanInfo;
}
