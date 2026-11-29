import { platforms } from './types';
import type { RouteStatus, RouteWarning } from './types';

type Translate = (fr: string, en: string) => string;
export type Severity = 'info' | 'warning' | 'error';

const rank: Record<Severity, number> = { error: 3, warning: 2, info: 1 };
/** Unknown severities from a newer engine are shown as warnings. */
export function severityOf(warning: RouteWarning): Severity {
  return warning.severity === 'info' || warning.severity === 'error' ? warning.severity : 'warning';
}
/** Diagnostics to display: only for a connected route, most severe first. */
export function visibleWarnings(route?: RouteStatus): RouteWarning[] {
  if (!route?.is_connected || !route.warnings?.length) return [];
  return [...route.warnings].sort((a, b) => rank[severityOf(b)] - rank[severityOf(a)]);
}
export function highestSeverity(warnings: RouteWarning[]): Severity {
  return warnings.reduce<Severity>((worst, warning) => rank[severityOf(warning)] > rank[worst] ? severityOf(warning) : worst, 'info');
}

const codecNames: Record<string, string> = { avc1: 'H.264', hvc1: 'HEVC', av01: 'AV1', vp09: 'VP9', mp4a: 'AAC', Opus: 'Opus', fLaC: 'FLAC', 'ac-3': 'AC-3', 'ec-3': 'E-AC-3', '.mp3': 'MP3' };
const num = (value: unknown) => typeof value === 'number' && Number.isFinite(value) ? value : 0;
const str = (value: unknown) => typeof value === 'string' ? value : '';

