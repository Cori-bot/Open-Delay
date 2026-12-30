import { describe, expect, it } from 'vitest';
import { ApiError } from './api';
import { acceptsStatus, bufferOptions, commandProblem, cutAvailability, hotkeyCommand, describeError, groupRoutes, hotkeyBinding, isChosenDelay, mergeProblem, nativeProblems, nextBackoff, rebasePreferences, routeStateKey, routesNeedRefresh, shouldHandleHotkey, uniqueRouteIdentity } from './engineLogic';
import { defaultPreferences } from './types';
import type { RouteConfig, RouteStatus, Status } from './types';

function runtime(extra: Partial<RouteStatus> = {}): RouteStatus {
  return { id: 'twitch', is_connected: true, generation: 1, transport_state: 'connected', effective_mode: 'live', desired_delay_ms: 0, effective_delay_ms: 0, buffer: { fill_ms: 60000, target_ms: 60000, ready: true, degraded: false, size_bytes: 1 }, bytes_received: 0, bytes_sent: 0, error: null, ...extra };
}
function status(routes: RouteStatus[]): Status {
  return { sequence: 1, is_connected: true, mode: 'instant', effective_mode: 'live', desired_delay_ms: 0, effective_delay_ms: 0, transition_in_progress: false, overlay_hidden: false, routes, preferences: defaultPreferences };
}
const config = (extra: Partial<RouteConfig> = {}): RouteConfig => ({ id: 'twitch', name: 'Twitch', platform: 'twitch', local_app: 'twitch', upstream_url: 'rtmp://live.twitch.tv/app', enabled: true, include_in_group: true, ...extra });

describe('group routes come from the live status', () => {
  it('groups a route from status flags even when the configured route list is stale or empty', () => {
    const live = status([runtime({ enabled: true, include_in_group: true, name: 'Twitch', platform: 'twitch' })]);
    expect(groupRoutes(live, []).map(route => route.id)).toEqual(['twitch']);
  });
  it('excludes routes the status marks as disabled or outside the group', () => {
    const live = status([runtime({ id: 'a', enabled: false, include_in_group: true }), runtime({ id: 'b', enabled: true, include_in_group: false })]);
    expect(groupRoutes(live, [config({ id: 'a' }), config({ id: 'b' })])).toEqual([]);
  });
  it('falls back to configured routes when an older engine omits the flags', () => {
    const live = status([runtime({ id: 'a' }), runtime({ id: 'b' })]);
    expect(groupRoutes(live, [config({ id: 'a' }), config({ id: 'b', include_in_group: false })]).map(route => route.id)).toEqual(['a']);
  });
  it('detects when the configured routes no longer match the engine status', () => {
    const live = status([runtime({ enabled: true, include_in_group: true, name: 'Twitch', platform: 'twitch' })]);
    expect(routesNeedRefresh(live, [])).toBe(true);
    expect(routesNeedRefresh(live, [config({ include_in_group: false })])).toBe(true);
    expect(routesNeedRefresh(live, [config()])).toBe(false);
    expect(routesNeedRefresh(status([runtime()]), [config()])).toBe(false);
    expect(routesNeedRefresh(null, [config()])).toBe(false);
  });
  it('reloads routes whose address changed elsewhere through the configuration revision', () => {
    const live = { ...status([runtime({ enabled: true, include_in_group: true, name: 'Twitch', platform: 'twitch' })]), routes_revision: 'b' };
    // Same name, platform and flags: only local_app or upstream_url changed in another session.
    expect(routesNeedRefresh(live, [config()], 'a')).toBe(true);
    expect(routesNeedRefresh(live, [config()], 'b')).toBe(false);
    // A list loaded without a revision (older engine) is refreshed once a revision is known.
    expect(routesNeedRefresh(live, [config()], null)).toBe(true);
    // Older engines without a revision keep the field comparison.
    expect(routesNeedRefresh(status([runtime()]), [config()], null)).toBe(false);
  });
});

