import type { CommandResult, Preferences, RouteConfig, RouteStatus, Status } from './types';

/** A user-facing message kept in both languages so it can follow a later language switch. */
export type Message = { fr: string; en: string };
/** Higher severity wins when several recent commands fail: 3 transport/uncertain, 2 refusal. */
export type Problem = Message & { severity: number };

const problem = (fr: string, en: string, severity = 2): Problem => ({ fr, en, severity });

/** Group controls target enabled routes included in the group; K4 status flags are authoritative. */
export function groupRoutes(status: Status | null, routes: RouteConfig[]): RouteStatus[] {
  return (status?.routes ?? []).filter(route => {
    const config = routes.find(item => item.id === route.id);
    return (route.enabled ?? config?.enabled ?? false) && (route.include_in_group ?? config?.include_in_group ?? false);
  });
}

/** True when the configured route list is stale compared with what the engine reports. */
export function routesNeedRefresh(status: Status | null, routes: RouteConfig[]): boolean {
  if (!status) return false;
  if (status.routes.length !== routes.length) return true;
  return status.routes.some(route => {
    const config = routes.find(item => item.id === route.id);
    if (!config) return true;
    return (route.enabled !== undefined && route.enabled !== config.enabled)
      || (route.include_in_group !== undefined && route.include_in_group !== config.include_in_group)
      || (route.name !== undefined && route.name !== config.name)
      || (route.platform !== undefined && route.platform !== config.platform);
  });
}

const textInputTypes = new Set(['', 'text', 'search', 'email', 'url', 'tel', 'password', 'number', 'date', 'datetime-local', 'month', 'time', 'week']);
function isTextEntry(target: EventTarget | null): boolean {
  if (!target || typeof target !== 'object') return false;
  const element = target as { tagName?: string; type?: string; isContentEditable?: boolean };
  if (element.isContentEditable) return true;
  if (element.tagName === 'TEXTAREA') return true;
  return element.tagName === 'INPUT' && textInputTypes.has(String(element.type ?? 'text').toLowerCase());
}
/** Shortcuts work after clicking a button; only plain keys typed into a text field are left alone. */
export function shouldHandleHotkey(event: KeyboardEvent): boolean {
  if (event.repeat || event.defaultPrevented || event.isComposing) return false;
  if (event.ctrlKey || event.altKey || event.metaKey || /^F\d{1,2}$/.test(event.key)) return true;
  return !isTextEntry(event.target);
}
export function hotkeyBinding(event: Pick<KeyboardEvent, 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey' | 'key'>): string {
  return [event.ctrlKey ? 'Ctrl' : '', event.altKey ? 'Alt' : '', event.shiftKey ? 'Shift' : '', event.metaKey ? 'Meta' : '', event.key.length === 1 ? event.key.toUpperCase() : event.key].filter(Boolean).join('+');
}

function errorName(cause: unknown) { return cause && typeof cause === 'object' && 'name' in cause ? String((cause as { name: unknown }).name) : ''; }
function detail(message: string) { return message && !/^HTTP \d+$/.test(message) ? ` (${message})` : ''; }
/** Map transport, HTTP and parsing failures to explanations instead of raw exception text. */
export function describeError(cause: unknown, options: { command?: boolean } = {}): Problem {
  const name = errorName(cause);
  const message = cause instanceof Error ? cause.message : typeof cause === 'string' ? cause : '';
  if (name === 'TimeoutError' || /timed out/i.test(message)) return options.command
    ? problem('Résultat incertain : le moteur n’a pas répondu à temps. Vérifiez le délai effectif.', 'Uncertain result: the engine did not answer in time. Check the effective delay.', 3)
    : problem('Le moteur local ne répond pas.', 'The local engine is not responding.', 3);
  if (name === 'AbortError') return problem('Requête annulée.', 'Request cancelled.', 1);
  if (cause instanceof TypeError) return problem('Moteur injoignable. Vérifiez qu’Open-Delay est lancé.', 'Engine unavailable. Check that Open-Delay is running.', 3);
  const reason = cause instanceof Error && 'reason' in cause && typeof cause.reason === 'string' ? cause.reason : undefined;
  if (reason === 'config_not_saved') return problem('La commande a été traitée, mais la configuration n’a pas pu être enregistrée.', 'The engine processed the command, but could not save the configuration.', 3);
  const status = cause instanceof Error && 'status' in cause && typeof cause.status === 'number' ? cause.status : undefined;
  if (status !== undefined) {
    const known = reason && Object.hasOwn(reasons, reason) ? reasons[reason] : undefined;
    if (known) return problem(`Requête refusée : ${known.fr}.`, `Request refused: ${known.en}.`);
    const extra = detail(message);
    if (status === 400) return problem(`Requête refusée par le moteur${extra}.`, `The engine rejected the request${extra}.`);
    if (status === 401) return problem('Session locale expirée. Réessayez.', 'Local session expired. Try again.');
    if (status === 403) return problem('Accès refusé par le moteur local.', 'The local engine denied access.');
    if (status === 409) return problem(`Le moteur a refusé la modification${extra}.`, `The engine refused the change${extra}.`);
    if (status === 429) return problem('Trop de requêtes. Patientez un instant.', 'Too many requests. Wait a moment.');
    if (status === 502) return problem('Réponse invalide du moteur local.', 'Invalid response from the local engine.');
    if (status === 503) return problem(`Moteur indisponible${extra}.`, `Engine unavailable${extra}.`, 3);
    if (status >= 500) return problem(`Erreur interne du moteur${extra}.`, `Internal engine error${extra}.`);
    return problem(`Erreur du moteur (HTTP ${status}).`, `Engine error (HTTP ${status}).`);
  }
  return problem('Action impossible. Réessayez.', 'Action failed. Try again.');
}

