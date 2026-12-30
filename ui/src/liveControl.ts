import { groupRoutes, routeStateKey } from './engineLogic';
import type { Command, Mode, RouteConfig, RouteStatus, Status } from './types';

export type LiveState = 'issue' | 'waiting' | 'mixed' | 'draining' | 'returning' | 'preparing' | 'delayed' | 'live';

/**
 * What the group controls act on, read once from the engine status: shared by the
 * dashboard and the OBS dock so both show the same effective delay and send the same
 * commands. Delays are in milliseconds; `actual` and `ready` are the minimum over the
 * connected outputs of the group.
 */
export type LiveSummary = {
  grouped: RouteStatus[];
  connected: RouteStatus[];
  /** First output of the group that is degraded, reconnecting or failing. */
  issue: RouteStatus | undefined;
  ready: number;
  actual: number;
  /** Connected outputs report different effective delays. */
  mixed: boolean;
  mode: Mode;
  target: number;
  preparing: boolean;
  disconnected: boolean;
  draining: boolean;
  drainRemainingMs: number;
  state: LiveState;
};

export function summarizeLive(status: Status | null, routes: RouteConfig[]): LiveSummary {
  const grouped = groupRoutes(status, routes);
  const connected = grouped.filter(route => route.is_connected);
  const issue = grouped.find(route => ['degraded', 'recovering', 'error'].includes(routeStateKey(route)));
  const ready = connected.length ? Math.min(...connected.map(route => route.buffer.fill_ms)) : 0;
  const actual = connected.length ? Math.min(...connected.map(route => route.effective_delay_ms)) : 0;
  const mixed = new Set(connected.map(route => route.effective_delay_ms)).size > 1;
  const target = status?.desired_delay_ms ?? 0;
  const preparing = !!status?.transition_in_progress || connected.some(route => routeStateKey(route) === 'preparing');
  const disconnected = !status || !connected.length;
  const drainingRoutes = connected.filter(route => route.draining);
  const draining = drainingRoutes.length > 0;
  const drainRemainingMs = drainingRoutes.length ? Math.max(...drainingRoutes.map(route => route.drain_remaining_ms ?? 0)) : 0;
  const state: LiveState = issue ? 'issue' : disconnected ? 'waiting' : draining ? 'draining' : mixed ? 'mixed' : preparing ? (target === 0 ? 'returning' : 'preparing') : actual > 0 ? 'delayed' : 'live';
  return { grouped, connected, issue, ready, actual, mixed, mode: status?.mode ?? 'instant', target, preparing, disconnected, draining, drainRemainingMs, state };
}

/** Command for a requested delay in seconds: 0 goes live; in Instant mode a delay longer than the recorded history is prepared first. */
export function delayCommand(seconds: number, live: Pick<LiveSummary, 'mode' | 'ready'>): Omit<Command, 'id'> {
  if (seconds === 0) return { action: 'go_live' };
  return { action: live.mode === 'instant' && seconds * 1000 > live.ready ? 'prepare_delay' : 'set_delay', delay_ms: seconds * 1000 };
}

/** Short label of the group state, as shown next to the effective delay. */
export function liveStateLabel(live: LiveSummary, t: (fr: string, en: string) => string): string {
  switch (live.state) {
    case 'issue': return live.issue?.buffer.degraded ? t('Dégradé', 'Degraded') : routeStateKey(live.issue) === 'recovering' ? t('Reconnexion', 'Reconnecting') : t('Erreur', 'Error');
    case 'waiting': return t('En attente', 'Waiting');
    case 'mixed': return t('États mixtes', 'Mixed states');
    case 'draining': return t('VIDAGE', 'DRAINING');
    case 'returning': return t('Retour au direct', 'Returning to live');
    case 'preparing': return t('Préparation', 'Preparing');
    case 'delayed': return t('Délai actif', 'Delay active');
    case 'live': return t('En direct', 'Live');
  }
}