describe('dock shortcuts', () => {
  const key = (target: unknown, extra: Partial<KeyboardEvent> = {}) => ({ key: 'L', ctrlKey: true, altKey: false, shiftKey: true, metaKey: false, repeat: false, defaultPrevented: false, target, ...extra }) as unknown as KeyboardEvent;
  it('accepts a shortcut while a button or select has focus', () => {
    expect(shouldHandleHotkey(key({ tagName: 'BUTTON' }))).toBe(true);
    expect(shouldHandleHotkey(key({ tagName: 'SELECT' }))).toBe(true);
    expect(shouldHandleHotkey(key({ tagName: 'INPUT', type: 'checkbox' }, { ctrlKey: false, shiftKey: false, key: 'g' }))).toBe(true);
  });
  it('lets typing win only in text entry for unmodified keys', () => {
    expect(shouldHandleHotkey(key({ tagName: 'INPUT', type: 'text' }, { ctrlKey: false, shiftKey: false, key: 'g' }))).toBe(false);
    expect(shouldHandleHotkey(key({ tagName: 'INPUT', type: 'number' }, { ctrlKey: false, shiftKey: false, key: '5' }))).toBe(false);
    expect(shouldHandleHotkey(key({ tagName: 'TEXTAREA' }, { ctrlKey: false, shiftKey: false, key: 'g' }))).toBe(false);
    expect(shouldHandleHotkey(key({ tagName: 'DIV', isContentEditable: true }, { ctrlKey: false, shiftKey: false, key: 'g' }))).toBe(false);
  });
  it('accepts modifier and function keys everywhere, but never repeats or already handled keys', () => {
    expect(shouldHandleHotkey(key({ tagName: 'INPUT', type: 'text' }))).toBe(true);
    expect(shouldHandleHotkey(key({ tagName: 'TEXTAREA' }, { ctrlKey: false, shiftKey: false, key: 'F8' }))).toBe(true);
    expect(shouldHandleHotkey(key({ tagName: 'BUTTON' }, { repeat: true }))).toBe(false);
    expect(shouldHandleHotkey(key({ tagName: 'BUTTON' }, { defaultPrevented: true }))).toBe(false);
  });
  it('formats bindings like the settings recorder', () => {
    expect(hotkeyBinding(key(null))).toBe('Ctrl+Shift+L');
    expect(hotkeyBinding(key(null, { ctrlKey: false, shiftKey: false, key: 'F8' }))).toBe('F8');
  });
});

