import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { defaultOverlay } from './overlay';
import { defaultPreferences } from './types';
function status(sequence: number) { return { sequence, mode: 'instant', effective_mode: 'live', is_connected: false, desired_delay_ms: 0, effective_delay_ms: 0, transition_in_progress: false, overlay_hidden: false, routes: [], preferences: defaultPreferences }; }
beforeEach(() => { vi.resetModules(); vi.stubGlobal('window', {}); vi.stubGlobal('location', { origin: 'http://127.0.0.1:49871' }); });
afterEach(() => vi.unstubAllGlobals());
function response(value: unknown, status = 200) { return new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } }); }
describe('engine API', () => {
  it('obtains a memory-only token and sends it as a header, never in the URL', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-session' })).mockResolvedValueOnce(response({ routes: [] }));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    expect(await api.routes()).toEqual([]);
    expect(fetcher.mock.calls[0][0]).toBe('http://127.0.0.1:49871/api/v1/session');
    expect(fetcher.mock.calls[1][1].headers['X-OpenDelay-Token']).toBe('test-session');
    expect(fetcher.mock.calls.every(call => !String(call[0]).includes('test-session'))).toBe(true);
  });
  it('preserves route refusals and returned status for partial commands', async () => {
    const result = { success: false, reason: 'partial_failure', message: 'Some routes refused', status: status(4), results: [{ route_id: 'custom', success: false, reason: 'buffer_not_ready' }] };
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(response({ token: 'test' })).mockResolvedValueOnce(response(result)));
    const { api } = await import('./api');
    expect(await api.command({ action: 'go_live' }, 'same-command-id')).toEqual(result);
  });
  it('reacquires the session after an unauthorized response without replaying the failed mutation', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'expired' })).mockResolvedValueOnce(response({ message: 'Expired' }, 401)).mockResolvedValueOnce(response({ token: 'fresh' })).mockResolvedValueOnce(response({ routes: [] }));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await expect(api.command({ action: 'go_live' })).rejects.toThrow('Expired');
    await api.routes();
    expect(fetcher.mock.calls.filter(call => String(call[0]).endsWith('/commands'))).toHaveLength(1);
    expect(fetcher.mock.calls[3][1].headers['X-OpenDelay-Token']).toBe('fresh');
  });
  it('asks again for the engine address and session after a network failure (engine restarted elsewhere)', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'old' })).mockRejectedValueOnce(new TypeError('Failed to fetch')).mockResolvedValueOnce(response({ token: 'fresh' })).mockResolvedValueOnce(response({ routes: [] }));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await expect(api.routes()).rejects.toThrow('Failed to fetch');
    await api.routes();
    expect(String(fetcher.mock.calls[2][0])).toMatch(/\/api\/v1\/session$/);
    expect(fetcher.mock.calls[3][1].headers['X-OpenDelay-Token']).toBe('fresh');
  });
  it('a failed engine restart forgets the cached address and session before the next call', async () => {
    let base = 'http://127.0.0.1:49871';
    const invoke = vi.fn(async (command: string) => {
      if (command === 'service_info') return { api_base: base };
      if (command === 'retry_service') { base = 'http://127.0.0.1:50001'; throw new Error('port in use'); }
      throw new Error(command);
    });
    vi.doMock('@tauri-apps/api/core', () => ({ invoke }));
    vi.stubGlobal('window', { __TAURI_INTERNALS__: {} });
    const fetcher = vi.fn(async (input: string, _init?: RequestInit) => response(String(input).endsWith('/session') ? { token: String(input).includes('50001') ? 'fresh' : 'old' } : { routes: [] }));
    vi.stubGlobal('fetch', fetcher);
    const { api, retryService } = await import('./api');
    await api.routes();
    await expect(retryService(0, 0)).rejects.toThrow('port in use');
    await api.routes();
    const after = fetcher.mock.calls.slice(2);
    expect(after.map(call => String(call[0]))).toEqual(['http://127.0.0.1:50001/api/v1/session', 'http://127.0.0.1:50001/api/v1/routes']);
    expect((after[1][1] as { headers: Record<string, string> }).headers['X-OpenDelay-Token']).toBe('fresh');
    vi.doUnmock('@tauri-apps/api/core');
  });
  it('parses status events split across chunks and CRLF boundaries', async () => {
    const encoder = new TextEncoder();
    const encoded = JSON.stringify(status(7));
    const stream = new ReadableStream({ start(controller) { for (const text of ['event: status\r', `\ndata: ${encoded.slice(0, 12)}`, `${encoded.slice(12)}\r\n\r`, '\n']) controller.enqueue(encoder.encode(text)); controller.close(); } });
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(response({ token: 'test' })).mockResolvedValueOnce(new Response(stream, { headers: { 'Content-Type': 'text/event-stream' } })));
    const { statusEvents } = await import('./api'); const receive = vi.fn();
    await expect(statusEvents(new AbortController().signal, receive)).rejects.toThrow('Status event stream closed');
    expect(receive).toHaveBeenCalledExactlyOnceWith(status(7));
  });
  it('rejects malformed successful status responses instead of rendering unchecked data', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(response({ token: 'test' })).mockResolvedValueOnce(response({ sequence: 3, routes: null })));
    const { api } = await import('./api');
    await expect(api.status()).rejects.toThrow('Invalid status response');
  });
  it('reads the route list with its configuration revision', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(response({ token: 'test' })).mockResolvedValueOnce(response({ routes: [], revision: 'abc' })));
    const { api } = await import('./api');
    expect(await api.routeList()).toEqual({ routes: [], revision: 'abc' });
  });
  it('discovers OBS and online servers only through authenticated POSTs and caps probes at 16 URLs', async () => {
    const discovery = { servers: [{ name: 'Auto', url: 'rtmps://ingest.example/app' }], active_url: 'rtmps://ingest.example/app' };
    const probe = { results: [{ url: 'rtmps://ingest.example/app', rtt_ms: 21.5 }], recommended_url: 'rtmps://ingest.example/app' };
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response(discovery)).mockResolvedValueOnce(response(probe));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    expect(await api.discoverServers('twitch', false)).toEqual(discovery);
    const urls = Array.from({ length: 20 }, (_, index) => `rtmps://server-${index}.example/app`);
    expect(await api.probeServers(urls)).toEqual(probe);
    expect(fetcher.mock.calls[1][0]).toBe('http://127.0.0.1:49871/api/v1/servers/discover');
    expect(fetcher.mock.calls[1][1].method).toBe('POST');
    expect(fetcher.mock.calls[1][1].headers['X-OpenDelay-Token']).toBe('test-token');
    expect(JSON.parse(fetcher.mock.calls[1][1].body)).toEqual({ platform: 'twitch', online: false });
    expect(JSON.parse(fetcher.mock.calls[2][1].body).urls).toEqual(urls.slice(0, 16));
  });
  it('stores and deletes mirror keys only through authenticated route key endpoints', async () => {
    const secret = 'never-in-route-or-url';
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response({ success: true })).mockResolvedValueOnce(response({ success: true }));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await api.setMirrorKey('route/a', 'mirror 1', secret);
    await api.deleteMirrorKey('route/a', 'mirror 1');
    const saveCall = fetcher.mock.calls[1];
    expect(saveCall[0]).toBe('http://127.0.0.1:49871/api/v1/routes/route%2Fa/mirrors/mirror%201/key');
    expect(saveCall[1].method).toBe('POST');
    expect(saveCall[1].headers['X-OpenDelay-Token']).toBe('test-token');
    expect(JSON.parse(saveCall[1].body)).toEqual({ key: secret });
    expect(String(saveCall[0])).not.toContain(secret);
    expect(fetcher.mock.calls[2][1].method).toBe('DELETE');
  });
  it('rejects malformed or oversized probe responses', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response({ results: Array.from({ length: 17 }, () => ({ url: 'rtmps://a.example/app', rtt_ms: 1 })), recommended_url: null }));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await expect(api.probeServers([])).rejects.toThrow('Invalid server probe');
  });
  it('writes preferences conditionally and reapplies the edit after a conflict', async () => {
    const etag = (value: unknown, tag: string) => new Response(JSON.stringify(value), { headers: { 'Content-Type': 'application/json', ETag: `"${tag}"` } });
    const elsewhere = { ...defaultPreferences, buffer_ms: 30000 };
    const fetcher = vi.fn()
      .mockResolvedValueOnce(response({ token: 'test' }))
      .mockResolvedValueOnce(etag(defaultPreferences, 'r1'))
      .mockResolvedValueOnce(response({ success: false, reason: 'preferences_conflict', revision: 'r2', message: 'stale' }, 409))
      .mockResolvedValueOnce(etag(elsewhere, 'r2'))
      .mockResolvedValueOnce(response({ success: true, restart_required: false, revision: 'r3', preferences: { ...elsewhere, language: 'en' } }));
    vi.stubGlobal('fetch', fetcher);
    const { editPreferences } = await import('./api');
    const saved = await editPreferences(current => ({ ...current, language: 'en' }));
    expect(saved.preferences).toEqual({ ...elsewhere, language: 'en' });
    const posts = fetcher.mock.calls.filter(call => call[1]?.method === 'POST');
    expect(posts.map(call => call[1].headers['If-Match'])).toEqual(['"r1"', '"r2"']);
    // The retry keeps the value changed elsewhere and only reapplies the edited field.
    expect(JSON.parse(posts[1][1].body)).toEqual({ ...elsewhere, language: 'en' });
  });
  it('stops after repeated conflicts with a coded error, and stays unconditional for engines without a revision', async () => {
    const conflict = () => response({ success: false, reason: 'preferences_conflict', message: 'stale' }, 409);
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test' }));
    for (let attempt = 0; attempt < 3; attempt++) fetcher.mockResolvedValueOnce(new Response(JSON.stringify(defaultPreferences), { headers: { ETag: `"r${attempt}"` } })).mockResolvedValueOnce(conflict());
    vi.stubGlobal('fetch', fetcher);
    const { editPreferences } = await import('./api');
    await expect(editPreferences(current => current)).rejects.toMatchObject({ status: 409, reason: 'preferences_conflict' });
    vi.resetModules();
    const legacy = vi.fn().mockResolvedValueOnce(response({ token: 'test' })).mockResolvedValueOnce(response(defaultPreferences)).mockResolvedValueOnce(response({ success: true, restart_required: false, preferences: defaultPreferences }));
    vi.stubGlobal('fetch', legacy);
    const fresh = await import('./api');
    await fresh.editPreferences(current => current);
    expect(legacy.mock.calls[2][1].headers['If-Match']).toBeUndefined();
  });
  it('does not deliver structurally invalid SSE events to React', async () => {
    const stream = new ReadableStream({ start(controller) { controller.enqueue(new TextEncoder().encode('event: status\ndata: {"sequence":2}\n\n')); controller.close(); } });
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(response({ token: 'test' })).mockResolvedValueOnce(new Response(stream)));
    const { statusEvents } = await import('./api'); const receive = vi.fn();
    await expect(statusEvents(new AbortController().signal, receive)).rejects.toThrow('Invalid status response');
    expect(receive).not.toHaveBeenCalled();
  });
  it('exports a settings backup with GET and the session token header', async () => {
    const route = { id: 'twitch', name: 'Twitch', platform: 'twitch', local_app: 'twitch', upstream_url: 'rtmps://ingest.global-contribute.live-video.net/app', enabled: true, include_in_group: true, mirrors: [] };
    const backup = { schema_version: 1, app: 'Open-Delay', version: '0.2.0', preferences: defaultPreferences, routes: [route], overlay: defaultOverlay };
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response(backup));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    expect(await api.exportBackup()).toEqual(backup);
    expect(fetcher.mock.calls[1][0]).toBe('http://127.0.0.1:49871/api/v1/backup/export');
    expect(fetcher.mock.calls[1][1].method).toBe('GET');
    expect(fetcher.mock.calls[1][1].headers['X-OpenDelay-Token']).toBe('test-token');
  });
  it('rejects malformed backup export payloads', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response({ schema_version: 2, app: 'Open-Delay', version: '0.2.0', preferences: defaultPreferences, routes: [], overlay: null }));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await expect(api.exportBackup()).rejects.toThrow('Invalid backup response');
  });
  it('imports a settings backup with POST, token header and parses the response', async () => {
    const route = { id: 'youtube', name: 'YouTube', platform: 'youtube', local_app: 'youtube', upstream_url: 'rtmps://a.rtmps.youtube.com:443/live2', enabled: true, include_in_group: true, mirrors: [] };
    const payload = { schema_version: 1, app: 'Open-Delay', version: '0.2.0', preferences: defaultPreferences, routes: [route], overlay: null };
    const result = { success: true, restart_required: true, preferences: defaultPreferences, routes: [route] };
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response(result));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    expect(await api.importBackup(payload)).toEqual(result);
    expect(fetcher.mock.calls[1][0]).toBe('http://127.0.0.1:49871/api/v1/backup/import');
    expect(fetcher.mock.calls[1][1].method).toBe('POST');
    expect(fetcher.mock.calls[1][1].headers['X-OpenDelay-Token']).toBe('test-token');
    expect(JSON.parse(fetcher.mock.calls[1][1].body)).toEqual(payload);
  });
  it('translates invalid_backup 422 responses when importing a backup', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response({ reason: 'invalid_backup', message: 'bad schema' }, 422));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await expect(api.importBackup({ schema_version: 99 })).rejects.toMatchObject({
      status: 422,
      reason: 'invalid_backup',
      message: 'sauvegarde invalide ou incompatible / invalid or incompatible backup',
    });
  });
  it('resets all data with POST, empty object body and token header', async () => {
    const result = { success: true, restart_required: true, secrets_cleared: 2 };
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response(result));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    expect(await api.resetAll()).toEqual(result);
    expect(fetcher.mock.calls[1][0]).toBe('http://127.0.0.1:49871/api/v1/reset');
    expect(fetcher.mock.calls[1][1].method).toBe('POST');
    expect(fetcher.mock.calls[1][1].headers['X-OpenDelay-Token']).toBe('test-token');
    expect(fetcher.mock.calls[1][1].body).toBe('{}');
  });
  it('loads and validates stream summaries with GET and the session token header', async () => {
    const summary = {
      schema_version: 1,
      started_at: '2026-12-30T11:00:00Z',
      ended_at: '2026-12-30T11:15:00Z',
      duration_ms: 900000,
      active: false,
      peak_delay_ms: 30000,
      dump_count: 1,
      panic_count: 0,
      incident_count: 2,
      routes: [
        {
          id: 'twitch',
          name: 'Twitch',
          platform: 'twitch',
          connected_ms: 895000,
          bytes_received: 52428800,
          bytes_sent: 51380224,
          peak_delay_ms: 30000,
          incidents: 1,
          ended_with_error: false,
        },
      ],
      timeline: [
        { at: '2026-12-30T11:00:00Z', offset_ms: 0, kind: 'started' },
        { at: '2026-12-30T11:02:00Z', offset_ms: 120000, kind: 'delay_changed', delay_ms: 30000 },
        { at: '2026-12-30T11:05:00Z', offset_ms: 300000, kind: 'dump', seconds: 5, detail: 'Manual cut' },
      ],
    };
    const payload = { active: null, last: summary };
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response(payload));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    expect(await api.summary()).toEqual(payload);
    expect(fetcher.mock.calls[1][0]).toBe('http://127.0.0.1:49871/api/v1/summary');
    expect(fetcher.mock.calls[1][1].method).toBe('GET');
    expect(fetcher.mock.calls[1][1].headers['X-OpenDelay-Token']).toBe('test-token');
  });
  it('rejects malformed stream summary payloads', async () => {
    const invalidEvent = {
      active: null,
      last: {
        schema_version: 1,
        started_at: '2026-12-30T11:00:00Z',
        ended_at: '2026-12-30T11:10:00Z',
        duration_ms: 600000,
        active: false,
        peak_delay_ms: 30000,
        dump_count: 0,
        panic_count: 0,
        incident_count: 0,
        routes: [],
        timeline: [{ at: '2026-12-30T11:00:00Z', offset_ms: 0, kind: 'unknown_kind' }],
      },
    };
    const invalidSchema = {
      active: null,
      last: {
        ...invalidEvent.last,
        schema_version: 2,
        timeline: [],
      },
    };
    const negativeMetric = {
      active: null,
      last: {
        ...invalidEvent.last,
        duration_ms: -1,
        timeline: [],
      },
    };
    const fetcher = vi.fn()
      .mockResolvedValueOnce(response({ token: 'test-token' }))
      .mockResolvedValueOnce(response(invalidEvent))
      .mockResolvedValueOnce(response(invalidSchema))
      .mockResolvedValueOnce(response(negativeMetric));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await expect(api.summary()).rejects.toThrow('Invalid summary response');
    await expect(api.summary()).rejects.toThrow('Invalid summary response');
    await expect(api.summary()).rejects.toThrow('Invalid summary response');
  });
  it('loads and validates the support report with GET and the session token header', async () => {
    const payload = { generated_at: '2026-12-30T12:00:00Z', report: 'Open-Delay diagnostic report' };
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'test-token' })).mockResolvedValueOnce(response(payload));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    expect(await api.supportReport()).toEqual(payload);
    expect(fetcher.mock.calls[1][0]).toBe('http://127.0.0.1:49871/api/v1/support-report');
    expect(fetcher.mock.calls[1][1].method).toBe('GET');
    expect(fetcher.mock.calls[1][1].headers['X-OpenDelay-Token']).toBe('test-token');
  });
  it('rejects malformed support report payloads', async () => {
    const fetcher = vi.fn()
      .mockResolvedValueOnce(response({ token: 'test-token' }))
      .mockResolvedValueOnce(response({ generated_at: '', report: 'missing timestamp' }))
      .mockResolvedValueOnce(response({ generated_at: '2026-12-30T12:00:00Z', report: 42 }));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await expect(api.supportReport()).rejects.toThrow('Invalid support report response');
    await expect(api.supportReport()).rejects.toThrow('Invalid support report response');
  });
  it('invokes test_alert_sound with hotkey and incident in desktop mode', async () => {
    const invoke = vi.fn(async () => undefined);
    vi.doMock('@tauri-apps/api/core', () => ({ invoke }));
    vi.stubGlobal('window', { __TAURI_INTERNALS__: {} });
    const { testAlertSound } = await import('./api');
    await testAlertSound('hotkey');
    await testAlertSound('incident');
    expect(invoke.mock.calls).toEqual([
      ['test_alert_sound', { kind: 'hotkey' }],
      ['test_alert_sound', { kind: 'incident' }],
    ]);
    vi.doUnmock('@tauri-apps/api/core');
  });
  it('rejects testAlertSound with ApiError 409 outside desktop mode', async () => {
    const { ApiError, testAlertSound } = await import('./api');
    await expect(testAlertSound('hotkey')).rejects.toBeInstanceOf(ApiError);
    await expect(testAlertSound('incident')).rejects.toMatchObject({ status: 409 });
  });
});
