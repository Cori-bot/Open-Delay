import { describe, expect, it } from 'vitest';
import { parseOverlayStatus, parsePreferences, parseRoutes, parseStatus } from './validation';
import { defaultPreferences } from './types';

describe('local protocol validation', () => {
  it('accepts a redacted overlay snapshot without private preferences or routes', () => {
    const value = { mode: 'instant', effective_mode: 'instant_delayed', effective_delay_ms: 15000, desired_delay_ms: 15000, overlay_hidden: false, is_connected: true };
    expect(parseOverlayStatus(value)).toEqual(value);
  });
  it('rejects invalid overlay booleans and non-finite timing', () => {
    expect(() => parseOverlayStatus({ mode: 'instant', effective_mode: 'instant_delayed', effective_delay_ms: Infinity, desired_delay_ms: 15000, overlay_hidden: false, is_connected: 'true' })).toThrow();
  });
  it('rejects malformed preference and endpoint boundaries', () => {
    expect(() => parsePreferences({ ...defaultPreferences, hotkeys: null })).toThrow();
    // Dump/panic hotkeys are optional (older engines) but validated when present.
    const { dump: _dump, panic: _panic, dump_seconds: _seconds, ...older } = defaultPreferences.hotkeys;
    expect(parsePreferences({ ...defaultPreferences, hotkeys: older }).hotkeys.dump).toBeUndefined();
    expect(() => parsePreferences({ ...defaultPreferences, hotkeys: { ...defaultPreferences.hotkeys, dump_seconds: 0 } })).toThrow();
    expect(() => parsePreferences({ ...defaultPreferences, hotkeys: { ...defaultPreferences.hotkeys, panic: 7 } })).toThrow();
    // Alerts preferences are optional (older engines) and strictly validated when present.
    const { alerts: _alerts, ...withoutAlerts } = defaultPreferences;
    expect(parsePreferences(withoutAlerts).alerts).toBeUndefined();
    const customAlerts = { sound_on_hotkey: true, sound_on_incident: false, notify_on_incident: true };
    expect(parsePreferences({ ...defaultPreferences, alerts: customAlerts }).alerts).toEqual(customAlerts);
    expect(() => parsePreferences({ ...defaultPreferences, alerts: null })).toThrow();
    expect(() => parsePreferences({ ...defaultPreferences, alerts: [] })).toThrow();
    expect(() => parsePreferences({ ...defaultPreferences, alerts: { sound_on_hotkey: true, sound_on_incident: false } })).toThrow();
    expect(() => parsePreferences({ ...defaultPreferences, alerts: { sound_on_hotkey: 'yes', sound_on_incident: true, notify_on_incident: true } })).toThrow();
    const snapshot = { sequence: 1, mode: 'instant', effective_mode: 'live', is_connected: false, desired_delay_ms: 0, effective_delay_ms: 0, transition_in_progress: false, overlay_hidden: false, routes: [], preferences: defaultPreferences };
    expect(() => parseStatus({ ...snapshot, endpoints: { api_base: 'https://remote.example', rtmp_port: 49155 } })).toThrow();
    expect(parseStatus({ ...snapshot, endpoints: { api_base: 'http://127.0.0.1:49154', rtmp_port: 49155 } }).sequence).toBe(1);
  });
  it('defaults drain on stop for older preference payloads and validates its type', () => {
    const { drain_on_stop: _drain, ...legacy } = defaultPreferences;
    expect(parsePreferences(legacy).drain_on_stop).toBe(true);
    expect(parsePreferences({ ...defaultPreferences, drain_on_stop: false }).drain_on_stop).toBe(false);
    expect(() => parsePreferences({ ...defaultPreferences, drain_on_stop: 'true' })).toThrow();
  });
  it('defaults the hotkey capture mode for legacy preferences and rejects unknown modes', () => {
    const { mode: _mode, ...legacyHotkeys } = defaultPreferences.hotkeys;
    expect(parsePreferences({ ...defaultPreferences, hotkeys: legacyHotkeys }).hotkeys.mode).toBe('standard');
    expect(parsePreferences(defaultPreferences).hotkeys.mode).toBe('standard');
    expect(() => parsePreferences({ ...defaultPreferences, hotkeys: { ...defaultPreferences.hotkeys, mode: 'unsafe' } })).toThrow();
  });
  it('reads the enriched route status and tolerates engines that omit it', () => {
    const route = { id: 'twitch', is_connected: true, generation: 1, transport_state: 'connected', effective_mode: 'live', desired_delay_ms: 0, effective_delay_ms: 0, buffer: { fill_ms: 0, target_ms: 0, ready: false, degraded: false, size_bytes: 0 }, bytes_received: 0, bytes_sent: 0, error: null };
    const snapshot = { sequence: 1, mode: 'instant', effective_mode: 'live', is_connected: true, desired_delay_ms: 0, effective_delay_ms: 0, transition_in_progress: false, overlay_hidden: false, preferences: defaultPreferences };
    const enriched = { ...route, enabled: true, include_in_group: false, name: 'Twitch', platform: 'twitch', revision: 3, recovery: 'idle', bandwidth_test: true };
    const parsed = parseStatus({ ...snapshot, routes: [enriched] }).routes[0];
    expect(parsed.include_in_group).toBe(false);
    expect(parsed.enabled).toBe(true);
    expect(parsed.bandwidth_test).toBe(true);
    expect(() => parseStatus({ ...snapshot, routes: [{ ...enriched, bandwidth_test: 'yes' }] })).toThrow();
    expect(parsed.recovery).toBe('idle');
    expect(parseStatus({ ...snapshot, routes: [route] }).routes[0].enabled).toBeUndefined();
    expect(parseStatus({ ...snapshot, routes: [{ ...route, draining: true, drain_remaining_ms: 4200 }] }).routes[0].drain_remaining_ms).toBe(4200);
    expect(() => parseStatus({ ...snapshot, routes: [{ ...route, draining: true, drain_remaining_ms: -1 }] })).toThrow();
    expect(() => parseStatus({ ...snapshot, routes: [{ ...enriched, include_in_group: 'yes' }] })).toThrow();
    expect(() => parseStatus({ ...snapshot, routes: [{ ...enriched, revision: -1 }] })).toThrow();
    expect(parseStatus({ ...snapshot, routes: [], routes_revision: 'a1', preferences_revision: 'b2' }).routes_revision).toBe('a1');
    expect(() => parseStatus({ ...snapshot, routes: [], preferences_revision: 3 })).toThrow();
  });
  it('defaults route mirrors to an empty list and validates mirror capacity and runtime states', () => {
    const legacy = { id: 'youtube', name: 'YouTube', platform: 'youtube', local_app: 'youtube', upstream_url: 'rtmps://example/app', enabled: true, include_in_group: true };
    expect(parseRoutes([legacy])[0].mirrors).toEqual([]);
    const mirror = { id: 'm1', name: 'Backup', platform: 'custom', upstream_url: 'rtmps://backup.example/app', enabled: true, key_storage: 'credential_manager' };
    expect(parseRoutes([{ ...legacy, mirrors: [mirror] }])[0].mirrors).toEqual([mirror]);
    expect(() => parseRoutes([{ ...legacy, mirrors: Array.from({ length: 8 }, (_, index) => ({ ...mirror, id: String(index) })) }])).toThrow();
    expect(() => parseRoutes([{ ...legacy, mirrors: [{ ...mirror, key_storage: 'browser' }] }])).toThrow();
    const route = { id: 'youtube', is_connected: true, generation: 1, transport_state: 'connected', effective_mode: 'live', desired_delay_ms: 0, effective_delay_ms: 0, buffer: { fill_ms: 0, target_ms: 0, ready: false, degraded: false, size_bytes: 0 }, bytes_received: 0, bytes_sent: 0, mirrors: [{ id: 'm1', state: 'connected', key_set: true }] };
    const snapshot = { sequence: 1, mode: 'instant', effective_mode: 'live', is_connected: true, desired_delay_ms: 0, effective_delay_ms: 0, transition_in_progress: false, overlay_hidden: false, preferences: defaultPreferences };
    expect(parseStatus({ ...snapshot, routes: [route] }).routes[0].mirrors?.[0].state).toBe('connected');
    expect(() => parseStatus({ ...snapshot, routes: [{ ...route, mirrors: [{ id: 'm1', state: 'unknown', key_set: true }] }] })).toThrow();
  });
});
