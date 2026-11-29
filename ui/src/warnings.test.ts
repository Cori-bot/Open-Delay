import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { describeWarning, highestSeverity, visibleWarnings } from './warnings';
import type { RouteStatus, RouteWarning } from './types';
import { RouteWarnings } from './components/RouteWarnings';
import { parseStatus } from './validation';
import { defaultPreferences } from './types';

const fr = (french: string) => french;
const en = (_: string, english: string) => english;
const route = (warnings: RouteWarning[] | undefined, connected = true): RouteStatus => ({ id: 'twitch', platform: 'twitch', is_connected: connected, generation: 1, transport_state: connected ? 'connected' : 'disconnected', effective_mode: 'live', desired_delay_ms: 0, effective_delay_ms: 0, buffer: { fill_ms: 0, target_ms: 0, ready: false, degraded: false, size_bytes: 0 }, bytes_received: 0, bytes_sent: 0, warnings });
const gop: RouteWarning = { code: 'keyframe_interval', severity: 'error', detail: 'Keyframe interval up to 6000 ms', params: { interval_ms: 6000, recommended_ms: 2000, max_ms: 4000, irregular: false } };
const bframes: RouteWarning = { code: 'b_frames', severity: 'info', detail: 'B-frames', params: {} };
const hevc: RouteWarning = { code: 'codec_unsupported_by_platform', severity: 'error', detail: 'hvc1', params: { track: 'video', codec: 'hvc1' } };

