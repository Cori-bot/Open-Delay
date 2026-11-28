import { describe, expect, it } from 'vitest';
import { formatSize, metricsDelay, metricsParts, parseMetrics, parseTwitchIngests, twitchErrorText } from './resources';

const history = { used_bytes: 1288490189, capacity_bytes: 2147483648, write_queue_bytes: 0, write_queue_limit_bytes: 67108864 };
const process = { cpu_percent: 0.3, cpu_window_ms: 10000, logical_cores: 8, working_set_bytes: 14 * 1048576 };

describe('engine resource line (C-8)', () => {
  it('formats measured values in French and English', () => {
    const metrics = parseMetrics({ process, history });
    expect(metricsParts(metrics, 'fr').join(' · ')).toBe('CPU 0,3 % · RAM 14 Mo · Historique 1,2/2 Go');
    expect(metricsParts(metrics, 'en').join(' · ')).toBe('CPU 0.3% · RAM 14 MB · History 1.2/2 GB');
  });
  it('shows the write queue only while bytes wait for the disk', () => {
    const parts = metricsParts(parseMetrics({ process, history: { ...history, write_queue_bytes: 3 * 1048576 } }), 'fr');
    expect(parts.at(-1)).toBe('File d’écriture 3 Mo');
  });
  it('never makes up a value', () => {
    expect(metricsParts(parseMetrics({ process: { ...process, cpu_percent: null, cpu_window_ms: null }, history: null }), 'en')).toEqual(['RAM 14 MB']);
    expect(metricsParts(parseMetrics({ process: null, history: null }), 'fr')).toEqual([]);
    expect(metricsParts(null, 'fr')).toEqual([]);
    expect(() => parseMetrics({ process: { ...process, working_set_bytes: 0 }, history })).toThrow();
    expect(() => parseMetrics({ process: { ...process, cpu_percent: -1 }, history })).toThrow();
    expect(() => parseMetrics({ entries: [] })).toThrow();
  });
  it('rounds large values without decimals', () => {
    expect(formatSize(250 * 1048576, 'fr')).toBe('250 Mo');
    expect(formatSize(512, 'en')).toBe('512 B');
    expect(metricsParts(parseMetrics({ process: { ...process, cpu_percent: 42.4 }, history: null }), 'fr')[0]).toBe('CPU 42 %');
  });
});

describe('Twitch servers (C-7)', () => {
  const ingest = { name: 'Europe (Paris)', url_template: 'rtmps://euw30.contribute.live-video.net/app/{stream_key}', rtmps_url: 'rtmps://euw30.contribute.live-video.net/app', priority: 1, default: false };
  it('keeps only usable server addresses', () => {
    const parsed = parseTwitchIngests({ source: 'https://ingest.twitch.tv/ingests', cached: false, ingests: [ingest, { ...ingest, rtmps_url: 'https://evil.example/app' }, { ...ingest, rtmps_url: 'rtmps://u:p@x.example/app' }] });
    expect(parsed.ingests).toEqual([ingest]);
    expect(() => parseTwitchIngests({ source: 'x', cached: false, ingests: [] })).toThrow();
    expect(() => parseTwitchIngests({ entries: [] })).toThrow();
  });
  it('AGY-m10: never offers a clear-text rtmp:// Twitch server (SR5)', () => {
    const parsed = parseTwitchIngests({ source: 'https://ingest.twitch.tv/ingests', cached: false, ingests: [ingest, { ...ingest, name: 'Clear', rtmps_url: 'rtmp://live.twitch.tv/app' }] });
    expect(parsed.ingests).toEqual([ingest]);
  });
  it('explains network errors in both languages', () => {
    expect(twitchErrorText('twitch_unreachable', 502).fr).toMatch(/injoignable/);
    expect(twitchErrorText('twitch_timeout', 504).en).toMatch(/did not answer in time/);
    expect(twitchErrorText(undefined, undefined).en).toMatch(/Local engine/);
  });
});

describe('UR5 metrics polling backs off after failures', () => {
  it('polls every 2 s, then 4, 8, 16 and at most 30 s after consecutive failures', () => {
    expect([0, 1, 2, 3, 4, 10].map(metricsDelay)).toEqual([2000, 4000, 8000, 16000, 30000, 30000]);
  });
});