describe('localized errors', () => {
  it('never shows a raw fetch failure', () => {
    const message = describeError(new TypeError('Failed to fetch'));
    expect(message.fr).toMatch(/injoignable/);
    expect(message.en).toMatch(/unavailable/);
    expect(`${message.fr} ${message.en}`).not.toMatch(/TypeError|Failed to fetch/);
  });
  it('maps HTTP status codes to explanations and keeps the engine detail', () => {
    const conflict = describeError(new ApiError('Route ids and local paths must be unique', 409));
    // An older engine answered validation refusals with a bare 409: still explained.
    expect(conflict.fr).toMatch(/refus/);
    expect(conflict.fr).toContain('Route ids and local paths must be unique');
    expect(describeError(new ApiError('Invalid session token', 401)).fr).toMatch(/session/i);
    expect(describeError(new ApiError('HTTP 500', 500)).en).toMatch(/engine/i);
  });
  it('reports a timeout as an uncertain result', () => {
    const timeout = describeError(new DOMException('signal timed out', 'TimeoutError'), { command: true });
    expect(timeout.fr).toMatch(/incertain/);
    expect(timeout.fr).toMatch(/délai effectif/);
    expect(timeout.en).toMatch(/uncertain/i);
  });
  it('falls back to a localized message for unknown causes', () => {
    expect(describeError('').fr.length).toBeGreaterThan(0);
    expect(describeError(undefined).en.length).toBeGreaterThan(0);
  });
  it('gives refused commands a non-empty localized message with route detail', () => {
    const base = { status: status([]) };
    expect(commandProblem({ ...base, success: true })).toBeNull();
    const empty = commandProblem({ ...base, success: false, message: '' });
    expect(empty?.fr.length).toBeGreaterThan(0);
    const partial = commandProblem({ ...base, success: false, reason: 'partial_failure', message: 'Some routes refused', results: [{ route_id: 'twitch', success: false, reason: 'recovering' }, { route_id: 'youtube', success: true }] });
    expect(partial?.fr).toMatch(/twitch/);
    expect(partial?.fr).toMatch(/reconnexion/i);
    expect(partial?.en).toMatch(/reconnect/i);
    expect(commandProblem({ ...base, success: false, reason: 'stream_disconnected', message: 'No connected routes selected' })?.fr).toMatch(/connect/);
  });
  it('a refused value (422) keeps the engine detail; state conflicts are explained', () => {
    const invalid = describeError(new ApiError('Invalid upstream URL', 422, 'invalid_route'));
    expect(invalid.fr).toMatch(/refusée/);
    expect(invalid.fr).toContain('Invalid upstream URL');
    expect(invalid.en).toMatch(/rejected the value/);
    expect(describeError(new ApiError('Invalid preferences', 422, 'invalid_preferences')).en).toContain('Invalid preferences');
    expect(describeError(new ApiError('Route is currently connected', 409, 'route_connected')).fr).toMatch(/connectée/);
    expect(describeError(new ApiError('Route is currently connected', 409, 'stream_active')).en).toMatch(/stream is active/);
    expect(describeError(new ApiError('Configuration changed concurrently; reload and retry', 409, 'routes_conflict')).en).toMatch(/changed elsewhere/);
  });
  it('a malformed request (400 invalid_command) keeps the engine detail', () => {
    const malformed = describeError(new ApiError('Request body is not valid', 400, 'invalid_command'));
    expect(malformed.fr).toMatch(/refusé/);
    expect(malformed.en).toContain('Request body is not valid');
  });
  it('explains a preferences conflict instead of a generic refusal', () => {
    const conflict = describeError(new ApiError('Preferences changed since they were read', 409, 'preferences_conflict'));
    expect(conflict.fr).toMatch(/modifiés ailleurs/);
    expect(conflict.en).toMatch(/changed elsewhere/);
  });
  it('gives each configuration warning kind its own text, not "invalid configuration"', () => {
    const [route, secret] = nativeProblems({ errors: [], problems: [{ code: 'configuration_route_disabled', message: 'x' }, { code: 'configuration_secret_unsaved', message: 'y' }] });
    expect(route.fr).toMatch(/clé de stream/);
    expect(route.en).not.toMatch(/invalid/);
    expect(secret.en).toMatch(/LAN secret/);
    expect(secret.fr).not.toMatch(/invalide/);
  });
  it('translates coded desktop diagnostics and never shows them raw', () => {
    const [shortcut, startup, unknown] = nativeProblems({ errors: ['raw'], problems: [{ code: 'shortcut_unavailable', message: 'Shortcut Ctrl+L: HotKey already registered', subject: 'Ctrl+L' }, { code: 'startup_registration_failed', message: 'Windows startup: access denied' }, { code: 'future_code', message: 'Something new' }] });
    expect(shortcut.fr).toMatch(/Raccourci Ctrl\+L indisponible/);
    expect(shortcut.en).toMatch(/Shortcut Ctrl\+L unavailable/);
    expect(startup.fr).toMatch(/lancement avec Windows/);
    expect(unknown.fr).toContain('Something new');
    // A desktop build that predates codes still yields its text.
    expect(nativeProblems({ errors: ['legacy text'] })[0].fr).toContain('legacy text');
    expect(nativeProblems({ errors: [] })).toEqual([]);
    const refused = describeError({ code: 'stream_active', message: 'Stop the stream before restarting the local engine' });
    expect(refused.fr).toMatch(/Arrêtez le stream/);
    expect(refused.en).toMatch(/Stop the stream/);
  });
  it('update command refusals are coded and translated, never shown raw', () => {
    const cases: [string, RegExp, RegExp][] = [
      ['update_busy', /déjà en cours/, /already running/],
      ['updater_state_unavailable', /mises à jour indisponible/, /Updater state unavailable/],
      ['update_notification_failed', /fenêtre/, /window/],
      ['controller_unavailable', /moteur local/, /local engine/],
      ['invalid_alert_kind', /son d’alerte invalide/, /Invalid alert sound type/],
      ['alert_sound_failed', /Impossible de lire le son d’alerte/, /Cannot play the alert sound/],
    ];
    for (const [code, fr, en] of cases) {
      const problem = describeError({ code, message: 'raw english detail' });
      expect(problem.fr).toMatch(fr);
      expect(problem.en).toMatch(en);
      expect(problem.fr).not.toContain('raw english detail');
    }
  });
  it('keeps the most serious problem of recent commands', () => {
    const transport = { fr: 'a', en: 'a', severity: 3 };
    const refusal = { fr: 'b', en: 'b', severity: 2 };
    expect(mergeProblem(transport, refusal)).toBe(transport);
    expect(mergeProblem(refusal, transport)).toBe(transport);
    expect(mergeProblem(null, refusal)).toBe(refusal);
    expect(mergeProblem(refusal, null)).toBe(refusal);
  });
});

