import { useEffect, useState } from 'react';
import { api } from '../api';
import type { StreamSummary as StreamSummaryData, SummaryResponse, TimelineEvent, TimelineEventKind } from '../api';
import { describeError } from '../engineLogic';
import type { Problem } from '../engineLogic';
import { formatSize } from '../resources';
import type { Language } from '../types';
import { AppIcon as Icon } from './AppIcon';
import { ServiceLogo } from './ServiceLogo';
import { SegmentIndicator } from './SubTabs';

type Translate = (fr: string, en: string) => string;
type MarkerClass = 'delay' | 'cut' | 'panic' | 'incident' | 'recovered' | 'neutral';

function pad2(value: number): string {
  return String(Math.max(0, Math.floor(value))).padStart(2, '0');
}

function formatDuration(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  return hours > 0 ? `${hours}:${pad2(minutes)}:${pad2(seconds)}` : `${pad2(minutes)}:${pad2(seconds)}`;
}

function formatOffset(ms: number): string {
  return `+${formatDuration(ms)}`;
}

function formatDelayMs(ms: number, lang: Language): string {
  const seconds = Math.max(0, ms) / 1000;
  const digits = seconds > 0 && seconds % 1 !== 0 ? 1 : 0;
  const value = new Intl.NumberFormat(lang === 'fr' ? 'fr-FR' : 'en-US', {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(digits ? seconds : Math.round(seconds));
  return `${value} s`;
}

function formatDateTime(iso: string, lang: Language): string {
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return iso;
  return new Intl.DateTimeFormat(lang === 'fr' ? 'fr-FR' : 'en-US', {
    dateStyle: 'short',
    timeStyle: 'short',
  }).format(parsed);
}

function markerClass(kind: TimelineEventKind): MarkerClass {
  switch (kind) {
    case 'delay_changed':
      return 'delay';
    case 'dump':
    case 'drain':
      return 'cut';
    case 'panic':
      return 'panic';
    case 'disconnect':
    case 'degraded':
    case 'recovering':
      return 'incident';
    case 'go_live':
    case 'recovered':
      return 'recovered';
    default:
      return 'neutral';
  }
}

function eventLabel(event: TimelineEvent, t: Translate, lang: Language): string {
  let base: string;
  switch (event.kind) {
    case 'started':
      base = t('Début du stream', 'Stream started');
      break;
    case 'ended':
      base = t('Fin du stream', 'Stream ended');
      break;
    case 'delay_changed':
      if (event.delay_ms === undefined) {
        base = t('Délai modifié', 'Delay changed');
      } else if (event.delay_ms === 0) {
        base = t('Délai désactivé', 'Delay disabled');
      } else {
        const formatted = formatDelayMs(event.delay_ms, lang);
        base = t(`Délai réglé à ${formatted}`, `Delay set to ${formatted}`);
      }
      break;
    case 'go_live':
      base = t('Retour au direct', 'Returned to live');
      break;
    case 'dump':
      base = event.seconds !== undefined
        ? t(`Coupure de ${event.seconds} s`, `Cut ${event.seconds} s`)
        : t('Coupure du différé', 'Delayed output cut');
      break;
    case 'panic':
      base = t('Panique (direct immédiat)', 'Panic (live now)');
      break;
    case 'drain':
      base = t('Purge du différé', 'Buffer drained');
      break;
    case 'disconnect':
      base = t('Sortie déconnectée', 'Output disconnected');
      break;
    case 'degraded':
      base = t('Sortie dégradée', 'Output degraded');
      break;
    case 'recovering':
      base = t('Reconnexion en cours', 'Recovering connection');
      break;
    case 'recovered':
      base = t('Sortie rétablie', 'Output recovered');
      break;
  }
  return event.route_name ? `${base} · ${event.route_name}` : base;
}

function SummaryTimestamp({ summary, t, lang }: { summary: StreamSummaryData; t: Translate; lang: Language }) {
  const start = formatDateTime(summary.started_at, lang);
  if (summary.active || !summary.ended_at) {
    return <span className="summary-time">{t(`Depuis ${start}`, `Since ${start}`)}</span>;
  }
  return <span className="summary-time">{`${start} → ${formatDateTime(summary.ended_at, lang)}`}</span>;
}

// Displays active or most recent stream metrics, routes and timeline inside Help.
export function StreamSummary({ t, lang, activeStream }: { t: Translate; lang: Language; activeStream: boolean }) {
  const [data, setData] = useState<SummaryResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<Problem | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const [choice, setChoice] = useState<'active' | 'last'>('active');

  useEffect(() => {
    const controller = new AbortController();
    setLoading(true);
    setError(null);
    void api.summary(controller.signal)
      .then(result => {
        if (controller.signal.aborted) return;
        setData(result);
        setLoading(false);
      })
      .catch(cause => {
        if (controller.signal.aborted) return;
        setError(describeError(cause));
        setLoading(false);
      });
    return () => controller.abort();
  }, [activeStream, reloadTick]);

  const refresh = () => setReloadTick(value => value + 1);
  const hasBoth = !!(data?.active && data?.last);
  const selected = data?.active && data?.last
    ? (choice === 'active' ? data.active : data.last)
    : (data?.active ?? data?.last ?? null);

  if (!data && !error) {
    return (
      <section className="panel summary-panel" aria-busy="true">
        <div className="summary-empty" role="status">
          <p>{t('Chargement du résumé…', 'Loading summary…')}</p>
        </div>
      </section>
    );
  }

  if (!selected) {
    return (
      <section className="panel summary-panel" aria-busy={loading}>
        <div className="summary-head">
          <div className="summary-head-info">
            <div className="summary-title-row">
              <h2>{t('Résumé du stream', 'Stream summary')}</h2>
            </div>
          </div>
          <div className="summary-head-actions">
            <button type="button" className="button secondary summary-refresh" disabled={loading} onClick={refresh}>
              <Icon name="refresh" size={14}/>
              {t('Actualiser', 'Refresh')}
            </button>
          </div>
        </div>
        {error ? (
          <div className="error-banner summary-error" role="alert">
            <Icon name="warn"/>
            <div>
              <strong>{t('Impossible de charger le résumé.', 'Could not load the summary.')}</strong>
              <p>{t(error.fr, error.en)}</p>
            </div>
            <button type="button" className="button quiet" onClick={refresh}>{t('Réessayer', 'Retry')}</button>
          </div>
        ) : (
          <div className="summary-empty">
            <p>{t('Aucun stream enregistré pour le moment.', 'No stream recorded yet.')}</p>
            <p className="muted">{t('Dès qu’un stream démarre, ses sorties, ses coupures et sa chronologie apparaissent ici.', 'Once a stream starts, its outputs, cuts and timeline appear here.')}</p>
          </div>
        )}
      </section>
    );
  }

  const denominator = Math.max(selected.duration_ms, 1);

  return (
    <section className="panel summary-panel" aria-busy={loading}>
      <div className="summary-head">
        <div className="summary-head-info">
          <div className="summary-title-row">
            <h2>{selected.active ? t('Stream en cours', 'Live stream') : t('Dernier stream', 'Last stream')}</h2>
            <span className={`summary-state ${selected.active ? 'online' : ''}`}>
              <span className="status-dot" aria-hidden="true"/>
              {selected.active ? t('En cours', 'Live') : t('Terminé', 'Ended')}
            </span>
          </div>
          <SummaryTimestamp summary={selected} t={t} lang={lang}/>
        </div>
        <div className="summary-head-actions">
          {hasBoth && (
            <div className="summary-switch segmented" role="group" aria-label={t('Choisir le résumé', 'Choose summary')}>
              <button type="button" aria-pressed={choice === 'active'} onClick={() => setChoice('active')}>
                {choice === 'active' && <SegmentIndicator group="summary-choice" radius={5}/>}
                {t('Stream en cours', 'Live stream')}
              </button>
              <button type="button" aria-pressed={choice === 'last'} onClick={() => setChoice('last')}>
                {choice === 'last' && <SegmentIndicator group="summary-choice" radius={5}/>}
                {t('Dernier stream', 'Last stream')}
              </button>
            </div>
          )}
          <button type="button" className="button secondary summary-refresh" disabled={loading} onClick={refresh}>
            <Icon name="refresh" size={14}/>
            {t('Actualiser', 'Refresh')}
          </button>
        </div>
      </div>

      {error && (
        <div className="error-banner summary-error" role="alert">
          <Icon name="warn"/>
          <div>
            <strong>{t('Actualisation échouée.', 'Refresh failed.')}</strong>
            <p>{t(error.fr, error.en)}</p>
          </div>
          <button type="button" className="button quiet" onClick={refresh}>{t('Réessayer', 'Retry')}</button>
        </div>
      )}

      <div className="summary-kpis">
        <div className="summary-kpi">
          <span>{t('Durée', 'Duration')}</span>
          <strong>{formatDuration(selected.duration_ms)}</strong>
        </div>
        <div className="summary-kpi">
          <span>{t('Délai max', 'Peak delay')}</span>
          <strong>{formatDelayMs(selected.peak_delay_ms, lang)}</strong>
        </div>
        <div className="summary-kpi">
          <span>{t('Coupures / Paniques', 'Cuts / Panics')}</span>
          <strong>{`${selected.dump_count} / ${selected.panic_count}`}</strong>
        </div>
        <div className={`summary-kpi ${selected.incident_count > 0 ? 'has-warning' : ''}`}>
          <span>{t('Incidents', 'Incidents')}</span>
          <strong>{selected.incident_count}</strong>
        </div>
      </div>

      <div className="summary-track-wrap">
        <div className="summary-track-labels">
          <span>+00:00</span>
          <span>{t(`${selected.timeline.length} événement(s)`, `${selected.timeline.length} event(s)`)}</span>
          <span>{formatOffset(selected.duration_ms)}</span>
        </div>
        <div className="summary-track" aria-label={t(`Frise de ${selected.timeline.length} événement(s)`, `Timeline of ${selected.timeline.length} event(s)`)}>
          <div className="summary-track-rail">
            {selected.timeline.map((event, index) => {
              const percent = Math.max(0, Math.min(100, (event.offset_ms / denominator) * 100));
              const kindClass = markerClass(event.kind);
              const label = `${formatOffset(event.offset_ms)} — ${eventLabel(event, t, lang)}`;
              return (
                <span
                  key={`${event.at}-${event.kind}-${index}`}
                  className={`summary-marker ${kindClass}`}
                  style={{ left: `${percent}%` }}
                  title={label}
                  aria-label={label}
                  role="img"
                />
              );
            })}
          </div>
        </div>
      </div>

      <div className="summary-columns">
        <div className="summary-column">
          <div className="summary-column-head">
            <h3>{t('Sorties', 'Outputs')}</h3>
            <span>{selected.routes.length}</span>
          </div>
          {selected.routes.length === 0 ? (
            <div className="summary-routes-list">
              <p className="summary-list-empty">{t('Aucune sortie enregistrée.', 'No outputs recorded.')}</p>
            </div>
          ) : (
            <ul className="summary-routes-list">
              {selected.routes.map(route => (
                <li className="summary-route-item" key={route.id}>
                  <div className="summary-route-head">
                    <span className="summary-route-name">
                      <ServiceLogo service={route.platform} size={14}/>
                      <strong>{route.name}</strong>
                      <small>{route.platform}</small>
                    </span>
                    <span className="summary-route-badges">
                      {route.incidents > 0 && (
                        <span className="summary-incident-badge">
                          {t(`${route.incidents} incident(s)`, `${route.incidents} incident(s)`)}
                        </span>
                      )}
                      {route.ended_with_error && (
                        <span className="summary-incident-badge error">{t('Erreur', 'Error')}</span>
                      )}
                    </span>
                  </div>
                  <div className="summary-route-metrics">
                    <span>{`${t('Connectée', 'Connected')} ${formatDuration(route.connected_ms)}`}</span>
                    <span>{`${t('Reçu', 'In')} ${formatSize(route.bytes_received, lang)} / ${t('Envoyé', 'Out')} ${formatSize(route.bytes_sent, lang)}`}</span>
                    <span>{`${t('Délai max', 'Peak')} ${formatDelayMs(route.peak_delay_ms, lang)}`}</span>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </div>

        <div className="summary-column">
          <div className="summary-column-head">
            <h3>{t('Chronologie', 'Timeline')}</h3>
            <span>{selected.timeline.length}</span>
          </div>
          {selected.timeline.length === 0 ? (
            <div className="summary-timeline-list">
              <p className="summary-list-empty">{t('Aucun événement enregistré.', 'No events recorded.')}</p>
            </div>
          ) : (
            <ol className="summary-timeline-list">
              {selected.timeline.map((event, index) => {
                const kindClass = markerClass(event.kind);
                return (
                  <li className="summary-event" key={`${event.at}-${event.kind}-${index}`}>
                    <span className="summary-event-time">{formatOffset(event.offset_ms)}</span>
                    <span className={`summary-event-dot ${kindClass}`} aria-hidden="true"/>
                    <div className="summary-event-body">
                      <span>{eventLabel(event, t, lang)}</span>
                      {event.detail && <small className="summary-event-detail">{event.detail}</small>}
                    </div>
                  </li>
                );
              })}
            </ol>
          )}
        </div>
      </div>
    </section>
  );
}
