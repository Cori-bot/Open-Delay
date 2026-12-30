import { useEffect, useRef, useState } from 'react';
import type { MouseEvent } from 'react';
import { MotionConfig } from 'motion/react';
import { useEngine } from '../useEngine';
import { api } from '../api';
import { isChosenDelay, routeStateKey } from '../engineLogic';
import { delayCommand, liveStateLabel, summarizeLive } from '../liveControl';
import type { Language } from '../types';
import { AppIcon as Icon } from './AppIcon';
import { BrandMark } from './Brand';
import { CutControls } from './CutControls';
import type { CutHandle } from './CutControls';
import { ModeSwitch } from './ModeSwitch';
import { RollingNumber } from './RollingNumber';
import { Meter } from './Meter';
import './DockView.css';

const presets = [15, 30, 60];
const FULL_APP = '/?page=dashboard&full=1';

/**
 * OBS browser dock (`/dock`). A dock has no minimum size, so this is a separate, minimal
 * view in the spirit of the Stream Deck keys: state and effective delay first, delay
 * presets, Direct / Cut / Panic (same two-click safety as the dashboard) and the delay
 * mode when there is room. It reads and controls the same engine as the dashboard;
 * shortcuts work while the dock has focus (see useEngine).
 */
export function DockView() {
  // Shortcuts never cut or panic in one press here: they arm the button like a first click.
  const drainingHotkeys = useRef(false);
  const cut = useRef<CutHandle>(null);
  const engine = useEngine({ interceptHotkey: command => {
    if (command.action === 'dump' || command.action === 'panic') { cut.current?.request(command.action); return true; }
    return drainingHotkeys.current;
  } });
  const { status, busy, run } = engine;
  drainingHotkeys.current = !!status?.routes.some(route => route.is_connected && route.draining);
  const [lang, setLang] = useState<Language>(() => { try { return localStorage.getItem('open-delay.language') === 'en' ? 'en' : 'fr'; } catch { return 'fr'; } });
  useEffect(() => {
    const saved = engine.preferences?.language;
    if (!saved) return;
    setLang(saved);
    try { localStorage.setItem('open-delay.language', saved); } catch { /* Browser storage is optional. */ }
  }, [engine.preferences?.language]);
  useEffect(() => { document.documentElement.lang = lang; document.title = 'Open-Delay · Dock'; }, [lang]);
  const t = (fr: string, en: string) => lang === 'fr' ? fr : en;
  // G: with the desktop app attached, the link brings its window forward instead of a second copy in a browser.
  const [desktop, setDesktop] = useState(false);
  const instance = status?.instance_id ?? '';
  const reachable = !!status;
  useEffect(() => {
    if (!reachable) return;
    const abort = new AbortController();
    void api.focusAvailable(abort.signal).then(setDesktop).catch(() => { if (!abort.signal.aborted) setDesktop(false); });
    return () => abort.abort();
  }, [reachable, instance]);
  // The window may have closed since the last check: availability is asked again on
  // each click. A tab opened after that wait can be blocked as a pop-up: a plain link
  // is then offered instead.
  const [blocked, setBlocked] = useState(false);
  const openTab = () => {
    const tab = window.open(FULL_APP, '_blank');
    if (tab) { tab.opener = null; setBlocked(false); } else setBlocked(true);
  };
  const openApp = (event: MouseEvent<HTMLAnchorElement>) => {
    if (!desktop) return;
    event.preventDefault();
    void api.focusAvailable()
      .then(available => { setDesktop(available); if (!available) throw new Error('no desktop'); return api.focus('dashboard'); })
      .then(() => setBlocked(false))
      .catch(() => { setDesktop(false); openTab(); });
  };
  const openLabel = desktop ? t('Afficher la fenêtre Open-Delay', 'Show the Open-Delay window') : t('Ouvrir Open-Delay en entier', 'Open the full Open-Delay');
  // H: with several outputs, a tall dock also lists them (CSS shows it from 400 px high).
  const outputs = engine.routes.filter(route => route.enabled);
  const stateLabels = { degraded: t('Dégradé', 'Degraded'), recovering: t('Reconnexion', 'Reconnecting'), error: t('Erreur', 'Error'), waiting: t('En attente', 'Waiting'), preparing: t('Préparation', 'Preparing'), returning: t('Retour au direct', 'Returning live'), delayed: t('Délai actif', 'Delay active'), live: t('Direct', 'Live') };
  const live = summarizeLive(status, engine.routes);
  const { connected, issue, ready, actual, mixed, mode, target, preparing, disconnected, state, draining, drainRemainingMs } = live;
  const unreachable = !status && !!engine.error;
  const tone = issue || draining ? 'warning' : disconnected ? '' : 'online';
  const chosen = (value: number) => isChosenDelay({ value, actual, mixed, preparing, disconnected, issue: !!issue });
  const caption = unreachable ? t('Open-Delay injoignable', 'Open-Delay unreachable')
    : draining ? t(`VIDAGE · ${Math.ceil(drainRemainingMs / 1000)} s`, `DRAINING · ${Math.ceil(drainRemainingMs / 1000)} s`)
    : issue ? t('Vérifiez vos sorties', 'Check your outputs')
    : disconnected ? t('Aucune sortie connectée', 'No connected output')
    : mixed ? t('Délai minimum des sorties', 'Minimum output delay')
    : state === 'returning' ? t('Retour au direct · 0 s', 'Returning to live · 0 s')
    : preparing && target > 0 ? t(`Préparation · ${Math.max(0, Math.ceil((target - ready) / 1000))} s`, `Preparing · ${Math.max(0, Math.ceil((target - ready) / 1000))} s`)
    : t('Délai effectif', 'Effective delay');
  return <MotionConfig reducedMotion="user"><div className="dock-shell"><div className={`dock ${outputs.length >= 2 ? 'has-outputs' : ''}`} data-state={state}>
    <header className="dock-head">
      <BrandMark className="dock-brand" size={15}/>
      <span role="status" className={`dock-state ${tone}`}><span key={tone || 'off'} className="status-dot"/><span key={unreachable ? 'offline' : liveStateLabel(live, t)} className="state-label">{unreachable ? t('Hors ligne', 'Offline') : liveStateLabel(live, t)}</span></span>
      {/* Desktop attached: POST /api/v1/focus; otherwise (engine alone) the full interface opens in a new tab. */}
      <a className="icon-button dock-open" href={FULL_APP} target="_blank" rel="noopener noreferrer" aria-label={openLabel} title={openLabel} onClick={openApp}><Icon name="external" size={15}/></a>
    </header>
    {blocked && <p className="dock-blocked" role="status"><a href={FULL_APP} target="_blank" rel="noopener noreferrer" onClick={() => setBlocked(false)}>{t('Ouvrir Open-Delay dans un onglet', 'Open Open-Delay in a tab')}<Icon name="external" size={13}/></a></p>}
    {engine.error && status && <div className="dock-error" role="alert"><p title={t(engine.error.fr, engine.error.en)}>{t(engine.error.fr, engine.error.en)}</p><button type="button" className="icon-button" aria-label={t('Fermer le message', 'Dismiss the message')} title={t('Fermer le message', 'Dismiss the message')} onClick={() => engine.setError(null)}><Icon name="close" size={14}/></button></div>}
    <section className="dock-readout" aria-label={t('Délai', 'Delay')}>
      <p className={`dock-delay ${tone} ${disconnected ? 'empty' : ''}`}><b>{disconnected ? '—' : <RollingNumber value={String(Math.floor(actual / 1000))}/>}</b>{!disconnected && <small>s</small>}</p>
      <p className="dock-caption">{caption}</p>
      {preparing && target > 0 && !draining && <Meter className="dock-progress" label={t('Progression de la préparation', 'Preparation progress')} max={Math.max(1, target)} value={Math.min(ready, target)}/>}
    </section>
    <div className="dock-presets" role="group" aria-label={t('Préréglages de délai', 'Delay presets')}>
      {presets.map(value => <button key={value} type="button" aria-pressed={chosen(value)} className={chosen(value) ? 'chosen' : ''} disabled={disconnected || busy || draining} onClick={() => void run(delayCommand(value, live))}>{value}<small>s</small></button>)}
    </div>
    <div className="dock-actions">
      <button type="button" className={`button secondary dock-live ${state === 'live' ? 'chosen' : ''}`} aria-pressed={state === 'live'} aria-label={t('Revenir au direct', 'Go live')} disabled={disconnected || draining} onClick={() => { cut.current?.disarm(); void run({ action: 'go_live' }); }}><Icon name="routes" size={15}/><span className="dock-live-long">{t('Revenir au direct', 'Go live')}</span><span className="dock-live-short">{t('Direct', 'Live')}</span></button>
      <CutControls compact handle={cut} key={engine.preferences?.hotkeys.dump_seconds ?? 5} connected={connected} run={run} initialSeconds={engine.preferences?.hotkeys.dump_seconds ?? 5} mode={mode} t={t} draining={draining} drainRemainingMs={drainRemainingMs}/>
    </div>
    {outputs.length >= 2 && <ul className="dock-outputs" aria-label={t('Sorties', 'Outputs')}>
      {outputs.map(route => {
        const runtime = status?.routes.find(item => item.id === route.id);
        // A route moving to 0 s is a return to live, not a preparation.
        const base = routeStateKey(runtime);
        const key = base === 'preparing' && runtime?.desired_delay_ms === 0 ? 'returning' : base;
        const tone = ['degraded', 'recovering', 'error'].includes(key) ? 'warning' : runtime?.is_connected ? 'online' : '';
        return <li key={route.id}><span className="dock-output-name" title={route.name}>{route.name}</span><span className={`dock-output-state ${tone}`}><span key={key} className="status-dot" aria-hidden="true"/>{stateLabels[key]}{!route.include_in_group && <span className="dock-output-outside" title={t('Hors groupe : les commandes du dock ne la pilotent pas', 'Not grouped: the dock commands do not control it')}><span className="outside-long"> · {t('hors groupe', 'not grouped')}</span><span className="outside-short" aria-hidden="true">{t('hors', 'solo')}</span></span>}</span><b className="dock-output-delay">{runtime?.is_connected ? `${Math.floor(runtime.effective_delay_ms / 1000)} s` : '—'}</b></li>;
      })}
    </ul>}
    <div className="dock-foot">
      <ModeSwitch group="dock-mode" className="dock-mode" iconSize={14} status={status} busy={busy} blocked={draining} run={run} t={t}/>
    </div>
  </div></div></MotionConfig>;
}