describe('engine refusal reasons', () => {
  const base = { success: false, status: status([]) };
  it('names entry_budget and activation_failed instead of a generic refusal', () => {
    const problem = commandProblem({ ...base, reason: 'partial_failure', message: 'x', results: [{ route_id: 'a', success: false, reason: 'entry_budget' }, { route_id: 'b', success: false, reason: 'activation_failed' }] });
    expect(problem?.fr).toBe('Certaines sorties ont refusé la commande · a : capacité d’historique insuffisante (nombre de paquets) · b : activation du délai impossible');
    expect(problem?.en).toBe('Some outputs refused the command · a: history capacity too small (packet count) · b: the delay could not be activated');
  });
});
describe('settings draft', () => {
  it('sends only edited fields on top of the current engine preferences', () => {
    const base = { ...defaultPreferences, hotkeys: { ...defaultPreferences.hotkeys } };
    const draft = { ...base, hotkeys: { ...base.hotkeys, custom_delay_ms: 75000 } };
    const current = { ...base, language: 'en' as const, buffer_ms: 120000, hotkeys: { ...base.hotkeys, go_live: 'Ctrl+L' } };
    expect(rebasePreferences(base, draft, current)).toEqual({ ...current, hotkeys: { ...current.hotkeys, custom_delay_ms: 75000 } });
  });
  it('keeps an edited language even when the engine changed it elsewhere', () => {
    const base = defaultPreferences;
    expect(rebasePreferences(base, { ...base, language: 'en' }, { ...base, language: 'fr', buffer_ms: 30000 })).toEqual({ ...base, language: 'en', buffer_ms: 30000 });
  });
  it('merges distinct alerts subfields and keeps alerts omitted when absent everywhere', () => {
    const base = { ...defaultPreferences, hotkeys: { ...defaultPreferences.hotkeys }, alerts: { sound_on_hotkey: false, sound_on_incident: true, notify_on_incident: true } };
    const draft = { ...base, alerts: { ...base.alerts, sound_on_hotkey: true } };
    const current = { ...base, alerts: { ...base.alerts, notify_on_incident: false } };
    expect(rebasePreferences(base, draft, current).alerts).toEqual({ sound_on_hotkey: true, sound_on_incident: true, notify_on_incident: false });
    const { alerts: _a, ...baseWithout } = base;
    const { alerts: _b, ...draftWithout } = draft;
    const { alerts: _c, ...currentWithout } = current;
    expect(rebasePreferences(baseWithout, draftWithout, currentWithout).alerts).toBeUndefined();
    expect(rebasePreferences(baseWithout, { ...draftWithout, alerts: { sound_on_hotkey: true, sound_on_incident: true, notify_on_incident: true } }, currentWithout).alerts).toEqual({ sound_on_hotkey: true, sound_on_incident: true, notify_on_incident: true });
  });
  it('lists a buffer value outside the presets so the select never looks empty', () => {
    expect(bufferOptions(75000).map(option => option.value)).toContain('75000');
    expect(bufferOptions(60000).filter(option => option.value === '60000')).toHaveLength(1);
  });
});

describe('U-m route state and presets', () => {
  it('shows preparation before an active delay while building or seeking', () => {
    expect(routeStateKey(runtime({ effective_mode: 'building_delay', effective_delay_ms: 10000 }))).toBe('preparing');
    expect(routeStateKey(runtime({ effective_mode: 'transitioning', effective_delay_ms: 10000 }))).toBe('preparing');
    expect(routeStateKey(runtime({ effective_mode: 'instant_delayed', effective_delay_ms: 10000 }))).toBe('delayed');
    expect(routeStateKey(runtime())).toBe('live');
    expect(routeStateKey(runtime({ transport_state: 'recovering' }))).toBe('recovering');
    expect(routeStateKey(runtime({ is_connected: false, transport_state: 'error', error: 'refused' }))).toBe('error');
    expect(routeStateKey(runtime({ is_connected: false, transport_state: 'disconnected' }))).toBe('waiting');
    expect(routeStateKey(runtime({ buffer: { fill_ms: 0, target_ms: 0, ready: false, degraded: true, size_bytes: 0 } }))).toBe('degraded');
    expect(routeStateKey(undefined)).toBe('waiting');
  });
  it('never marks a preset as chosen while an output has an issue', () => {
    expect(isChosenDelay({ value: 30, actual: 30000, mixed: false, preparing: false, disconnected: false, issue: false })).toBe(true);
    expect(isChosenDelay({ value: 30, actual: 30000, mixed: false, preparing: false, disconnected: false, issue: true })).toBe(false);
  });
  it('backs off event stream reconnections up to 30 seconds', () => {
    expect([0, 1, 2, 3, 10].map(nextBackoff)).toEqual([1000, 2000, 4000, 8000, 30000]);
  });
  it('creates a unique identity for another route on the same platform', () => {
    expect(uniqueRouteIdentity([config()], 'twitch')).toBe('twitch-2');
    expect(uniqueRouteIdentity([config(), config({ id: 'twitch-2', local_app: 'twitch-2' })], 'twitch')).toBe('twitch-3');
    expect(uniqueRouteIdentity([], 'youtube')).toBe('youtube');
  });
});

