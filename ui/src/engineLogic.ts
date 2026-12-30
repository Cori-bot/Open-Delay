import { defaultAlerts } from './types';
import type { Command, CommandResult, Preferences, RouteConfig, RouteStatus, Status } from './types';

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

/**
 * True when the configured route list is stale compared with what the engine reports.
 * The configuration revision also covers fields the status omits (`local_app`,
 * `upstream_url`) when another session edits a route; older engines without a
 * revision fall back to comparing the fields the status carries.
 */
export function routesNeedRefresh(status: Status | null, routes: RouteConfig[], revision: string | null = null): boolean {
  if (!status) return false;
  if (status.routes_revision !== undefined) return status.routes_revision !== revision;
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
  const native = nativeProblem(cause);
  if (native) return native;
  if (cause instanceof TypeError) return problem('Moteur injoignable. Vérifiez qu’Open-Delay est lancé.', 'Engine unavailable. Check that Open-Delay is running.', 3);
  const reason = cause instanceof Error && 'reason' in cause && typeof cause.reason === 'string' ? cause.reason : undefined;
  if (reason === 'config_not_saved') return problem('La commande a été traitée, mais la configuration n’a pas pu être enregistrée.', 'The engine processed the command, but could not save the configuration.', 3);
  const status = cause instanceof Error && 'status' in cause && typeof cause.status === 'number' ? cause.status : undefined;
  if (status !== undefined) {
    if (reason === 'preferences_conflict') return problem('Les réglages ont été modifiés ailleurs pendant l’enregistrement. Ils ont été rechargés : vérifiez-les puis enregistrez de nouveau.', 'Settings were changed elsewhere while saving. They have been reloaded: check them and save again.');
    const known = reason && Object.hasOwn(reasons, reason) ? reasons[reason] : undefined;
    if (known) return problem(`Requête refusée : ${known.fr}.`, `Request refused: ${known.en}.`);
    const extra = detail(message);
    if (status === 400) return problem(`Requête refusée par le moteur${extra}.`, `The engine rejected the request${extra}.`);
    if (status === 401) return problem('Session locale expirée. Réessayez.', 'Local session expired. Try again.');
    if (status === 403) return problem('Accès refusé par le moteur local.', 'The local engine denied access.');
    if (status === 409) return problem(`Le moteur a refusé la modification${extra}.`, `The engine refused the change${extra}.`);
    // `invalid_route` / `invalid_preferences`; the engine message names the field.
    if (status === 422) return problem(`Valeur refusée par le moteur${extra}.`, `The engine rejected the value${extra}.`);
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
  entry_budget: { fr: 'capacité d’historique insuffisante (nombre de paquets)', en: 'history capacity too small (packet count)' },
  activation_failed: { fr: 'activation du délai impossible', en: 'the delay could not be activated' },
  buffer_not_ready: { fr: 'historique insuffisant', en: 'not enough history' },
  unknown_route: { fr: 'sortie inconnue', en: 'unknown output' },
  invalid_routes: { fr: 'sélection de sorties invalide', en: 'invalid output selection' },
  command_id_conflict: { fr: 'commande en double', en: 'duplicate command' },
  invalid_command_id: { fr: 'commande invalide', en: 'invalid command' },
  invalid_dump: { fr: 'durée de coupe invalide (1 à 600 s)', en: 'invalid cut length (1 to 600 s)' },
  dump_exceeds_delay: { fr: 'coupe plus longue que le délai effectif (utilisez Panique)', en: 'cut longer than the effective delay (use Panic)' },
  no_active_delay: { fr: 'aucun délai actif à couper', en: 'no active delay to cut' },
  transition_in_progress: { fr: 'bascule déjà en cours', en: 'transition already in progress' },
  // Configuration and engine refusals answered with 409/503.
  route_connected: { fr: 'la sortie est connectée, arrêtez son stream d’abord', en: 'the output is connected, stop its stream first' },
  stream_active: { fr: 'un stream est actif, arrêtez-le d’abord', en: 'a stream is active, stop it first' },
  routes_conflict: { fr: 'les sorties ont été modifiées ailleurs, rechargez-les', en: 'outputs were changed elsewhere, reload them' },
  shutting_down: { fr: 'le moteur local s’arrête', en: 'the local engine is stopping' },
};
type NativeCode = { code: string; message: string; subject?: string };
function isNativeCode(value: unknown): value is NativeCode {
  if (!value || typeof value !== 'object' || value instanceof Error) return false;
  const record = value as Record<string, unknown>;
  return typeof record.code === 'string' && typeof record.message === 'string' && (record.subject === undefined || record.subject === null || typeof record.subject === 'string');
}
/** Desktop (Tauri) diagnostics carry a stable `code`; the English `message` is only shown as a detail for unknown codes. */
const nativeTexts: Record<string, (subject: string, message: string) => Message> = {
  shortcut_unavailable: subject => ({ fr: `Raccourci ${subject} indisponible : il est peut-être déjà utilisé par une autre application.`, en: `Shortcut ${subject} unavailable: another application may already use it.` }),
  shortcut_reset_failed: () => ({ fr: 'Impossible de réinitialiser les raccourcis globaux. Redémarrez Open-Delay.', en: 'Cannot reset global shortcuts. Restart Open-Delay.' }),
  startup_registration_failed: () => ({ fr: 'Impossible de modifier le lancement avec Windows.', en: 'Cannot change the start with Windows setting.' }),
  configuration_recovered: (_, message) => ({ fr: `La configuration enregistrée était invalide ; des valeurs sûres ont été restaurées (${message}).`, en: `The saved configuration was invalid; safe values were restored (${message}).` }),
  configuration_route_disabled: () => ({ fr: 'Une sortie a été désactivée : son URL serveur semblait contenir une clé de stream. Gardez seulement l’URL du serveur ici et la clé dans son champ.', en: 'An output was disabled: its server URL looked like it contained a stream key. Keep only the server URL there and the key in its own field.' }),
  configuration_secret_unsaved: () => ({ fr: 'Un nouveau secret LAN a été généré mais n’a pas pu être enregistré.', en: 'A new LAN secret was generated but could not be saved.' }),
  configuration_save_failed: (_, message) => ({ fr: `La configuration corrigée n’a pas pu être enregistrée (${message}).`, en: `The corrected configuration could not be saved (${message}).` }),
  engine_unavailable: (_, message) => ({ fr: `Le moteur local n’a pas pu démarrer (${message}).`, en: `The local engine could not start (${message}).` }),
  stream_active: () => ({ fr: 'Arrêtez le stream avant de redémarrer le moteur local.', en: 'Stop the stream before restarting the local engine.' }),
  update_in_progress: () => ({ fr: 'Une mise à jour est en cours d’installation. Réessayez ensuite.', en: 'An update is being installed. Try again afterwards.' }),
  desktop_state_unavailable: () => ({ fr: 'État de l’application indisponible. Redémarrez Open-Delay.', en: 'Application state unavailable. Restart Open-Delay.' }),
  update_busy: () => ({ fr: 'Une opération de mise à jour est déjà en cours. Patientez.', en: 'An update operation is already running. Please wait.' }),
  updater_state_unavailable: () => ({ fr: 'État des mises à jour indisponible. Redémarrez Open-Delay.', en: 'Updater state unavailable. Restart Open-Delay.' }),
  update_notification_failed: () => ({ fr: 'Impossible d’informer la fenêtre de l’état de la mise à jour. Rouvrez la fenêtre.', en: 'Cannot notify the window of the update status. Reopen the window.' }),
  controller_unavailable: () => ({ fr: 'État du moteur local indisponible. Redémarrez Open-Delay.', en: 'The local engine state is unavailable. Restart Open-Delay.' }),
  invalid_alert_kind: () => ({ fr: 'Type de son d’alerte invalide.', en: 'Invalid alert sound type.' }),
  alert_sound_failed: () => ({ fr: 'Impossible de lire le son d’alerte sur cet ordinateur.', en: 'Cannot play the alert sound on this computer.' }),
};
export function nativeProblem(value: unknown): Problem | null {
  if (!isNativeCode(value)) return null;
  const text = Object.hasOwn(nativeTexts, value.code) ? nativeTexts[value.code](value.subject ?? '', value.message) : { fr: `Erreur de l’application de bureau (${value.message}).`, en: `Desktop application error (${value.message}).` };
  return problem(text.fr, text.en);
}
/** Problems from a `desktop-status` payload: coded `problems` first, plain `errors` from older desktop builds otherwise. */
export function nativeProblems(value: unknown): Problem[] {
  if (!value || typeof value !== 'object') throw new Error('Invalid desktop status');
  const record = value as Record<string, unknown>;
  if (Array.isArray(record.problems) && record.problems.every(isNativeCode)) return record.problems.map(entry => nativeProblem(entry) as Problem);
  if (Array.isArray(record.errors) && record.errors.every(entry => typeof entry === 'string')) return record.errors.map(entry => problem(entry, entry));
  throw new Error('Invalid desktop status');
}
export function joinProblems(problems: Problem[]): Problem | null {
  return problems.length ? problem(problems.map(item => item.fr).join(' · '), problems.map(item => item.en).join(' · '), Math.max(...problems.map(item => item.severity))) : null;
}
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
  for (const key of Object.keys(current) as (keyof Preferences)[]) {
    if (key !== 'hotkeys' && key !== 'alerts' && Object.hasOwn(draft, key)) result[key] = pick(draft[key], base[key], current[key]);
  }
  const hotkeys = { ...current.hotkeys } as Record<string, unknown>;
  for (const key of Object.keys(current.hotkeys) as (keyof Preferences['hotkeys'])[]) hotkeys[key] = pick(draft.hotkeys[key], base.hotkeys[key], current.hotkeys[key]);
  result.hotkeys = hotkeys;
  // Merge alerts subfield by subfield only when at least one snapshot carries alerts.
  if (base.alerts !== undefined || draft.alerts !== undefined || current.alerts !== undefined) {
    const baseAlerts = base.alerts ?? defaultAlerts;
    const draftAlerts = draft.alerts ?? defaultAlerts;
    const currentAlerts = current.alerts ?? defaultAlerts;
    result.alerts = {
      sound_on_hotkey: pick(draftAlerts.sound_on_hotkey, baseAlerts.sound_on_hotkey, currentAlerts.sound_on_hotkey),
      sound_on_incident: pick(draftAlerts.sound_on_incident, baseAlerts.sound_on_incident, currentAlerts.sound_on_incident),
      notify_on_incident: pick(draftAlerts.notify_on_incident, baseAlerts.notify_on_incident, currentAlerts.notify_on_incident),
    };
  }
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
/**
 * Status sequence guard: an older snapshot of the same engine never replaces a newer one.
 * UR4: a restarted engine counts again from 0 under a new `instance_id`; its statuses
 * are accepted even when the restart was too quick to be seen as offline.
 */
export function acceptsStatus(old: Status | null, next: Status, offline: boolean) {
  return offline || !old || next.sequence >= old.sequence
    || (!!next.instance_id && next.instance_id !== old.instance_id)
    || (!!next.endpoints && next.endpoints.api_base !== old.endpoints?.api_base);
}
export function uniqueRouteIdentity(routes: RouteConfig[], platform: string): string {
  const taken = new Set(routes.flatMap(route => [route.id, route.local_app]));
  if (!taken.has(platform)) return platform;
  let index = 2;
  while (taken.has(`${platform}-${index}`)) index += 1;
  return `${platform}-${index}`;
}

/** K6: why the dashboard "Cut" button is unavailable (null = enabled) and whether "Panic" applies. Mirrors the controller refusals. */
export type CutBlock = 'disconnected' | 'issue' | 'transition' | 'no_delay' | 'exceeds';
export function cutAvailability(connected: RouteStatus[], seconds: number): { dump: CutBlock | null; panic: boolean } {
  if (!connected.length) return { dump: 'disconnected', panic: false };
  const panic = connected.some(route => route.effective_delay_ms > 0 || route.desired_delay_ms > 0 || ['building_delay', 'transitioning'].includes(route.effective_mode));
  const states = connected.map(routeStateKey);
  const actual = Math.min(...connected.map(route => route.effective_delay_ms));
  const dump: CutBlock | null = states.some(state => ['degraded', 'recovering', 'error'].includes(state)) ? 'issue'
    : connected.some(route => route.effective_mode === 'transitioning') ? 'transition'
    : actual === 0 ? 'no_delay'
    : seconds * 1000 >= actual ? 'exceeds' : null;
  return { dump, panic };
}
/** Command bound to a shortcut in the current preferences (dock / browser; the desktop registers them globally). */
export function hotkeyCommand(binding: string, preferences: Preferences): Omit<Command, 'id'> | null {
  const keys = preferences.hotkeys;
  if (binding === keys.go_live) return { action: 'go_live' };
  if (binding === keys.panic) return { action: 'panic' };
  if (binding === keys.dump) return { action: 'dump', seconds: keys.dump_seconds ?? 5 };
  if (binding === keys.toggle_overlay) return { action: 'toggle_overlay' };
  if (binding === keys.custom_delay) return { action: 'prepare_delay', delay_ms: keys.custom_delay_ms };
  if (binding === keys.start_delay) return { action: 'prepare_delay', delay_ms: preferences.buffer_ms };
  return null;
}