describe('route warnings', () => {
  it('never shows warnings for a disconnected route and sorts the most severe first', () => {
    expect(visibleWarnings(route([gop], false))).toEqual([]);
    expect(visibleWarnings(route(undefined))).toEqual([]);
    expect(visibleWarnings(undefined)).toEqual([]);
    expect(visibleWarnings(route([bframes, gop])).map(w => w.code)).toEqual(['keyframe_interval', 'b_frames']);
    expect(highestSeverity([bframes])).toBe('info');
    expect(highestSeverity([bframes, gop])).toBe('error');
    expect(highestSeverity([{ code: 'future', severity: 'critical' }])).toBe('warning');
  });
  it('translates the keyframe interval with the real OBS setting path', () => {
    const french = describeWarning(gop, fr, 'twitch');
    expect(french.title).toBe('Images clés toutes les 6 s (recommandé : 2 s)');
    expect(french.action).toBe('Dans OBS : Paramètres → Sortie → Intervalle d’images clés = 2');
    expect(french.severity).toBe('Refus probable');
    const english = describeWarning(gop, en, 'twitch');
    expect(english.title).toBe('Keyframes every 6 s (recommended: 2 s)');
    expect(english.action).toBe('In OBS: Settings → Output → Keyframe Interval = 2');
    expect(describeWarning({ ...gop, params: { ...gop.params, interval_ms: 2500 } }, fr, 'twitch').title).toContain('2,5 s');
  });
  it('names the codec and the platform, and the encoder to choose', () => {
    expect(describeWarning(hevc, fr, 'kick').title).toBe('Codec vidéo HEVC non accepté par Kick');
    expect(describeWarning(hevc, en, 'kick').action).toBe('In OBS: Settings → Output → Video Encoder = an H.264 encoder (x264, NVENC H.264…)');
    const opus = describeWarning({ code: 'codec_unsupported_by_platform', severity: 'error', params: { track: 'audio', codec: 'Opus' } }, en, 'youtube');
    expect(opus.title).toBe('Audio codec Opus not accepted by YouTube');
    expect(opus.action).toContain('Audio Encoder = AAC');
  });
  it('translates every known code and falls back to the engine detail', () => {
    const cases: RouteWarning[] = [
      bframes,
      { code: 'resolution_platform_limit', severity: 'warning', params: { width: 2560, height: 1440, max_width: 1920, max_height: 1080 } },
      { code: 'fps_platform_limit', severity: 'warning', params: { fps: 120, max_fps: 60 } },
      { code: 'bitrate_platform_limit', severity: 'warning', params: { kbps: 12000, max_kbps: 8000, source: 'measured' } },
      { code: 'bitrate_spike', severity: 'warning', params: { peak_kbps: 9000, declared_kbps: 4000 } },
      { code: 'audio_sample_rate', severity: 'info', params: { sample_rate: 96000 } },
      { code: 'metadata_unreadable', severity: 'info', params: {} },
      { code: 'long_delay', severity: 'warning', params: { delay_ms: 300000 } },
      { code: 'history_disk_slow', severity: 'warning', params: { percent: 80 } },
    ];
    for (const warning of cases) {
      for (const t of [fr, en]) {
        const text = describeWarning(warning, t, 'twitch');
        expect(text.title).not.toBe(warning.code);
        expect(text.action.length).toBeGreaterThan(10);
      }
    }
    expect(describeWarning(cases[1], fr, 'twitch').title).toBe('Résolution 2560×1440 au-delà de 1920×1080 pour Twitch');
    expect(describeWarning(cases[1], fr, 'twitch').action).toBe('Dans OBS : Paramètres → Vidéo → Résolution de sortie (mise à l’échelle) = 1920×1080 au plus');
    expect(describeWarning(cases[3], en, 'kick').title).toBe('Video bitrate 12000 kbps (measured) above 8000 kbps');
    expect(describeWarning(cases[6], fr, 'twitch').title).toBe('Métadonnées de l’encodeur illisibles : diagnostics de débit indisponibles');
    expect(describeWarning(cases[6], en, 'twitch').title).toBe('Encoder metadata unreadable: bitrate diagnostics unavailable');
    expect(describeWarning(cases[7], fr, 'twitch').title).toBe('Délai de 300 s : si OBS se reconnecte, la plateforme peut clore le live avant le retour du flux retardé');
    expect(describeWarning(cases[7], en, 'twitch').title).toContain('the platform may end the live');
    expect(describeWarning(cases[8], fr, 'twitch').title).toBe('Disque d’historique lent : file d’écriture remplie à 80 %');
    expect(describeWarning({ code: 'future_check', severity: 'warning', detail: 'Engine text' }, fr, 'twitch')).toMatchObject({ title: 'Engine text', action: '' });
  });
  it('renders a labelled badge distinct from the delay state, or nothing', () => {
    const html = renderToStaticMarkup(createElement(RouteWarnings, { route: route([bframes, gop]), t: fr }));
    expect(html).toContain('Réglages OBS');
    expect(html).toContain('route-warnings-badge error');
    expect(html).toMatch(/aria-label="2 avertissements de réglage OBS/);
    expect(html).not.toMatch(/DIRECT|DÉLAI ACTIF/);
    expect(renderToStaticMarkup(createElement(RouteWarnings, { route: route([gop], false), t: fr }))).toBe('');
  });
  it('validation tolerates engines without warnings and rejects malformed ones', () => {
    const snapshot = { sequence: 1, mode: 'instant', effective_mode: 'live', is_connected: true, desired_delay_ms: 0, effective_delay_ms: 0, transition_in_progress: false, overlay_hidden: false, preferences: defaultPreferences };
    const { warnings: _omitted, ...legacy } = route(undefined);
    expect(parseStatus({ ...snapshot, routes: [legacy] }).routes[0].warnings).toBeUndefined();
    expect(parseStatus({ ...snapshot, routes: [route([gop])] }).routes[0].warnings).toEqual([gop]);
    expect(() => parseStatus({ ...snapshot, routes: [route([{ code: 3 } as unknown as RouteWarning])] })).toThrow();
    expect(() => parseStatus({ ...snapshot, routes: [{ ...route([]), warnings: 'none' }] })).toThrow();
    expect(() => parseStatus({ ...snapshot, routes: [route([{ ...gop, params: [] as unknown as Record<string, unknown> }])] })).toThrow();
  });
});
