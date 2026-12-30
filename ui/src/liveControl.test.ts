import { describe, expect, it } from 'vitest';
import { delayCommand, liveStateLabel, summarizeLive } from './liveControl';
import type { RouteConfig, RouteStatus, Status } from './types';
import { defaultPreferences } from './types';

const config = (id: string, include = true): RouteConfig => ({ id, name: id, platform: 'twitch', local_app: id, upstream_url: 'rtmp://example/app', enabled: true, include_in_group: include });
const route = (id: string, delay: number, extra: Partial<RouteStatus> = {}): RouteStatus => ({ id, is_connected: true, generation: 1, transport_state: 'connected', effective_mode: 'instant_delayed', desired_delay_ms: delay, effective_delay_ms: delay, buffer: { fill_ms: 60000, target_ms: 60000, ready: true, degraded: false, size_bytes: 1 }, bytes_received: 1, bytes_sent: 1, ...extra });
const status = (routes: RouteStatus[], extra: Partial<Status> = {}): Status => ({ sequence: 1, is_connected: true, mode: 'instant', effective_mode: 'instant_delayed', desired_delay_ms: 30000, effective_delay_ms: 30000, transition_in_progress: false, overlay_hidden: false, routes, preferences: defaultPreferences, ...extra });
const t = (fr: string) => fr;

describe('summarizeLive', () => {
  it('waits without a connected output', () => {
    const live = summarizeLive(null, []);
    expect(live.disconnected).toBe(true);
    expect(liveStateLabel(live, t)).toBe('En attente');
  });
  it('reads the minimum delay of the group and ignores routes outside it', () => {
    const live = summarizeLive(status([route('a', 30000), route('b', 15000), route('c', 5000)]), [config('a'), config('b'), config('c', false)]);
    expect(live.actual).toBe(15000);
    expect(live.mixed).toBe(true);
    expect(live.state).toBe('mixed');
  });
  it('reports a delayed group, then an issue first', () => {
    expect(summarizeLive(status([route('a', 30000)]), [config('a')]).state).toBe('delayed');
    const degraded = summarizeLive(status([route('a', 30000, { buffer: { fill_ms: 0, target_ms: 0, ready: false, degraded: true, size_bytes: 0 } })]), [config('a')]);
    expect(degraded.state).toBe('issue');
    expect(liveStateLabel(degraded, t)).toBe('Dégradé');
  });
  it('prioritizes draining and exposes the remaining countdown for grouped routes', () => {
    const live = summarizeLive(status([route('a', 30000, { draining: true, drain_remaining_ms: 4200 })]), [config('a')]);
    expect(live.state).toBe('draining');
    expect(live.draining).toBe(true);
    expect(live.drainRemainingMs).toBe(4200);
    expect(liveStateLabel(live, t)).toBe('VIDAGE');
    expect(summarizeLive(status([route('a', 30000, { draining: true })]), [config('a', false)]).draining).toBe(false);
  });
});

describe('delayCommand', () => {
  it('goes live at 0 and prepares a delay longer than the history in Instant mode', () => {
    expect(delayCommand(0, { mode: 'instant', ready: 0 })).toEqual({ action: 'go_live' });
    expect(delayCommand(30, { mode: 'instant', ready: 60000 })).toEqual({ action: 'set_delay', delay_ms: 30000 });
    expect(delayCommand(90, { mode: 'instant', ready: 60000 })).toEqual({ action: 'prepare_delay', delay_ms: 90000 });
    expect(delayCommand(90, { mode: 'overlay', ready: 0 })).toEqual({ action: 'set_delay', delay_ms: 90000 });
  });
});