/** Translated summary and concrete OBS action of one diagnostic. */
export function describeWarning(warning: RouteWarning, t: Translate, platform?: string): { title: string; action: string; severity: string } {
  const p = warning.params ?? {};
  const seconds = (ms: unknown) => { const value = String(Math.round(num(ms) / 100) / 10); return t(value.replace('.', ','), value); };
  const platformName = platforms.find(item => item.id === platform)?.name ?? platform ?? '';
  const inObs = (fr: string, en: string) => t(`Dans OBS : ${fr}`, `In OBS: ${en}`);
  const severity = { info: t('Info', 'Info'), warning: t('Attention', 'Warning'), error: t('Refus probable', 'Likely refused') }[severityOf(warning)];
  const keyframes = inObs('Paramètres → Sortie → Intervalle d’images clés = 2', 'Settings → Output → Keyframe Interval = 2');
  switch (warning.code) {
    case 'keyframe_interval':
      return p.irregular === true && severityOf(warning) === 'info'
        ? { severity, title: t(`Images clés irrégulières (jusqu’à ${seconds(p.interval_ms)} s)`, `Irregular keyframes (up to ${seconds(p.interval_ms)} s)`), action: keyframes }
        : { severity, title: t(`Images clés toutes les ${seconds(p.interval_ms)} s (recommandé : ${seconds(p.recommended_ms)} s)`, `Keyframes every ${seconds(p.interval_ms)} s (recommended: ${seconds(p.recommended_ms)} s)`), action: keyframes };
    case 'b_frames':
      return { severity, title: t('Images-B détectées : compatibles, latence un peu plus haute', 'B-frames detected: compatible, slightly higher latency'), action: inObs('Paramètres → Sortie → Images-B = 0 (x264 : bframes=0 dans Options x264)', 'Settings → Output → B-Frames = 0 (x264: bframes=0 in x264 Options)') };
    case 'codec_unsupported_by_platform': {
      const codec = codecNames[str(p.codec)] ?? str(p.codec);
      return str(p.track) === 'audio'
        ? { severity, title: t(`Codec audio ${codec} non accepté par ${platformName}`, `Audio codec ${codec} not accepted by ${platformName}`), action: inObs('Paramètres → Sortie → Encodeur audio = AAC', 'Settings → Output → Audio Encoder = AAC') }
        : { severity, title: t(`Codec vidéo ${codec} non accepté par ${platformName}`, `Video codec ${codec} not accepted by ${platformName}`), action: inObs('Paramètres → Sortie → Encodeur vidéo = un encodeur H.264 (x264, NVENC H.264…)', 'Settings → Output → Video Encoder = an H.264 encoder (x264, NVENC H.264…)') };
    }
    case 'resolution_platform_limit': {
      const limit = `${num(p.max_width)}×${num(p.max_height)}`;
      return { severity, title: t(`Résolution ${num(p.width)}×${num(p.height)} au-delà de ${limit} pour ${platformName}`, `Resolution ${num(p.width)}×${num(p.height)} above ${limit} for ${platformName}`), action: inObs(`Paramètres → Vidéo → Résolution de sortie (mise à l’échelle) = ${limit} au plus`, `Settings → Video → Output (Scaled) Resolution = ${limit} or lower`) };
    }
    case 'fps_platform_limit':
      return { severity, title: t(`${num(p.fps)} i/s au-delà de ${num(p.max_fps)} i/s`, `${num(p.fps)} fps above ${num(p.max_fps)} fps`), action: inObs(`Paramètres → Vidéo → Valeurs communes FPS = ${num(p.max_fps)} au plus`, `Settings → Video → Common FPS Values = ${num(p.max_fps)} or lower`) };
    case 'bitrate_platform_limit': {
      const measured = str(p.source) === 'measured';
      return { severity, title: t(`Débit vidéo ${num(p.kbps)} kb/s${measured ? ' (mesuré)' : ''} au-delà de ${num(p.max_kbps)} kb/s`, `Video bitrate ${num(p.kbps)} kbps${measured ? ' (measured)' : ''} above ${num(p.max_kbps)} kbps`), action: inObs(`Paramètres → Sortie → Débit = ${num(p.max_kbps)} Kbps au plus`, `Settings → Output → Bitrate = ${num(p.max_kbps)} Kbps or lower`) };
    }
    case 'bitrate_spike':
      return { severity, title: t(`Pic de débit mesuré : ${num(p.peak_kbps)} kb/s pour ${num(p.declared_kbps)} kb/s annoncés`, `Measured bitrate peak: ${num(p.peak_kbps)} kbps for ${num(p.declared_kbps)} kbps declared`), action: inObs('Paramètres → Sortie → Contrôle du débit = CBR', 'Settings → Output → Rate Control = CBR') };
    case 'audio_sample_rate':
      return { severity, title: t(`Audio échantillonné à ${num(p.sample_rate)} Hz`, `Audio sampled at ${num(p.sample_rate)} Hz`), action: inObs('Paramètres → Audio → Fréquence d’échantillonnage = 48 kHz', 'Settings → Audio → Sample Rate = 48 kHz') };
    case 'metadata_unreadable':
      return { severity, title: t('Métadonnées de l’encodeur illisibles : diagnostics de débit indisponibles', 'Encoder metadata unreadable: bitrate diagnostics unavailable'), action: t('Le flux est relayé normalement. Vérifiez que l’encodeur envoie des métadonnées onMetaData valides (OBS le fait par défaut).', 'The stream is relayed normally. Check that the encoder sends valid onMetaData metadata (OBS does by default).') };
    case 'long_delay':
      return { severity, title: t(`Délai de ${Math.round(num(p.delay_ms) / 1000)} s : si OBS se reconnecte, la plateforme peut clore le live avant le retour du flux retardé`, `Delay of ${Math.round(num(p.delay_ms) / 1000)} s: if OBS reconnects, the platform may end the live before the delayed stream returns`), action: t('Choisissez 120 s ou moins, ou assurez-vous qu’OBS reste connecté (réseau filaire, débit sous la capacité).', 'Choose 120 s or less, or make sure OBS stays connected (wired network, bitrate below capacity).') };
    case 'history_disk_slow':
      return { severity, title: t(`Disque d’historique lent : file d’écriture remplie à ${num(p.percent)} %`, `Slow history disk: write queue ${num(p.percent)}% full`), action: t('La sortie s’arrête si la file est pleine. Libérez le disque ou fermez les programmes qui l’occupent.', 'The output stops if the queue fills up. Free the disk or close programs that are using it.') };
    default:
      return { severity, title: warning.detail || warning.code, action: '' };
  }
}
