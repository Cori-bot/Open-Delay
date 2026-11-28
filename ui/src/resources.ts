import type { Language } from './types';

/** `POST /api/v1/twitch/ingests` (C-7): servers in Twitch's order, `rtmps_url` without the stream key. */
export type TwitchIngest = { name: string; url_template: string; rtmps_url: string; priority: number; default: boolean };
export type TwitchIngests = { source: string; cached: boolean; ingests: TwitchIngest[] };
/** `GET /api/v1/metrics` (C-8): `null` parts were not measured and are not shown. */
export type ProcessUsage = { cpu_percent: number | null; cpu_window_ms: number | null; logical_cores: number; working_set_bytes: number };
export type HistoryUsage = { used_bytes: number; capacity_bytes: number; write_queue_bytes: number; write_queue_limit_bytes: number };
export type Metrics = { process: ProcessUsage | null; history: HistoryUsage | null };

type RecordValue = Record<string, unknown>;
const object = (value: unknown): value is RecordValue => value !== null && typeof value === 'object' && !Array.isArray(value);
const count = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
const invalid = (label: string): never => { throw new Error(`Invalid ${label} response from the local engine`); };

/** Same rule as the route form: RTMP(S), host, no credentials, query or fragment. */
export function isServerUrl(value: string) {
  try {
    const url = new URL(value);
    return ['rtmp:', 'rtmps:'].includes(url.protocol) && !!url.hostname && !url.username && !url.password && !url.search && !url.hash;
  } catch { return false; }
}

/** SR5 (AGY-m10): only RTMPS servers are offered; a clear-text `rtmp://` entry is dropped. */
export function parseTwitchIngests(value: unknown): TwitchIngests {
  if (!object(value) || typeof value.source !== 'string' || typeof value.cached !== 'boolean' || !Array.isArray(value.ingests) || value.ingests.length > 200) return invalid('Twitch');
  const ingests = value.ingests.filter((item): item is TwitchIngest => object(item) && typeof item.name === 'string' && item.name.length > 0 && item.name.length <= 80
    && typeof item.url_template === 'string' && typeof item.rtmps_url === 'string' && item.rtmps_url.length <= 512 && item.rtmps_url.startsWith('rtmps://') && isServerUrl(item.rtmps_url)
    && typeof item.priority === 'number' && Number.isFinite(item.priority) && typeof item.default === 'boolean');
  if (!ingests.length) return invalid('Twitch');
  return { source: value.source, cached: value.cached, ingests };
}

export function parseMetrics(value: unknown): Metrics {
  if (!object(value)) return invalid('metrics');
  const { process, history } = value;
  const cpu = object(process) ? process.cpu_percent : undefined;
  const okProcess = object(process) && count(process.working_set_bytes) && process.working_set_bytes > 0 && count(process.logical_cores)
    && (cpu === null || typeof cpu === 'number' && Number.isFinite(cpu) && cpu >= 0 && cpu <= 100)
    && (process.cpu_window_ms === null || count(process.cpu_window_ms));
  const okHistory = object(history) && ['used_bytes', 'capacity_bytes', 'write_queue_bytes', 'write_queue_limit_bytes'].every(key => count(history[key])) && (history.capacity_bytes as number) > 0;
  if (process !== null && !okProcess || history !== null && !okHistory) return invalid('metrics');
  return { process: okProcess ? process as ProcessUsage : null, history: okHistory ? history as HistoryUsage : null };
}

const units = { fr: ['o', 'Ko', 'Mo', 'Go', 'To'], en: ['B', 'KB', 'MB', 'GB', 'TB'] };
const number = (value: number, lang: Language, digits: number) => new Intl.NumberFormat(lang === 'fr' ? 'fr-FR' : 'en-US', { maximumFractionDigits: digits, minimumFractionDigits: 0 }).format(value);
/** Binary steps (as Windows shows sizes); one decimal below 10 units. */
function scale(bytes: number) { let unit = 0; let value = bytes; while (value >= 1024 && unit < 4) { value /= 1024; unit++; } return { value, unit }; }
export function formatSize(bytes: number, lang: Language, unit = scale(bytes).unit) {
  const value = bytes / 1024 ** unit;
  return `${number(value, lang, value < 10 && unit > 0 ? 1 : 0)} ${units[lang][unit]}`;
}

/** Parts of the dashboard line, e.g. `CPU 0,3 %`, `RAM 14 Mo`, `Historique 1,2/2 Go`; only measured values. */
/** UR5: delay before the next `/metrics` read, doubled after each consecutive failure (2 s → 30 s). */
export function metricsDelay(failures: number) { return Math.min(30000, 2000 * 2 ** failures); }
export function metricsParts(metrics: Metrics | null, lang: Language): string[] {
  if (!metrics) return [];
  const parts: string[] = [];
  const { process, history } = metrics;
  if (process?.cpu_percent !== null && process?.cpu_percent !== undefined) {
    const cpu = number(process.cpu_percent, lang, process.cpu_percent < 10 ? 1 : 0);
    parts.push(lang === 'fr' ? `CPU ${cpu} %` : `CPU ${cpu}%`);
  }
  if (process) parts.push(`RAM ${formatSize(process.working_set_bytes, lang)}`);
  if (history) {
    const unit = scale(history.capacity_bytes).unit;
    const used = formatSize(history.used_bytes, lang, unit).split(' ')[0];
    parts.push(`${lang === 'fr' ? 'Historique' : 'History'} ${used}/${formatSize(history.capacity_bytes, lang, unit)}`);
    if (history.write_queue_bytes > 0) parts.push(`${lang === 'fr' ? 'File d’écriture' : 'Write queue'} ${formatSize(history.write_queue_bytes, lang)}`);
  }
  return parts;
}

/** Error text of a failed Twitch list request, by engine `reason`. */
export function twitchErrorText(reason: string | undefined, status: number | undefined): { fr: string; en: string } {
  switch (reason) {
    case 'twitch_unreachable': return { fr: 'Twitch est injoignable. Vérifiez la connexion Internet, ou saisissez l’adresse du serveur à la main.', en: 'Twitch cannot be reached. Check the internet connection, or type the server address by hand.' };
    case 'twitch_timeout': return { fr: 'Twitch n’a pas répondu à temps. Réessayez, ou saisissez l’adresse du serveur à la main.', en: 'Twitch did not answer in time. Try again, or type the server address by hand.' };
    case 'twitch_http_error': return { fr: 'Twitch a refusé la demande. Réessayez plus tard.', en: 'Twitch refused the request. Try again later.' };
    case 'twitch_response_too_large':
    case 'twitch_invalid_response': return { fr: 'La réponse de Twitch est illisible. Saisissez l’adresse du serveur à la main.', en: 'Twitch’s answer could not be read. Type the server address by hand.' };
    default: return status === undefined
      ? { fr: 'Moteur local injoignable : liste Twitch indisponible.', en: 'Local engine unavailable: Twitch list not loaded.' }
      : { fr: 'Liste des serveurs Twitch indisponible.', en: 'Twitch server list unavailable.' };
  }
}
