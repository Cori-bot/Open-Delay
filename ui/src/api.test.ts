import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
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
  it('AGY-I14: asks again for the engine address and session after a network failure (engine restarted elsewhere)', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(response({ token: 'old' })).mockRejectedValueOnce(new TypeError('Failed to fetch')).mockResolvedValueOnce(response({ token: 'fresh' })).mockResolvedValueOnce(response({ routes: [] }));
    vi.stubGlobal('fetch', fetcher);
    const { api } = await import('./api');
    await expect(api.routes()).rejects.toThrow('Failed to fetch');
    await api.routes();
    expect(String(fetcher.mock.calls[2][0])).toMatch(/\/api\/v1\/session$/);
    expect(fetcher.mock.calls[3][1].headers['X-OpenDelay-Token']).toBe('fresh');
  });
  it('AGY-I19: a failed engine restart forgets the cached address and session before the next call', async () => {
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
  it('F3: reads the route list with its configuration revision', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(response({ token: 'test' })).mockResolvedValueOnce(response({ routes: [], revision: 'abc' })));
    const { api } = await import('./api');
    expect(await api.routeList()).toEqual({ routes: [], revision: 'abc' });
  });
  it('U-I3: writes preferences conditionally and reapplies the edit after a conflict', async () => {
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
  it('U-I3: stops after repeated conflicts with a coded error, and stays unconditional for engines without a revision', async () => {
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
});