const reasons: Record<string, Message> = {
  stream_disconnected: { fr: 'aucune sortie connectée', en: 'no connected output' },
  invalid_delay: { fr: 'délai invalide (0 à 600 s)', en: 'invalid delay (0 to 600 s)' },
  recovering: { fr: 'reconnexion en cours', en: 'reconnecting' },
  buffer_degraded: { fr: 'historique dégradé', en: 'degraded history' },
  byte_budget: { fr: 'budget disque insuffisant', en: 'disk budget too small' },
  buffer_not_ready: { fr: 'historique insuffisant', en: 'not enough history' },
  unknown_route: { fr: 'sortie inconnue', en: 'unknown output' },
  invalid_routes: { fr: 'sélection de sorties invalide', en: 'invalid output selection' },
  command_id_conflict: { fr: 'commande en double', en: 'duplicate command' },
  invalid_command_id: { fr: 'commande invalide', en: 'invalid command' },
};
const reasonText = (reason: string | null | undefined): Message => reason && Object.hasOwn(reasons, reason) ? reasons[reason] : { fr: 'refusée', en: 'refused' };
/** A refused command always yields a readable message, including each refusing output. */
export function commandProblem(result: CommandResult): Problem | null {
  if (result.success) return null;
  const refusals = (result.results ?? []).filter(route => !route.success);
  const headline: Message = result.reason === 'partial_failure' || (!result.reason && refusals.length)
    ? { fr: 'Certaines sorties ont refusé la commande', en: 'Some outputs refused the command' }
    : result.reason && Object.hasOwn(reasons, result.reason)
      ? { fr: `Commande refusée : ${reasons[result.reason].fr}`, en: `Command refused: ${reasons[result.reason].en}` }
      : result.message ? { fr: `Commande refusée (${result.message})`, en: `Command refused (${result.message})` } : { fr: 'Commande refusée par le moteur', en: 'The engine refused the command' };
  const routes = refusals.map(route => ({ fr: `${route.route_id} : ${reasonText(route.reason).fr}`, en: `${route.route_id}: ${reasonText(route.reason).en}` }));
  return problem([headline.fr, ...routes.map(route => route.fr)].join(' · '), [headline.en, ...routes.map(route => route.en)].join(' · '));
}
export function mergeProblem(previous: Problem | null, next: Problem | null): Problem | null {
  if (!previous) return next;
  if (!next) return previous;
  return next.severity >= previous.severity ? next : previous;
}

/** Keep the fields the user edited and take every other field from the engine's current preferences. */
export function rebasePreferences(base: Preferences, draft: Preferences, current: Preferences): Preferences {
  const pick = <T,>(edited: T, original: T, latest: T) => JSON.stringify(edited) === JSON.stringify(original) ? latest : edited;
  const result = { ...current } as Record<string, unknown>;
  for (const key of Object.keys(current) as (keyof Preferences)[]) if (key !== 'hotkeys' && Object.hasOwn(draft, key)) result[key] = pick(draft[key], base[key], current[key]);
  const hotkeys = { ...current.hotkeys } as Record<string, unknown>;
  for (const key of Object.keys(current.hotkeys) as (keyof Preferences['hotkeys'])[]) hotkeys[key] = pick(draft.hotkeys[key], base.hotkeys[key], current.hotkeys[key]);
  result.hotkeys = hotkeys;
  return result as Preferences;
}
export function bufferOptions(value: number) {
  const seconds = [15, 30, 45, 60, 90, 120, 180, 240, 300, 600];
  if (!seconds.includes(value / 1000)) seconds.push(value / 1000);
  return seconds.sort((a, b) => a - b).map(item => ({ value: String(item * 1000), label: `${item} s` }));
}

export type RouteStateKey = 'waiting' | 'degraded' | 'recovering' | 'error' | 'preparing' | 'delayed' | 'live';
/** States follow controller.rs: transport connected/recovering/error/disconnected; modes live/building_delay/transitioning/(instant_)delayed/degraded. */
export function routeStateKey(route: RouteStatus | undefined): RouteStateKey {
  if (!route) return 'waiting';
  if (route.buffer.degraded || route.effective_mode === 'degraded') return 'degraded';
  if (route.transport_state === 'recovering' || route.recovery === 'retrying') return 'recovering';
  if (route.transport_state === 'error' || route.error) return 'error';
  if (!route.is_connected) return 'waiting';
  if (route.effective_mode === 'building_delay' || route.effective_mode === 'transitioning') return 'preparing';
  return route.effective_delay_ms > 0 ? 'delayed' : 'live';
}
export function isChosenDelay({ value, actual, mixed, preparing, disconnected, issue }: { value: number; actual: number; mixed: boolean; preparing: boolean; disconnected: boolean; issue: boolean }) {
  return !mixed && !preparing && !disconnected && !issue && actual === value * 1000;
}
export function nextBackoff(attempt: number) { return Math.min(30000, 1000 * 2 ** attempt); }
export function uniqueRouteIdentity(routes: RouteConfig[], platform: string): string {
  const taken = new Set(routes.flatMap(route => [route.id, route.local_app]));
  if (!taken.has(platform)) return platform;
  let index = 2;
  while (taken.has(`${platform}-${index}`)) index += 1;
  return `${platform}-${index}`;
}
