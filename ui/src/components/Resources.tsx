import { useEffect, useRef, useState } from 'react';
import { api, ApiError } from '../api';
import { metricsDelay, metricsParts, twitchErrorText } from '../resources';
import type { Metrics, TwitchIngest } from '../resources';
import type { Language } from '../types';
import { AppIcon as Icon } from './AppIcon';
import './Resources.css';

type Translate = (fr: string, en: string) => string;

/**
 * C-7: list of Twitch servers, asked to Twitch (through the engine) only when
 * the button is pressed. Picking one fills the server field; typing stays possible.
 */
export function TwitchIngestPicker({ t, value, choose }: { t: Translate; value: string; choose: (url: string) => void }) {
  const [ingests, setIngests] = useState<TwitchIngest[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const pending = useRef<AbortController | null>(null);
  useEffect(() => () => pending.current?.abort(), []);
  const load = async () => {
    pending.current?.abort();
    const controller = new AbortController(); pending.current = controller;
    setBusy(true); setError('');
    try {
      const result = await api.twitchIngests(controller.signal);
      if (!controller.signal.aborted) setIngests(result.ingests);
    } catch (cause) {
      if (controller.signal.aborted) return;
      const text = cause instanceof ApiError ? twitchErrorText(cause.reason, cause.status) : twitchErrorText(undefined, undefined);
      setError(t(text.fr, text.en));
    } finally { if (!controller.signal.aborted) setBusy(false); }
  };
  return <div className="twitch-ingests">
    <button type="button" className="button secondary twitch-ingests-load" disabled={busy} onClick={() => void load()}>
      <Icon name="refresh" size={15}/>{busy ? t('Demande à Twitch…', 'Asking Twitch…') : ingests ? t('Actualiser la liste Twitch', 'Refresh Twitch list') : t('Choisir un serveur Twitch', 'Choose a Twitch server')}
    </button>
    <small>{t('La liste est demandée à Twitch (ingest.twitch.tv) uniquement quand vous cliquez. Aucune clé ni donnée de compte n’est envoyée.', 'The list is requested from Twitch (ingest.twitch.tv) only when you click. No key or account data is sent.')}</small>
    {error && <p role="alert" className="field-error">{error}</p>}
    {ingests && <div className="twitch-ingest-list" role="group" aria-label={t('Serveurs Twitch', 'Twitch servers')}>
      {ingests.map((ingest, index) => <button type="button" key={`${ingest.rtmps_url}-${index}`} aria-pressed={value === ingest.rtmps_url} className="twitch-ingest" onClick={() => choose(ingest.rtmps_url)}>
        <span className="twitch-ingest-name">{ingest.name}{value === ingest.rtmps_url && <Icon name="check" size={14}/>}</span>
        {(index === 0 || ingest.default) && <span className="twitch-ingest-tag">{t('Recommandé par Twitch', 'Recommended by Twitch')}</span>}
        <span className="twitch-ingest-url">{ingest.rtmps_url}</span>
      </button>)}
    </div>}
    {ingests && <small>{t('Ordre proposé par Twitch pour votre connexion. La clé de stream reste dans OBS.', 'Order suggested by Twitch for your connection. The stream key stays in OBS.')}</small>}
  </div>;
}

/**
 * C-8: polls `/metrics` every 2 s while the page is visible; `null` when unavailable
 * or disabled. Consecutive failures back off up to 30 s (UR5).
 */
export function useMetrics(enabled = true) {
  const [metrics, setMetrics] = useState<Metrics | null>(null);
  useEffect(() => {
    if (!enabled) { setMetrics(null); return; }
    let timer: ReturnType<typeof setTimeout> | undefined;
    let controller: AbortController | undefined;
    let stopped = false;
    let loop = 0; // a single polling loop at a time
    let failures = 0;
    const tick = async (id: number) => {
      if (stopped || id !== loop || document.visibilityState !== 'visible') return;
      const current = controller = new AbortController();
      try { const next = await api.metrics(current.signal); if (id === loop) { failures = 0; setMetrics(next); } } catch { if (!current.signal.aborted && id === loop) { failures++; setMetrics(null); } }
      if (!stopped && id === loop) timer = setTimeout(() => void tick(id), metricsDelay(failures));
    };
    const visibility = () => { loop++; clearTimeout(timer); controller?.abort(); if (document.visibilityState === 'visible') void tick(loop); };
    document.addEventListener('visibilitychange', visibility);
    void tick(loop);
    return () => { stopped = true; clearTimeout(timer); controller?.abort(); document.removeEventListener('visibilitychange', visibility); };
  }, [enabled]);
  return metrics;
}

/** Quiet resource line of the engine process; hidden when nothing was measured. */
export function EngineResources({ t, lang }: { t: Translate; lang: Language }) {
  const parts = metricsParts(useMetrics(), lang);
  if (!parts.length) return null;
  return <p className="engine-resources" aria-label={t('Ressources du moteur', 'Engine resources')}>
    <span className="engine-resources-label">{t('Moteur', 'Engine')}</span>
    {parts.map(part => <span key={part.split(' ')[0]}>{part}</span>)}
  </p>;
}