describe('cut and panic availability', () => {
  const delayed = (extra: Partial<RouteStatus> = {}) => runtime({ effective_mode: 'instant_delayed', desired_delay_ms: 30000, effective_delay_ms: 30000, ...extra });
  it('enables a dump strictly shorter than the active delay', () => {
    expect(cutAvailability([delayed()], 10)).toEqual({ dump: null, panic: true });
    expect(cutAvailability([delayed()], 30).dump).toBe('exceeds');
    expect(cutAvailability([delayed(), delayed({ id: 'b', effective_delay_ms: 8000 })], 10).dump).toBe('exceeds');
  });
  it('disables both without a connected route and the dump without an active delay', () => {
    expect(cutAvailability([], 5)).toEqual({ dump: 'disconnected', panic: false });
    expect(cutAvailability([runtime()], 5)).toEqual({ dump: 'no_delay', panic: false });
  });
  it('keeps panic while a delay is being prepared, but not the dump during a transition', () => {
    expect(cutAvailability([runtime({ effective_mode: 'building_delay', desired_delay_ms: 15000 })], 5)).toEqual({ dump: 'no_delay', panic: true });
    expect(cutAvailability([delayed({ effective_mode: 'transitioning' })], 5)).toEqual({ dump: 'transition', panic: true });
  });
  it('refuses the dump on a degraded or recovering route', () => {
    expect(cutAvailability([delayed({ buffer: { fill_ms: 1, target_ms: 1, ready: true, degraded: true, size_bytes: 1 } })], 5).dump).toBe('issue');
  });
});

describe('shortcuts', () => {
  const prefs = { ...defaultPreferences, hotkeys: { ...defaultPreferences.hotkeys, dump: 'Ctrl+D', panic: 'F9', dump_seconds: 10, go_live: 'F8' } };
  it('maps the dump and panic bindings to their commands', () => {
    expect(hotkeyCommand('Ctrl+D', prefs)).toEqual({ action: 'dump', seconds: 10 });
    expect(hotkeyCommand('F9', prefs)).toEqual({ action: 'panic' });
    expect(hotkeyCommand('F8', prefs)).toEqual({ action: 'go_live' });
    expect(hotkeyCommand('F2', prefs)).toBeNull();
  });
  it('uses 5 s when an older engine omits dump_seconds', () => {
    const old = { ...defaultPreferences, hotkeys: { mode: 'standard' as const, start_delay: null, go_live: null, toggle_overlay: null, custom_delay: null, custom_delay_ms: 60000, dump: 'Ctrl+D' } };
    expect(hotkeyCommand('Ctrl+D', old)).toEqual({ action: 'dump', seconds: 5 });
  });
});

describe('status sequence guard follows the engine instance', () => {
  const at = (sequence: number, instance_id?: string): Status => ({ ...status([]), sequence, instance_id, endpoints: { api_base: 'http://127.0.0.1:49154', rtmp_port: 49155 } });
  it('rejects an older status of the same instance', () => {
    expect(acceptsStatus(at(40, 'a'), at(39, 'a'), false)).toBe(false);
  });
  it('accepts the first statuses of a restarted engine on the same address', () => {
    expect(acceptsStatus(at(40, 'a'), at(0, 'b'), false)).toBe(true);
  });
  it('keeps the guard for engines that do not report an instance', () => {
    expect(acceptsStatus(at(40), at(3), false)).toBe(false);
  });
});
