import { useEffect, useRef, useState } from 'react';
import { api } from '../api';
import { metricsDelay, metricsParts } from '../resources';
import type { Metrics } from '../resources';
import type { Language } from '../types';
import { AppIcon as Icon } from './AppIcon';
import './Resources.css';

type Translate = (fr: string, en: string) => string;

/** Local OBS profile import and explicit Twitch RTT probe for destination forms. */
export function DestinationServerPicker({ t, platform, value, choose }: { t: Translate; platform: string; value: string; choose: (url: string) => void }) {
  const [servers, setServers] = useState<{ name: string; url: string }[] | null>(null);
  const [activeUrl, setActiveUrl] = useState<string | null>(null);
  const [rtts, setRtts] = useState<Map<string, number | null> | null>(null);
  const [recommended, setRecommended] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const pending = useRef<AbortController | null>(null);
  const selectedUrl = useRef(value);
  selectedUrl.current = value;
  useEffect(() => () => pending.current?.abort(), []);
  useEffect(() => {
    pending.current?.abort();
    setBusy(false); setServers(null); setActiveUrl(null); setRtts(null); setRecommended(null); setError('');
  }, [platform]);
  const begin = () => {
    pending.current?.abort();
    const controller = new AbortController(); pending.current = controller;
    setBusy(true); setError(''); setRtts(null); setRecommended(null);
    return controller;
  };
  const finish = (controller: AbortController) => { if (!controller.signal.aborted) setBusy(false); };
  const importProfile = async () => {
    const selectionAtStart = value;
    const controller = begin();
    try {
      const result = await api.discoverServers(platform, false, controller.signal);
      if (controller.signal.aborted || selectedUrl.current !== selectionAtStart) return;
      setServers(result.servers); setActiveUrl(result.active_url);
      if (!result.active_url) setError(t('Aucun profil OBS actif détecté. Le catalogue de serveurs reste disponible.', 'No active OBS profile was detected. The server catalog is still available.'));
      else if (!result.servers.length) setError(t('Aucun serveur trouvé dans le profil OBS actif.', 'No server found in the active OBS profile.'));
    } catch {
      if (!controller.signal.aborted) setError(t('Impossible de lire le profil OBS. Vérifiez que le moteur est à jour.', 'Could not read the OBS profile. Check that the engine is up to date.'));
    } finally { finish(controller); }
  };
  const probe = async () => {
    const selectionAtStart = value;
    const controller = begin();
    try {
      const discovery = await api.discoverServers(platform, platform === 'twitch', controller.signal);
      if (controller.signal.aborted || selectedUrl.current !== selectionAtStart) return;
      setServers(discovery.servers); setActiveUrl(discovery.active_url);
      if (!discovery.active_url) setError(t('Aucun profil OBS actif détecté. Le catalogue de serveurs reste disponible.', 'No active OBS profile was detected. The server catalog is still available.'));
      const urls = [...new Set(discovery.servers.map(server => server.url))].slice(0, 16);
      if (!urls.length) { setError(t('Aucun serveur à tester.', 'No servers to test.')); return; }
      const result = await api.probeServers(urls, controller.signal);
      if (controller.signal.aborted || selectedUrl.current !== selectionAtStart) return;
      setRtts(new Map(result.results.map(item => [item.url, item.rtt_ms])));
      setRecommended(result.recommended_url);
    } catch {
      if (!controller.signal.aborted) setError(t('Le test des serveurs a échoué. Réessayez.', 'The server test failed. Try again.'));
    } finally { finish(controller); }
  };
  const chooseAuto = () => { if (activeUrl) choose(activeUrl); };
  return <section className="destination-server-picker" aria-label={t('Outils de serveur', 'Server tools')}>
    <div className="destination-server-actions">
      <button type="button" className="button secondary" disabled={busy} onClick={() => void importProfile()}>{busy ? t('Recherche…', 'Looking…') : t('Importer depuis le profil OBS', 'Import from OBS profile')}</button>
      <button type="button" className="button secondary" disabled={busy} onClick={() => void probe()}>{busy ? t('Test en cours…', 'Testing…') : platform === 'twitch' ? t('Tester les serveurs Twitch', 'Test Twitch servers') : t('Tester les serveurs', 'Test servers')}</button>
    </div>
    {activeUrl && <div className="destination-server-auto"><span>{t('Serveur du profil OBS', 'Server from OBS profile')}</span><code>{activeUrl}</code><button type="button" className="text-button" disabled={busy || value === activeUrl} onClick={chooseAuto}>{t('Utiliser ce serveur', 'Use this server')}</button></div>}
    {error && <p role="alert" className="field-error">{error}</p>}
    {servers && servers.length > 0 && <div className="destination-server-list" role="group" aria-label={t('Serveurs découverts', 'Discovered servers')}>
      {servers.map((server, index) => {
        const rtt = rtts?.get(server.url);
        const isRecommended = !!recommended && recommended === server.url;
        return <button type="button" key={`${server.url}-${index}`} aria-pressed={value === server.url} className="destination-server-item" onClick={() => choose(server.url)}>
          <span className="destination-server-name">{server.name}{value === server.url && <Icon name="check" size={14}/>}</span>
          <code>{server.url}</code>
          {rtts && <span className="destination-server-rtt">{rtt === null || rtt === undefined ? t('RTT indisponible', 'RTT unavailable') : `${Math.round(rtt)} ms RTT`}{isRecommended && <b>{t(' · RTT le plus bas', ' · Lowest RTT')}</b>}</span>}
        </button>;
      })}
      {rtts && recommended && servers.some(server => server.url === recommended) && <button type="button" className="button secondary destination-server-recommended" onClick={() => choose(recommended)}>{t('Utiliser le RTT le plus bas', 'Use lowest RTT')}</button>}
    </div>}
    {rtts && <small>{t('Test de connexion RTMP (TCP/TLS et handshake), sans vérification du débit ni authentification. Le RTT ne mesure pas le débit vidéo.', 'RTMP connection test (TCP/TLS and handshake), with no bandwidth or authentication check. RTT does not measure video throughput.')}</small>}
  </section>;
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
