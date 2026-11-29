import { useEffect, useRef, useState } from 'react';
import { MotionConfig } from 'motion/react';
import { useEngine } from '../useEngine';
import { isChosenDelay } from '../engineLogic';
import { delayCommand, liveStateLabel, summarizeLive } from '../liveControl';
import type { Language } from '../types';
import { AppIcon as Icon } from './AppIcon';
import { BrandMark } from './Brand';
import { CutControls } from './CutControls';
import type { CutHandle } from './CutControls';
import { ModeSwitch } from './ModeSwitch';
import './DockView.css';

const presets = [15, 30, 60];

/**
 * OBS browser dock (`/dock`). A dock has no minimum size, so this is a separate, minimal
 * view in the spirit of the Stream Deck keys: state and effective delay first, delay
 * presets, Direct / Cut / Panic (same two-click safety as the dashboard) and the delay
 * mode when there is room. It reads and controls the same engine as the dashboard;
 * shortcuts work while the dock has focus (see useEngine).
 */
export function DockView() {
  // Shortcuts never cut or panic in one press here: they arm the button like a first click.
  const cut = useRef<CutHandle>(null);
  const engine = useEngine({ interceptHotkey: command => {
    if (command.action !== 'dump' && command.action !== 'panic') return false;
    cut.current?.request(command.action);
    return true;
  } });
  const { status, busy, run } = engine;
  const [lang, setLang] = useState<Language>(() => { try { return localStorage.getItem('open-delay.language') === 'en' ? 'en' : 'fr'; } catch { return 'fr'; } });
  useEffect(() => {
    const saved = engine.preferences?.language;
    if (!saved) return;
    setLang(saved);
    try { localStorage.setItem('open-delay.language', saved); } catch { /* Browser storage is optional. */ }
  }, [engine.preferences?.language]);
  useEffect(() => { document.documentElement.lang = lang; document.title = 'Open-Delay · Dock'; }, [lang]);
  const t = (fr: string, en: string) => lang === 'fr' ? fr : en;
  const live = summarizeLive(status, engine.routes);
  const { connected, issue, ready, actual, mixed, mode, target, preparing, disconnected, state } = live;
  const unreachable = !status && !!engine.error;
  const tone = issue ? 'warning' : disconnected ? '' : 'online';
  const chosen = (value: number) => isChosenDelay({ value, actual, mixed, preparing, disconnected, issue: !!issue });
  const caption = unreachable ? t('Open-Delay injoignable', 'Open-Delay unreachable')
    : issue ? t('Vérifiez vos sorties', 'Check your outputs')
    : disconnected ? t('Aucune sortie connectée', 'No connected output')
    : mixed ? t('Délai minimum des sorties', 'Minimum output delay')
    : preparing && target > 0 ? t(`Préparation · ${Math.max(0, Math.ceil((target - ready) / 1000))} s`, `Preparing · ${Math.max(0, Math.ceil((target - ready) / 1000))} s`)
    : t('Délai effectif', 'Effective delay');
  return <MotionConfig reducedMotion="user"><div className="dock-shell"><div className="dock" data-state={state}>
    <header className="dock-head">
      <BrandMark className="dock-brand" size={15}/>
      <span role="status" className={`dock-state ${tone}`}><span className="status-dot"/>{unreachable ? t('Hors ligne', 'Offline') : liveStateLabel(live, t)}</span>
      {/* No route from a dock to the desktop window: the full interface opens in a new window. */}
      <a className="icon-button dock-open" href="/?page=dashboard&full=1" target="_blank" rel="noopener noreferrer" aria-label={t('Ouvrir Open-Delay en entier', 'Open the full Open-Delay')} title={t('Ouvrir Open-Delay en entier', 'Open the full Open-Delay')}><Icon name="external" size={15}/></a>
    </header>
    {engine.error && status && <div className="dock-error" role="alert"><p title={t(engine.error.fr, engine.error.en)}>{t(engine.error.fr, engine.error.en)}</p><button type="button" className="icon-button" aria-label={t('Fermer le message', 'Dismiss the message')} title={t('Fermer le message', 'Dismiss the message')} onClick={() => engine.setError(null)}><Icon name="close" size={14}/></button></div>}
    <section className="dock-readout" aria-label={t('Délai', 'Delay')}>
      <p className={`dock-delay ${tone} ${disconnected ? 'empty' : ''}`}><b>{disconnected ? '—' : Math.floor(actual / 1000)}</b>{!disconnected && <small>s</small>}</p>
      <p className="dock-caption">{caption}</p>
      {preparing && target > 0 && <progress className="dock-progress" aria-label={t('Progression de la préparation', 'Preparation progress')} max={Math.max(1, target)} value={Math.min(ready, target)}/>}
    </section>
    <div className="dock-presets" role="group" aria-label={t('Préréglages de délai', 'Delay presets')}>
      {presets.map(value => <button key={value} type="button" aria-pressed={chosen(value)} className={chosen(value) ? 'chosen' : ''} disabled={disconnected || busy} onClick={() => void run(delayCommand(value, live))}>{value}<small>s</small></button>)}
    </div>
    <div className="dock-actions">
      <button type="button" className={`button secondary dock-live ${state === 'live' ? 'chosen' : ''}`} aria-pressed={state === 'live'} aria-label={t('Revenir au direct', 'Go live')} disabled={disconnected} onClick={() => void run({ action: 'go_live' })}><Icon name="routes" size={15}/><span className="dock-live-long">{t('Revenir au direct', 'Go live')}</span><span className="dock-live-short">{t('Direct', 'Live')}</span></button>
      <CutControls compact handle={cut} key={engine.preferences?.hotkeys.dump_seconds ?? 5} connected={connected} run={run} initialSeconds={engine.preferences?.hotkeys.dump_seconds ?? 5} mode={mode} t={t}/>
    </div>
    <div className="dock-foot">
      <ModeSwitch group="dock-mode" className="dock-mode" iconSize={14} status={status} busy={busy} run={run} t={t}/>
    </div>
  </div></div></MotionConfig>;
}
