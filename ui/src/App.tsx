import { Fragment, lazy, Suspense, useEffect, useRef, useState } from 'react';
import { MotionConfig } from 'motion/react';
import { listen } from '@tauri-apps/api/event';
import type { ChangeEvent, CSSProperties, FormEvent, ReactNode, Ref } from 'react';
import { api, ApiError, apiErrorReasons, applyDesktopPreferences, editPreferences, isDesktop, openStreamDeckPluginDownload, retryService, streamDeckReleasesUrl, testAlertSound } from './api';
import type { AlertSoundKind } from './api';
import { useEngine } from './useEngine';
import { DestinationServerPicker, EngineResources } from './components/Resources';
import { useUpdates } from './useUpdates';
import { defaultAlerts, platforms } from './types';
import type { AlertsPreferences, Language, Preferences, RouteConfig, RouteStatus } from './types';
import { canonicalHotkey, isAllowedHotkey } from './hotkeys';
import { StreamDeckPreview } from './components/StreamDeckPreview';
import { SetupProgress } from './components/SetupProgress';
import { SelectField } from './components/SelectField';
import { invalidMirrorIds, MirrorsEditor } from './components/MirrorsEditor';
import { mergeSavedPreferences } from './preferences';
import { bufferOptions, describeError, isChosenDelay, rebasePreferences, routeStateKey, uniqueRouteIdentity } from './engineLogic';
import type { Problem } from './engineLogic';
import { delayCommand, liveStateLabel, summarizeLive } from './liveControl';
import { AppIcon as Icon } from './components/AppIcon';
import { CutControls } from './components/CutControls';
import type { CutHandle } from './components/CutControls';
import { ModeSwitch } from './components/ModeSwitch';
import { Tip } from './components/Tip';
import { SecondsField } from './components/SecondsField';
import { Wordmark as Logo, BrandMark } from './components/Brand';
import { ServiceLogo } from './components/ServiceLogo';
import { Modal as Dialog } from './components/Modal';
import { Notifications, notify } from './components/Notifications';
import { RouteWarnings } from './components/RouteWarnings';
import { LanPanel, useLan } from './components/LanAccess';
import { SegmentIndicator, SubTabs, TabPanel } from './components/SubTabs';
import { visibleWarnings } from './warnings';
import { OutputsContext, OutputsPill } from './components/OutputsPill';
import { StreamSummary } from './components/StreamSummary';
import { RollingNumber } from './components/RollingNumber';
import { Meter } from './components/Meter';

type Page = 'dashboard' | 'routes' | 'overlay' | 'streamdeck' | 'setup' | 'help' | 'settings';
type Translate = (fr: string, en: string) => string;
type Engine = ReturnType<typeof useEngine>;
const WelcomeIntro = lazy(() => import('./components/WelcomeIntro').then(module => ({ default: module.WelcomeIntro })));
const OverlayEditor = lazy(() => import('./components/OverlayEditor').then(module => ({ default: module.OverlayEditor })));
const QuickStart = lazy(() => import('./components/QuickStart').then(module => ({ default: module.QuickStart })));
const Faq = lazy(() => import('./components/Faq').then(module => ({ default: module.Faq })));
const UpdatePanel = lazy(() => import('./components/UpdatePanel').then(module => ({ default: module.UpdatePanel })));
type Navigate = (page: Page, tab?: string) => void;
const pages: { id: Page; fr: string; en: string; icon: string }[] = [
  { id: 'dashboard', fr: 'Tableau de bord', en: 'Dashboard', icon: 'dashboard' }, { id: 'routes', fr: 'Multi-stream', en: 'Multi-stream', icon: 'routes' }, { id: 'overlay', fr: 'Overlay', en: 'Overlay', icon: 'overlay' }, { id: 'streamdeck', fr: 'Stream Deck', en: 'Stream Deck', icon: 'deck' }, { id: 'setup', fr: 'Configuration', en: 'Setup', icon: 'setup' }, { id: 'help', fr: 'Aide', en: 'Help', icon: 'help' }, { id: 'settings', fr: 'Paramètres', en: 'Settings', icon: 'settings' },
];
function initialPage(): Page { const value = new URLSearchParams(location.search).get('page'); return pages.some(item => item.id === value) ? value as Page : 'dashboard'; }
/** The selected sub-tab, or the first one when the requested id is unknown. */
function pick<T extends string>(ids: readonly T[], value?: string): T { return ids.find(id => id === value) ?? ids[0]; }
function isServerUrl(value: string) {
  try {
    const url = new URL(value);
    return ['rtmp:', 'rtmps:'].includes(url.protocol) && !!url.hostname && !url.username && !url.password && !url.search && !url.hash;
  } catch { return false; }
}
/** Page heading: the outputs state sits right of the title; `children` (sub-tabs, an action) end the row. */
function Title({ title, children }: { title: string; children?: ReactNode }) { return <div className="page-title"><div className="page-heading"><h1>{title}</h1><OutputsPill/></div>{children}</div>; }
function Panel({ title, children, className = '' }: { title?: string; children: ReactNode; className?: string }) { return <section className={`panel ${className}`}>{title && <h2>{title}</h2>}{children}</section>; }
/** UR2: the `~<secret>` suffix of a LAN address stays masked until asked; Copy always copies the full address. */
const SECRET_MASK = '••••••••';
function Copy({ value, t }: { value: string; t: Translate }) {
  // Reveal and copy feedback belong to one address: a new value (regenerated secret) starts masked.
  const [feedback, setFeedback] = useState<{ value: string; state: 'copied' | 'failed' } | null>(null);
  const [revealedValue, setRevealedValue] = useState<string | null>(null);
  const state = feedback?.value === value ? feedback.state : 'idle';
  const revealed = revealedValue === value;
  const secretAt = value.lastIndexOf('~');
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  if (value.includes(':0/')) return <p className="muted">{t('Connectez le moteur pour obtenir l’adresse attribuée.', 'Connect the engine to get the allocated address.')}</p>;
  const shown = secretAt < 0 || revealed ? value : `${value.slice(0, secretAt + 1)}${SECRET_MASK}`;
  const reveal = revealed ? t('Masquer le secret', 'Hide the secret') : t('Afficher le secret', 'Show the secret');
  // Long addresses wrap after a "/" rather than in the middle of a path.
  return <div className="copy-field"><code>{shown.split('/').map((part, index, parts) => <Fragment key={index}>{part}{index < parts.length - 1 && <>/<wbr/></>}</Fragment>)}</code>{secretAt >= 0 && <button type="button" className="icon-button" aria-label={reveal} title={reveal} onClick={() => setRevealedValue(revealed ? null : value)}><Icon name={revealed ? 'hide' : 'show'}/></button>}<button type="button" className="icon-button" aria-label={t('Copier', 'Copy')} title={t('Copier', 'Copy')} onClick={() => { void navigator.clipboard.writeText(value).then(() => { setFeedback({ value, state: 'copied' }); notify.success(t('Adresse copiée', 'Address copied')); clearTimeout(timer.current); timer.current = setTimeout(() => setFeedback(null), 2200); }).catch(() => { clearTimeout(timer.current); setFeedback({ value, state: 'failed' }); setRevealedValue(value); }); }}><Icon name={state === 'copied' ? 'check' : 'copy'}/></button>{state !== 'idle' && <span role="status" className="copy-feedback">{state === 'copied' ? t('Copié', 'Copied') : t('Sélectionnez le texte pour copier', 'Select the text to copy')}</span>}</div>;
}
function StatePill({ route, t }: { route?: RouteStatus; t: Translate }) {
  const state = routeStateKey(route);
  const labels = { degraded: t('DÉGRADÉ', 'DEGRADED'), recovering: t('RECONNEXION', 'RECOVERING'), error: t('ERREUR', 'ERROR'), waiting: t('EN ATTENTE', 'WAITING'), preparing: t('PRÉPARATION', 'PREPARING'), delayed: t('DÉLAI ACTIF', 'DELAY ACTIVE'), live: t('DIRECT', 'LIVE') };
  return <span className={`state-pill ${['degraded', 'recovering', 'error'].includes(state) ? 'warning' : state === 'waiting' ? '' : 'connected'}`}><i key={state}/><span key={labels[state]} className="state-label">{labels[state]}</span></span>;
}
export function App() {
  // Browser shortcuts (OBS dock with the full app, browser): Cut and Panic are armed on the dashboard, never sent in one press.
  const drainingHotkeys = useRef(false);
  const cutHandle = useRef<CutHandle>(null);
  const engine = useEngine({ interceptHotkey: command => {
    if (command.action === 'dump' || command.action === 'panic') {
      if (cutHandle.current) cutHandle.current.request(command.action);
      else notify(t('Couper et Panique se confirment depuis le tableau de bord.', 'Cut and Panic are confirmed from the dashboard.'));
      return true;
    }
    return drainingHotkeys.current;
  } });
  const updates = useUpdates();
  const [page, setPage] = useState<Page>(initialPage);
  // Last sub-tab of each page, kept while moving between pages (and in the URL for the OBS dock).
  const [tabs, setTabs] = useState<Partial<Record<Page, string>>>(() => { const tab = new URLSearchParams(location.search).get('tab'); return tab ? { [initialPage()]: tab } : {}; });
  const [lang, setLang] = useState<Language>(() => { try { return localStorage.getItem('open-delay.language') === 'en' ? 'en' : 'fr'; } catch { return 'fr'; } });
  const [savingLanguage, setSavingLanguage] = useState(false);
  const [hasUnsavedChanges, setHasUnsavedChanges] = useState(false);
  const [pendingPage, setPendingPage] = useState<{ page: Page; tab?: string } | null>(null);
  const [setupOpen, setSetupOpen] = useState(false);
  const [introOpen, setIntroOpen] = useState(false);
  const [introSeen, setIntroSeen] = useState(() => { try { return localStorage.getItem('open-delay.intro-v1') === 'seen'; } catch { return false; } });
  const [dismissedOnboarding, setDismissedOnboarding] = useState(false);
  const t: Translate = (fr, en) => lang === 'fr' ? fr : en;
  useEffect(() => { document.documentElement.lang = lang; try { localStorage.setItem('open-delay.language', lang); } catch { /* Browser storage is optional; engine persists preferences. */ } }, [lang]);
  useEffect(() => { if (engine.preferences?.language) setLang(engine.preferences.language); }, [engine.preferences?.language]);
  const changeLanguage = async (value: Language) => {
    if (lang === value) return;
    const previous = lang;
    setLang(value);
    if (!engine.preferences) return;
    setSavingLanguage(true);
    try {
      const saved = await editPreferences(current => ({ ...current, language: value }));
      setLang(saved.preferences.language);
    } catch (cause) {
      setLang(previous);
      engine.setError(describeError(cause));
      return;
    } finally {
      setSavingLanguage(false);
    }
    await engine.refresh().catch(cause => engine.setError(describeError(cause)));
  };
  const routeStates = engine.status?.routes ?? [];
  drainingHotkeys.current = routeStates.some(route => route.is_connected && route.draining);
  const updateAvailable = updates.status?.phase === 'available';
  const connected = routeStates.filter(route => route.is_connected);
  const showInUrl = (target: Page, tab?: string) => { const url = new URL(location.href); url.searchParams.set('page', target); if (tab) url.searchParams.set('tab', tab); else url.searchParams.delete('tab'); history.replaceState(null, '', url); };
  const selectTab = (tab: string) => { setTabs(current => ({ ...current, [page]: tab })); showInUrl(page, tab); };
  const changePage = (target: Page, tab?: string) => { setHasUnsavedChanges(false); setPendingPage(null); setPage(target); if (tab) setTabs(current => ({ ...current, [target]: tab })); showInUrl(target, tab ?? tabs[target]); requestAnimationFrame(() => document.getElementById('main')?.focus()); };
  // Sub-tabs of one page share its draft, so only leaving the page asks about unsaved changes.
  const navigate: Navigate = (target, tab) => { if (target === page) { if (tab) selectTab(tab); return; } if (hasUnsavedChanges) setPendingPage({ page: target, tab }); else changePage(target, tab); };
  useEffect(() => {
    const nav = document.querySelector<HTMLElement>('.sidebar nav');
    const selected = nav?.querySelector<HTMLElement>('[aria-current="page"]');
    if (!nav || !selected) return;
    const ensureVisible = () => {
      if (nav.scrollWidth <= nav.clientWidth) return;
      const bounds = nav.getBoundingClientRect();
      const item = selected.getBoundingClientRect();
      if (item.left < bounds.left) nav.scrollTo({ left: nav.scrollLeft + item.left - bounds.left });
      else if (item.right > bounds.right) nav.scrollTo({ left: nav.scrollLeft + item.right - bounds.right });
    };
    ensureVisible();
    const observer = new ResizeObserver(ensureVisible);
    observer.observe(nav);
    return () => observer.disconnect();
  }, [page, lang]);
  const showIntro = introOpen || (!!engine.preferences && !engine.preferences.onboarding_complete && !introSeen);
  const completeIntro = () => { setIntroOpen(false); setIntroSeen(true); try { localStorage.setItem('open-delay.intro-v1', 'seen'); } catch { /* Still dismissed for this session. */ } };
  const showOnboarding = !showIntro && (setupOpen || (!!engine.preferences && !engine.preferences.onboarding_complete && !dismissedOnboarding));
  const apiPort = engine.status?.endpoints ? Number(new URL(engine.status.endpoints.api_base).port) : 0;
  // G: the OBS dock brought this window forward (POST /api/v1/focus) and asks for a page.
  // Only events sent to this window count. While a dialog is open (a destination
  // form, a confirmation), the page change waits for it to close so no draft is lost;
  // unsaved page edits still go through the usual "unsaved changes" prompt.
  const navigateRef = useRef(navigate);
  useEffect(() => { navigateRef.current = navigate; });
  useEffect(() => {
    if (!isDesktop()) return;
    let stopped = false; let remove: (() => void) | undefined; let waiting: MutationObserver | undefined;
    const dialogOpen = () => !!document.querySelector('[role="dialog"], [role="alertdialog"]');
    const open = (target: Page) => {
      waiting?.disconnect(); waiting = undefined;
      if (!dialogOpen()) { navigateRef.current(target); return; }
      waiting = new MutationObserver(() => { if (dialogOpen()) return; waiting?.disconnect(); waiting = undefined; navigateRef.current(target); });
      waiting.observe(document.body, { childList: true, subtree: true });
    };
    void listen<unknown>('focus-page', event => { const target = event.payload; if (typeof target === 'string' && pages.some(item => item.id === target)) open(target as Page); }, { target: 'main' })
      .then(unlisten => { if (stopped) unlisten(); else remove = unlisten; }).catch(() => undefined);
    return () => { stopped = true; remove?.(); waiting?.disconnect(); };
  }, []);
  return <MotionConfig reducedMotion="user"><div className="app-shell">
    <a className="skip-link" href="#main">{t('Aller au contenu', 'Skip to content')}</a>
    <aside className="sidebar"><a href="?page=dashboard" className="brand-link" aria-label="Open-Delay" onClick={event => { event.preventDefault(); navigate('dashboard'); }}><Logo/></a>
      <nav aria-label={t('Navigation principale', 'Main navigation')}>{pages.map(item => <button key={item.id} className={`nav-item ${page === item.id ? 'selected' : ''} ${item.id === 'help' ? 'nav-spacer' : ''}`} aria-current={page === item.id ? 'page' : undefined} onClick={() => navigate(item.id, item.id === 'settings' && updateAvailable ? 'updates' : undefined)}>{page === item.id && <SegmentIndicator group="main-nav" radius={8}/>}<Icon name={item.icon}/><span>{t(item.fr, item.en)}</span>{item.id === 'settings' && updateAvailable && <span className="update-nav-badge">{t('MAJ', 'NEW')}</span>}</button>)}</nav>
      <div className="sidebar-bottom"><span className="version">Open-Delay <span className="version-number">{engine.status?.version ?? '—'}</span></span><div className="language-switch segmented" role="group" aria-label={t('Langue', 'Language')}>{(['fr', 'en'] as const).map(value => <button key={value} aria-pressed={lang === value} disabled={savingLanguage} onClick={() => void changeLanguage(value)}>{lang === value && <SegmentIndicator group="language" radius={5}/>}{value.toUpperCase()}</button>)}</div></div>
    </aside>
    <OutputsContext.Provider value={{ unreachable: !!engine.error && !engine.status, connected: connected.length, t }}><div className="app-main">
      <main id="main" tabIndex={-1}>{engine.error && <div className="error-banner" role="alert"><Icon name="warn"/><div><strong>{engine.status ? t('Action à vérifier.', 'Check the last action.') : t('Le moteur est injoignable.', 'The engine is unavailable.')}</strong><p>{t(engine.error.fr, engine.error.en)}</p>{!engine.status && <p>{t('Démarrez Open-Delay ou vérifiez que ses ports sont disponibles.', 'Start Open-Delay or check that its ports are available.')}</p>}</div><button className="button quiet" onClick={() => { engine.setError(null); void engine.refresh().catch(cause => engine.setError(describeError(cause))); }}>{t('Réessayer', 'Retry')}</button></div>}
        {!engine.status && isDesktop() && <Panel title={t('Connexion au moteur', 'Engine connection')}><p>{t('Attribuer automatiquement deux ports libres sans toucher aux autres applications.', 'Automatically allocate two free ports without touching other applications.')}</p><button className="button secondary" onClick={() => void retryService(0, 0).then(engine.reconnect).catch(cause => engine.setError(describeError(cause)))}>{t('Relancer avec des ports libres', 'Retry with free ports')}</button></Panel>}
        {routeStates.filter(route => route.error).map(route => <div className="error-banner" role="alert" key={route.id}><Icon name="warn"/><div><strong>{engine.routes.find(item => item.id === route.id)?.name ?? route.id}</strong><p>{route.error}</p></div></div>)}
        <Suspense fallback={null}><div key={page} className="page-view">
          {page === 'dashboard' && <Dashboard engine={engine} t={t} navigate={navigate} startSetup={() => setSetupOpen(true)} cutHandle={cutHandle}/>}
          {page === 'routes' && <Routes engine={engine} t={t}/>}
          {page === 'overlay' && <OverlayEditor tab={tabs.overlay} setTab={selectTab} onDirtyChange={setHasUnsavedChanges} t={t} lang={lang} routes={engine.routes} status={engine.transportError ? null : engine.status} port={apiPort}/>}
          {page === 'streamdeck' && <StreamDeck t={t} port={apiPort}/>}
          {page === 'setup' && <Setup engine={engine} t={t} tab={tabs.setup} setTab={selectTab} start={() => setSetupOpen(true)} replayIntro={() => setIntroOpen(true)}/>}
          {page === 'help' && <Help engine={engine} t={t} lang={lang} tab={tabs.help} setTab={selectTab} navigate={navigate}/>}
          {page === 'settings' && <Settings engine={engine} t={t} tab={tabs.settings} setTab={selectTab} onDirtyChange={setHasUnsavedChanges} updateAvailable={updateAvailable} updatesPanel={<UpdatePanel updates={updates} engineReady={!!engine.status && !engine.transportError} active={!!engine.status?.routes.some(route => route.is_connected)} t={t}/>}/>}
        </div></Suspense>
      </main>
    </div></OutputsContext.Provider>
    <Notifications/>
    {pendingPage && <Dialog closeLabel={t('Fermer', 'Close')} title={t('Modifications non enregistrées', 'Unsaved changes')} close={() => setPendingPage(null)}><p>{t('Vos modifications n’ont pas été enregistrées. Restez sur cette page pour les conserver ou quittez sans enregistrer.', 'Your changes have not been saved. Stay on this page to keep them, or leave without saving.')}</p><div className="dialog-actions"><button className="button primary" onClick={() => setPendingPage(null)}>{t('Rester sur cette page', 'Stay on this page')}</button><button className="button quiet" onClick={() => changePage(pendingPage.page, pendingPage.tab)}>{t('Quitter sans enregistrer', 'Leave without saving')}</button></div></Dialog>}
    {showIntro && <Suspense fallback={null}><WelcomeIntro t={t} onComplete={completeIntro} onSetup={() => { completeIntro(); setSetupOpen(true); }}/></Suspense>}
    {showOnboarding && <Onboarding engine={engine} t={t} close={() => { setSetupOpen(false); setDismissedOnboarding(true); }}/>}
  </div></MotionConfig>;
}
function Dashboard({ engine, t, navigate, startSetup, cutHandle }: { engine: Engine; t: Translate; navigate: Navigate; startSetup: () => void; cutHandle: Ref<CutHandle> }) {
  const { status, busy, run } = engine;
  const [seconds, setSeconds] = useState(30);
  const live = summarizeLive(status, engine.routes);
  const { grouped, connected, issue, ready, actual, mixed, mode, target, preparing, disconnected, draining, drainRemainingMs } = live;
  const apply = (delay: number) => void run(delayCommand(delay, live));
  const signalState = liveStateLabel(live, t);
  const enabledRoutes = engine.routes.filter(route => route.enabled);
  // First run: no output yet, so the quick start replaces the (empty) output list.
  const firstRun = !!engine.preferences && !enabledRoutes.length;
  // Variant B2: the only "Go live" button, wide and green, in the emergency row with Cut and Panic (as on the dock and Stream Deck).
  // Never blocked by a running command.
  const goLive = <Tip align="start" className="cut-tip" text={<><b>{t('Revenir au direct', 'Go live')}</b>{draining ? t('Le retour au direct est suspendu pendant le vidage. Annulez-le ou utilisez Panique.', 'Go live is paused during drain. Cancel the drain or use Panic.') : t('Retour au direct en douceur : le différé continue jusqu’à la prochaine image clé du direct, puis la sortie bascule. Les secondes encore en attente sont sautées. Annule aussi une préparation en cours.', 'Smooth return to live: the delayed output continues until the next live keyframe, then switches. Seconds still waiting are skipped. Also cancels a pending preparation.')}<small>{t('Pour ne plus rien diffuser du différé, même une seconde, utilisez Panique.', 'To stop sending delayed content at once, use Panic.')}</small></>}>{tip => <button type="button" className="button live-button" aria-describedby={tip} aria-disabled={disconnected || draining || undefined} onClick={() => { if (disconnected || draining) return; void run({ action: 'go_live' }); }}><Icon name="routes" size={16}/>{t('Revenir au direct', 'Go live')}</button>}</Tip>;
  const resources = <EngineResources t={t} lang={t('fr', 'en') as Language}/>;
  return <div className="dashboard-page">
    <div className="page-title"><div className="page-heading"><h1>{t('Contrôle du direct', 'Live control')}</h1><OutputsPill/></div><button className="text-button" onClick={() => navigate('setup')}>{t('Configurer mon stream', 'Set up my stream')}<Icon name="arrow" size={16}/></button></div>
    {firstRun && <QuickStart available={!!status} t={t} configure={startSetup}/>}
    <section className="delay-stage" aria-labelledby="stage-title">
      <div className="stage-heading"><div className="stage-title"><h2 id="stage-title">{t('Signal de sortie', 'Output signal')}</h2><span role="status" className={`signal-indicator ${issue || draining ? 'warning' : disconnected ? '' : 'online'}`}><span key={issue ? 'warning' : draining ? 'draining' : disconnected ? 'off' : 'online'} className="status-dot"/><span key={signalState} className="state-label">{signalState}</span></span><p className="command-scope">{t(`Groupe · ${connected.length}/${grouped.length} connectée(s)`, `Group · ${connected.length}/${grouped.length} connected`)}</p></div></div>
      <div className="stage-readout">
        <div className="stage-delay"><p id="delay-label" className="delay-label">{mixed ? t('DÉLAI MINIMUM DES SORTIES', 'MINIMUM OUTPUT DELAY') : t('DÉLAI EFFECTIF', 'EFFECTIVE DELAY')}</p><div className={`delay-number ${actual > 0 && !issue && !preparing && !draining ? 'active' : ''} ${disconnected ? 'empty' : ''}`}>{disconnected ? <span>—</span> : <RollingNumber value={String(Math.floor(actual / 1000))}/>}{!disconnected && <small>s</small>}</div><div className="delay-context">{issue ? t('Vérifiez l’état de vos sorties ci-dessous.', 'Check your output states below.') : disconnected ? <><span className="status-dot"/>{t('En attente d’une sortie connectée', 'Waiting for a connected output')}</> : draining ? t('Le différé restant se vide.', 'The remaining delay is draining.') : mixed ? t('Les sorties ont des délais différents', 'Outputs have different delays') : actual > 0 ? <><span className="status-dot"/>{t('Votre sortie est retardée', 'Your output is delayed')}</> : preparing ? t('Le direct continue pendant la préparation', 'Live continues while preparing') : t('Vous êtes en direct', 'You are live')}</div></div>
      <div className="stage-side"><ModeSwitch group="delay-mode" tips status={status} busy={busy} blocked={draining} run={run} t={t}/><div className="buffer-display" aria-label={t(`Historique disponible : ${Math.floor(ready / 1000)} secondes. Délai effectif : ${Math.floor(actual / 1000)} secondes.`, `Available history: ${Math.floor(ready / 1000)} seconds. Effective delay: ${Math.floor(actual / 1000)} seconds.`)}><div className="buffer-labels"><span>{t('HISTORIQUE DISPONIBLE', 'AVAILABLE HISTORY')} · {Math.floor(ready / 1000)}s</span><span>{t('MAINTENANT', 'NOW')}</span></div><div className="buffer-track"><span className="buffer-fill" style={{transform: `scaleX(${ready > 0 ? 1 : 0})`}}/>{!disconnected && !mixed && ready > 0 && <span className="buffer-rail-clip"><span className="buffer-rail" style={{transform: `translateX(${Math.max(0, Math.min(100, (ready - actual) / ready * 100))}%)`}}><span className="buffer-marker"/></span></span>}</div><div className="buffer-caption"><span>{t('Consigne', 'Target')} · {Math.round(target / 1000)}s</span><span>{mixed ? t('Sorties avec délais différents', 'Outputs have different delays') : t('Position du signal envoyé', 'Outgoing signal position')}</span></div></div></div>
      </div>
      {draining && <div className="drain-banner" role="status"><strong>{t('VIDAGE', 'DRAINING')} · {Math.ceil(drainRemainingMs / 1000)} s</strong><span>{t('Le retour au direct et les réglages de délai sont suspendus.', 'Go live and delay changes are paused.')}</span></div>}
      <div className="delay-controls"><div className="presets">{[15, 30, 60].map((value, index) => <button key={value} disabled={disconnected || busy || draining} aria-pressed={isChosenDelay({ value, actual, mixed, preparing, disconnected, issue: !!issue })} className={isChosenDelay({ value, actual, mixed, preparing, disconnected, issue: !!issue }) ? 'chosen' : ''} onClick={() => apply(value)}><strong>{value}<small>s</small></strong><span>{[t('COURT', 'SHORT'), t('MOYEN', 'MEDIUM'), t('LONG', 'LONG')][index]}</span></button>)}</div><form className="custom-delay" onSubmit={event => { event.preventDefault(); if (!draining) apply(seconds); }}><label className="sr-only" htmlFor="custom-delay">{t('Délai personnalisé en secondes', 'Custom delay in seconds')}</label><div className="stepper"><button type="button" aria-label={t('Réduire le délai', 'Decrease delay')} disabled={seconds === 0 || draining} onClick={() => setSeconds(value => Math.max(0, value - 1))}>−</button><div><SecondsField id="custom-delay" min={0} max={600} required disabled={draining} value={seconds} change={setSeconds}/><span>sec</span></div><button type="button" aria-label={t('Augmenter le délai', 'Increase delay')} disabled={seconds === 600 || draining} onClick={() => setSeconds(value => Math.min(600, value + 1))}>+</button></div><button className="button primary" disabled={(busy && seconds !== 0) || disconnected || draining}>{busy && seconds !== 0 ? t('En cours…', 'Working…') : seconds === 0 ? t('Revenir au direct', 'Go live') : !disconnected && delayCommand(seconds, live).action === 'prepare_delay' ? t('Préparer puis activer', 'Prepare & enable') : t('Appliquer le délai', 'Apply delay')}<Icon name="arrow" size={16}/></button></form></div>
      {/* Remounted when the saved cut length changes. */}<CutControls lead={goLive} handle={cutHandle} key={engine.preferences?.hotkeys.dump_seconds ?? 5} connected={connected} run={run} initialSeconds={engine.preferences?.hotkeys.dump_seconds ?? 5} mode={mode} t={t} draining={draining} drainRemainingMs={drainRemainingMs}/>
      {preparing && target > 0 && !draining && <div className="preparation"><div><span>{t('Préparation du délai', 'Preparing delay')}</span><b>{Math.max(0, Math.ceil((target - ready) / 1000))}s</b></div><Meter label={t('Progression de la préparation', 'Preparation progress')} max={Math.max(1, target)} value={Math.min(ready, target)}/><button onClick={() => void run({ action: 'go_live' })} className="text-button">{t('Annuler et rester en direct', 'Cancel and stay live')}</button></div>}
    </section>
    {firstRun ? resources : <section className="outputs" aria-labelledby="outputs-title">
      <div className="section-heading"><h2 id="outputs-title">{t('Vos sorties', 'Your outputs')}</h2>{resources}<button className="text-button" onClick={() => navigate('routes')}>{t('Gérer les destinations', 'Manage destinations')}<Icon name="arrow" size={15}/></button></div>
      {status && !status.routes.some(route => route.is_connected) && <p className="outputs-hint">{t('Démarrez le stream dans OBS : aucun signal reçu pour l’instant.', 'Start streaming in OBS: no signal received yet.')}<button className="text-button" onClick={() => navigate('setup', 'assistant')}>{t('Assistant', 'Assistant')}<Icon name="arrow" size={14}/></button></p>}
      <div className="destination-grid">{enabledRoutes.map(route => { const runtime = status?.routes.find(item => item.id === route.id); const platform = platforms.find(item => item.id === route.platform); return <div className={`destination-cell ${visibleWarnings(runtime).length ? 'has-warnings' : ''}`} key={route.id}><button className="destination-card" onClick={() => navigate('routes')}><span className="platform-mark" style={{ '--platform': platform?.color ?? '#b29aff' } as CSSProperties}><ServiceLogo service={platform?.id ?? route.platform} size={20}/></span><span className="destination-name"><strong>{route.name}</strong><StatePill route={runtime} t={t}/>{!route.include_in_group && <small className="outside-group">{t('Hors commandes du groupe', 'Excluded from group controls')}</small>}</span><span className="destination-delay"><b>{runtime?.is_connected ? <><RollingNumber value={String(Math.floor(runtime.effective_delay_ms / 1000))}/>s</> : '—'}</b><small>{t('Délai effectif', 'Effective delay')}</small></span></button><RouteWarnings route={runtime} t={t}/></div>; })}</div>
    </section>}
  </div>;
}
function Routes({ engine, t }: { engine: Engine; t: Translate }) {
  const [editing, setEditing] = useState<RouteConfig | null>(null);
  const [choosePlatform, setChoosePlatform] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const [serverInvalid, setServerInvalid] = useState(false);
  const [invalidMirrors, setInvalidMirrors] = useState<string[]>([]);
  const fail = (cause: unknown) => { const problem = describeError(cause); setError(t(problem.fr, problem.en)); };
  const draftFor = (platformId: string): RouteConfig => { const platform = platforms.find(item => item.id === platformId) ?? platforms[platforms.length - 1]; const identity = uniqueRouteIdentity(engine.routes, platform.id); const count = engine.routes.filter(item => item.platform === platform.id).length; return { id: identity, name: count ? `${platform.name} ${count + 1}` : platform.name, platform: platform.id, local_app: identity, upstream_url: platform.server, enabled: true, include_in_group: true, mirrors: [] }; };
  const open = (route: RouteConfig, chooser = false) => { setError(''); setServerInvalid(false); setInvalidMirrors([]); setConfirmRemove(false); setChoosePlatform(chooser); setEditing(route); };
  const save = async (event: FormEvent) => { event.preventDefault(); if (!editing) return; setError(''); setServerInvalid(false); setInvalidMirrors([]); if (!isServerUrl(editing.upstream_url)) { setServerInvalid(true); setError(t('Indiquez une adresse de serveur commençant par rtmp:// ou rtmps://, sans identifiants ni clé de stream.', 'Enter a server address starting with rtmp:// or rtmps://, without credentials or a stream key.')); return; } const invalid = invalidMirrorIds(editing.mirrors ?? []); if (invalid.length) { setInvalidMirrors(invalid); setError(t('Corrigez les adresses des miroirs activés avant d’enregistrer.', 'Fix enabled mirror addresses before saving.')); return; } setSaving(true); try { await api.saveRoute(editing); await engine.refresh(); setEditing(null); } catch (cause) { fail(cause); } finally { setSaving(false); } };
  const remove = () => { if (!editing) return; if (!confirmRemove) { setConfirmRemove(true); return; } setSaving(true); void api.removeRoute(editing.id).then(engine.refresh).then(() => setEditing(null)).catch(fail).finally(() => { setSaving(false); setConfirmRemove(false); }); };
  const order = (route: RouteConfig) => { const index = platforms.findIndex(item => item.id === route.platform); return index < 0 ? platforms.length : index; };
  // Every configured route gets its own card, so several outputs on one platform stay visible and editable.
  const configured = engine.routes.map((route, index) => ({ route, index })).sort((a, b) => order(a.route) - order(b.route) || a.index - b.index).map(item => item.route);
  const unconfigured = platforms.filter(platform => !engine.routes.some(route => route.platform === platform.id));
  const platformOf = (route: RouteConfig) => platforms.find(item => item.id === route.platform) ?? platforms[platforms.length - 1];
  const isNew = !!editing && !engine.routes.some(route => route.id === editing.id);
  const mirrorState = (state: string) => ({ disabled: t('Désactivé', 'Disabled'), missing_key: t('Clé requise', 'Key required'), connecting: t('Connexion…', 'Connecting…'), connected: t('Connecté', 'Connected'), retrying: t('Nouvel essai…', 'Retrying…'), error: t('Erreur', 'Error') }[state] ?? state);
  const card = (platform: typeof platforms[number], route: RouteConfig) => { const runtime = engine.status?.routes.find(item => item.id === route.id); const mirrors = route.mirrors ?? []; return <Panel key={route.id} className="route-card"><div className="route-card-head"><span className="platform-mark" style={{ '--platform': platform.color } as CSSProperties}><ServiceLogo service={platform.id} size={22}/></span><div><h2>{route.name}</h2><StatePill route={runtime} t={t}/>{runtime?.bandwidth_test && <small className="bandwidth-test-indicator">{t('Test de débit OBS actif', 'OBS bandwidth test active')}</small>}{!route.enabled && <small className="route-disabled">{t('Désactivée', 'Disabled')}</small>}<RouteWarnings route={runtime} t={t}/></div></div><p className="route-server" title={route.upstream_url}>{route.upstream_url || t('Serveur non configuré', 'No server configured')}</p>{mirrors.length > 0 && <div className="route-mirror-statuses" aria-label={t('État des miroirs', 'Mirror status')}>{mirrors.map(mirror => { const state = runtime?.mirrors?.find(item => item.id === mirror.id); return <span key={mirror.id}>{mirror.name}: {state ? mirrorState(state.state) : mirror.enabled ? t('En attente', 'Pending') : mirrorState('disabled')}</span>; })}</div>}{route.enabled && <Copy value={`rtmp://127.0.0.1:${engine.status?.endpoints?.rtmp_port ?? 0}/${route.local_app}`} t={t}/>}<button className="button secondary full" disabled={!!runtime?.is_connected || !engine.preferences} onClick={() => open({ ...route, mirrors })}>{runtime?.is_connected ? t('Arrêtez la sortie pour modifier', 'Stop output to edit') : t('Modifier la destination', 'Edit destination')}<Icon name="arrow" size={15}/></button></Panel>; };
  return <><Title title={t('Destinations', 'Destinations')}/>
    {configured.length > 0 && <div className="route-grid">{configured.map(route => card(platformOf(route), route))}</div>}
    {engine.routes.length < 32 && <section className="route-add" aria-labelledby="route-add-title"><h2 id="route-add-title">{t('Ajouter une sortie', 'Add an output')}</h2><div className="route-add-list">{unconfigured.map(platform => <button key={platform.id} type="button" className="platform-chip" disabled={!engine.preferences} aria-label={`${t('Ajouter', 'Add')} ${platform.name}`} onClick={() => open(draftFor(platform.id))}><span className="platform-mark" style={{ '--platform': platform.color } as CSSProperties}><ServiceLogo service={platform.id} size={16}/></span>{platform.name}<Icon name="plus" size={15}/></button>)}<button type="button" className="platform-chip" disabled={!engine.preferences} onClick={() => open(draftFor(platforms[0].id), true)}><Icon name="routes" size={16}/>{t('Autre sortie…', 'Another output…')}</button></div></section>}
    <div className="info-note"><Icon name="routes"/><p>{t('Une sortie OBS par destination. Plusieurs plateformes : plusieurs sorties OBS (Aitum Multistream, par exemple).', 'One OBS output per destination. Several platforms: several OBS outputs (Aitum Multistream, for example).')}</p></div>
    {editing && <Dialog closeLabel={t('Fermer', 'Close')} title={isNew ? t('Ajouter une destination', 'Add an output') : t('Configurer la destination', 'Configure destination')} close={() => setEditing(null)} dismissible={!saving}><form onSubmit={event => void save(event)}>{choosePlatform && isNew && <label>{t('Plateforme', 'Platform')}<SelectField label={t('Plateforme', 'Platform')} value={editing.platform} onChange={value => setEditing(draftFor(value))} options={platforms.map(item => ({ value: item.id, label: item.name }))}/></label>}<label>{t('Nom', 'Name')}<input required maxLength={64} value={editing.name} onChange={event => setEditing({ ...editing, name: event.target.value })}/></label><label>{t('Serveur de destination', 'Destination server')}<input required placeholder="rtmps://server.example/app" value={editing.upstream_url} aria-invalid={serverInvalid || undefined} aria-describedby={serverInvalid ? "route-server-error" : undefined} onChange={event => { setEditing({ ...editing, upstream_url: event.target.value }); if (serverInvalid) { setServerInvalid(false); setError(''); } }}/><small>{t('Le serveur uniquement. Ne collez pas votre clé de stream.', 'Server only. Do not paste your stream key.')}</small></label><DestinationServerPicker t={t} platform={editing.platform} value={editing.upstream_url} choose={url => { setEditing(current => current && { ...current, upstream_url: url }); setServerInvalid(false); setError(''); }}/><label>{t('Chemin RTMP local', 'Local RTMP path')}<input required pattern="[A-Za-z0-9_-]+" maxLength={64} value={editing.local_app} onChange={event => setEditing({ ...editing, local_app: event.target.value })}/></label><Toggle checked={editing.enabled} change={value => setEditing({ ...editing, enabled: value })} label={t('Destination activée', 'Enable destination')}/><Toggle checked={editing.include_in_group} change={value => setEditing({ ...editing, include_in_group: value })} label={t('Inclure dans les commandes du groupe', 'Include in group commands')}/><MirrorsEditor key={editing.id} routeId={editing.id} mirrors={editing.mirrors ?? []} storedMirrors={engine.routes.find(item => item.id === editing.id)?.mirrors ?? []} status={engine.status?.routes.find(item => item.id === editing.id)} saved={!isNew} disabled={saving || !!engine.status?.routes.find(item => item.id === editing.id)?.is_connected} invalidIds={invalidMirrors} clearInvalid={id => setInvalidMirrors(current => current.filter(value => value !== id))} t={t} refresh={engine.refresh} change={mirrors => setEditing(current => current && { ...current, mirrors })}/>{error && <p id="route-server-error" role="alert" className="field-error">{error}</p>}{editing.id !== 'twitch' && !isNew && <>{confirmRemove && <p role="alert" className="field-error">{t(`Retirer « ${editing.name} » ? OBS ne pourra plus utiliser son adresse locale.`, `Remove “${editing.name}”? OBS will no longer be able to use its local address.`)}</p>}<button type="button" className="text-button remove-route" disabled={saving} onClick={remove}>{confirmRemove ? t('Confirmer la suppression', 'Confirm removal') : t('Retirer cette destination', 'Remove this destination')}</button></>}<div className="dialog-actions"><button type="button" className="button quiet" onClick={() => confirmRemove ? setConfirmRemove(false) : setEditing(null)} disabled={saving}>{t('Annuler', 'Cancel')}</button><button className="button primary" disabled={saving}>{saving ? t('Enregistrement…', 'Saving…') : t('Enregistrer', 'Save')}</button></div></form></Dialog>}
  </>;
}
function Toggle({ checked, change, label, detail, disabled = false }: { checked: boolean; change: (value: boolean) => void; label: string; detail?: string; disabled?: boolean }) { return <label className="toggle-row"><span><strong>{label}</strong>{detail && <small>{detail}</small>}</span><input type="checkbox" checked={checked} disabled={disabled} onChange={event => change(event.target.checked)}/><span aria-hidden="true" className="toggle-track"/></label>; }
function StreamDeckDownload({ t }: { t: Translate }) {
  const [failed, setFailed] = useState(false);
  const label = <><Icon name="download"/>{t('Télécharger le plugin', 'Download the plugin')}</>;
  // Outside the desktop app (OBS dock, browser) a real link: it opens even where scripted pop-ups are blocked.
  if (!isDesktop()) return <div className="deck-download"><a className="button primary" href={streamDeckReleasesUrl} target="_blank" rel="noopener noreferrer">{label}</a></div>;
  return <div className="deck-download">
    <button className="button primary" onClick={() => { setFailed(false); void openStreamDeckPluginDownload().catch(() => setFailed(true)); }}>{label}</button>
    {failed && <p className="muted" role="alert">{t('Le navigateur ne s’est pas ouvert. Téléchargez le fichier .streamDeckPlugin depuis la page Releases d’Open-Delay sur GitHub.', 'The browser did not open. Download the .streamDeckPlugin file from the Open-Delay Releases page on GitHub.')}</p>}
  </div>;
}
function StreamDeck({ t, port }: { t: Translate; port: number }) { return <><Title title={t('Stream Deck', 'Stream Deck')}/><div className="integration-layout"><StreamDeckPreview t={t}/><Panel title={t('Connecter Open-Delay', 'Connect Open-Delay')}><ol className="steps"><li><b>01</b><div><h3>{t('Installez le plugin Open-Delay', 'Install the Open-Delay plugin')}</h3><p>{t('Téléchargez le plugin officiel, ouvrez le fichier .streamDeckPlugin puis acceptez son installation dans Stream Deck.', 'Download the official plugin, open the .streamDeckPlugin file, then accept its installation in Stream Deck.')}</p><StreamDeckDownload t={t}/></div></li><li><b>02</b><div><h3>{t('Associez le moteur local', 'Pair the local engine')}</h3><p>{t('Le plugin trouve automatiquement le moteur et ses ports. Choisissez une route si nécessaire. Ne collez jamais votre clé de stream.', 'The plugin automatically discovers the engine and its ports. Select a route if needed. Never paste your stream key.')}</p>{port ? <code>http://127.0.0.1:{port}</code> : <p className="muted">{t('Connectez le moteur pour obtenir l’adresse attribuée.', 'Connect the engine to get the allocated address.')}</p>}</div></li><li><b>03</b><div><h3>{t('Choisissez votre action', 'Choose your action')}</h3><p>{t('Régler le délai · Revenir au direct · Activer/couper le délai · État · Couper · Panique', 'Set Delay · Go Live · Toggle Delay · Status · Dump · Panic')}</p><p>{t('0 s revient au direct. Les refus et les états de récupération sont visibles sur la touche.', '0 s returns to live. Refusals and recovery states are shown on the key.')}</p></div></li></ol></Panel></div></>; }
const setupTabs = ['assistant', 'dock', 'lan'] as const;
function Setup({ engine, t, tab, setTab, start, replayIntro }: { engine: Engine; t: Translate; tab?: string; setTab: (tab: string) => void; start: () => void; replayIntro: () => void }) {
  const current = pick(setupTabs, tab);
  const [selectedId, setSelectedId] = useState('');
  // Kept here so the chosen LAN interface survives a trip to another Setup tab.
  const [lanChoice, setLanChoice] = useState(0);
  const [lanRestart, setLanRestart] = useState(false);
  const enabledRoutes = engine.routes.filter(value => value.enabled);
  const route = enabledRoutes.find(value => value.id === selectedId) ?? enabledRoutes.find(value => value.include_in_group) ?? enabledRoutes[0];
  const port = engine.status?.endpoints?.rtmp_port ?? 0; const apiPort = engine.status?.endpoints ? Number(new URL(engine.status.endpoints.api_base).port) : 0;
  return <><Title title={t('Configuration', 'Setup')}><SubTabs prefix="setup" label={t('Sections de la configuration', 'Setup sections')} value={current} onChange={setTab} tabs={[{ id: 'assistant', label: t('Assistant', 'Assistant') }, { id: 'dock', label: t('Dock OBS', 'OBS dock') }, { id: 'lan', label: t('OBS sur un autre PC', 'OBS on another PC') }]}/></Title>
    <TabPanel prefix="setup" value={current}>
      {current === 'assistant' && <><div className="setup-grid"><Panel className="setup-hero"><span className="setup-art" aria-hidden="true"><BrandMark size={40}/></span><h2>{t('Assistant de configuration', 'Setup assistant')}</h2><p>{t('OBS Studio ou Streamlabs, une destination et votre premier délai.', 'OBS Studio or Streamlabs, a destination and your first delay.')}</p><div className="setup-hero-actions"><button className="button primary" onClick={start}>{t('Ouvrir l’assistant', 'Open setup assistant')}<Icon name="arrow" size={16}/></button><button className="button secondary" onClick={replayIntro}>{t('Revoir la présentation', 'Replay introduction')}</button></div></Panel><Panel title="OBS Studio / Streamlabs">{route && <label className="setup-destination-field">{t('Destination à relier', 'Output to connect')}<SelectField label={t('Destination à relier', 'Output to connect')} value={route.id} options={enabledRoutes.map(value => ({ value: value.id, label: value.name }))} onChange={setSelectedId}/></label>}<ol className="plain-steps"><li>{t('Ouvrez Paramètres → Stream → Serveur personnalisé.', 'Open Settings → Stream → Custom server.')}</li><li>{t('Remplacez uniquement le serveur par l’adresse locale ci-dessous.', 'Replace only the server with the local address below.')}</li><li>{t('Conservez la clé de votre plateforme dans OBS/Streamlabs.', 'Keep your platform stream key in OBS/Streamlabs.')}</li><li>{t('Démarrez le stream. Le statut de la route doit passer à DIRECT.', 'Start streaming. The route status should change to LIVE.')}</li></ol>{route ? <Copy value={`rtmp://127.0.0.1:${port}/${route.local_app}`} t={t}/> : <p className="muted">{t('Configurez une destination dans l’assistant pour obtenir votre adresse OBS.', 'Set up an output in the assistant to get your OBS address.')}</p>}</Panel></div>
        <div className="info-note"><Icon name="warn"/><p>{t('Un délai ne remplace pas un arrêt d’urgence. Testez votre sortie avant un stream public et vérifiez toujours le délai effectif.', 'A delay does not replace an emergency stop. Test your output before a public stream and always check the effective delay.')}</p></div></>}
      {current === 'dock' && <Panel className="setup-dock" title={t('Dock OBS', 'OBS dock')}><p>{t('Dans OBS : Docks → Docks de navigateur personnalisés. Nommez le dock Open-Delay et collez cette adresse.', 'In OBS: Docks → Custom Browser Docks. Name the dock Open-Delay and paste this address.')}</p><Copy value={`http://127.0.0.1:${apiPort}/dock`} t={t}/><p>{t('Le dock affiche l’état et le délai effectif, les préréglages 15 / 30 / 60 s, Direct, Couper et Panique (deux clics pour confirmer), et le mode quand il a la place. Il reste utilisable dès 260 × 200 px.', 'The dock shows the state and effective delay, the 15 / 30 / 60 s presets, Live, Cut and Panic (two clicks to confirm), and the mode when there is room. It stays usable from 260 × 200 px.')}</p><p className="muted">{t('Les raccourcis du navigateur fonctionnent seulement lorsque le dock a le focus. Un dock créé avant la 0.3.0 (adresse en ?page=dashboard) : remplacez son adresse par celle-ci.', 'Browser shortcuts work only while the dock has focus. A dock created before 0.3.0 (address ending in ?page=dashboard): replace its address with this one.')}</p></Panel>}
      {current === 'lan' && <LanSetup engine={engine} t={t} choice={lanChoice} setChoice={setLanChoice} restartPending={lanRestart} setRestartPending={setLanRestart}/>}
    </TabPanel>
  </>;
}
/** C-6: OBS on another PC. LAN addresses only while LAN input is saved as on; nothing LAN is read otherwise. */
function LanSetup({ engine, t, choice, setChoice, restartPending, setRestartPending }: { engine: Engine; t: Translate; choice: number; setChoice: (index: number) => void; restartPending: boolean; setRestartPending: (pending: boolean) => void }) {
  const lanWanted = !!engine.preferences?.lan_ingest;
  const lan = useLan(lanWanted, `${engine.status?.endpoints?.rtmp_port ?? 0}|${engine.status?.instance_id ?? ''}|${engine.routes.map(route => `${route.id}:${route.local_app}:${route.enabled}`).join(',')}`);
  // Saved at once, like the language switch: other windows and the Settings draft follow the engine.
  const [saving, setSaving] = useState(false);
  const streaming = !!engine.status?.is_connected;
  const desktop = isDesktop();
  const restart = async (apiPort: number, rtmpPort: number) => {
    // The RTMP listener moves to every interface (or back) only when the engine restarts.
    try { await retryService(apiPort, rtmpPort); setRestartPending(false); await engine.reconnect(); }
    catch (cause) { setRestartPending(true); engine.setError(describeError(cause)); }
  };
  const setLanIngest = async (value: boolean) => {
    setSaving(true);
    try {
      const result = await editPreferences(current => ({ ...current, lan_ingest: value }));
      if (result.restart_required && desktop) await restart(result.preferences.api_port, result.preferences.rtmp_port);
      else { setRestartPending(result.restart_required); await engine.refresh(); }
    } catch (cause) { engine.setError(describeError(cause)); } finally { setSaving(false); }
  };
  const restartLabel = desktop ? t('Redémarrer le moteur', 'Restart the engine') : '';
  // One switch, always at the same place in the panel heading, so keyboard focus survives a toggle.
  const control = <Toggle checked={lanWanted} disabled={saving || streaming || !engine.preferences} change={value => void setLanIngest(value)} label={t('Entrée LAN', 'LAN input')}/>;
  const notice = streaming
    ? <p className="lan-status warning" role="status">{t('Arrêtez le stream pour modifier ce réglage.', 'Stop streaming to change this setting.')}</p>
    : restartPending
      ? <div className="lan-status warning lan-restart" role="status"><p>{lanWanted
          ? t('Réglage enregistré. Redémarrez le moteur pour ouvrir l’entrée au réseau local.', 'Setting saved. Restart the engine to open the input to the local network.')
          : t('Entrée LAN désactivée, mais le port reste ouvert au réseau local jusqu’au redémarrage du moteur. Redémarrez-le hors stream.', 'LAN input turned off, but the port stays open to the local network until the engine restarts. Restart it while not streaming.')}</p>
        {desktop && engine.preferences && <button type="button" className="button secondary" disabled={saving} onClick={() => { setSaving(true); void restart(engine.preferences!.api_port, engine.preferences!.rtmp_port).finally(() => setSaving(false)); }}>{restartLabel}</button>}</div>
      : undefined;
  const off = <p className="lan-status">{t('Pour un OBS installé sur un autre PC du même réseau local. Seule l’entrée média est ouverte au réseau, protégée par un secret ; le contrôle, le dock et l’overlay restent sur cet ordinateur.', 'For OBS running on another PC of the same local network. Only media input is opened to the network, protected by a secret; control, the dock and the overlay stay on this computer.')}{desktop ? ` ${t('Le moteur redémarre pour appliquer ce réglage.', 'The engine restarts to apply this setting.')}` : ` ${t('Redémarrez ensuite le moteur pour l’appliquer.', 'Then restart the engine to apply it.')}`}</p>;
  const urls = lanWanted ? engine.routes.filter(route => route.enabled).map(route => { const list = lan.info?.enabled ? lan.info.routes.find(item => item.id === route.id)?.urls : undefined; return { route, url: list?.length ? list[Math.min(choice, list.length - 1)] : undefined }; }).filter(item => item.url) : [];
  return <div className="lan-layout"><LanPanel t={t} lan={lan} selected={choice} select={setChoice} control={control} notice={notice} off={lanWanted ? undefined : off}/>{urls.length > 0 && <Panel className="lan-routes" title={t('Adresses LAN des destinations', 'Destination LAN addresses')}><p>{t('À coller comme serveur dans l’OBS de l’autre PC. Clé de stream inchangée.', 'Paste as the server in OBS on the other PC. Stream key unchanged.')}</p><div className="lan-route-list">{urls.map(({ route, url }) => <div className="route-lan" key={route.id}><span>{route.name}</span><Copy value={url ?? ''} t={t}/></div>)}</div></Panel>}</div>;
}
const settingsTabs = ['general', 'shortcuts', 'network', 'data', 'updates'] as const;
// Returns configured alert preferences or defaults when an older engine omits the field.
function alertsOf(prefs: Preferences): AlertsPreferences { return prefs.alerts ?? defaultAlerts; }
const portKeys = ['rtmp_port', 'api_port'] as const;
const validPort = (value: number) => Number.isInteger(value) && value >= 0 && value <= 65535;
const MAX_BACKUP_BYTES = 1048576;
type BilingualFeedback = { kind: 'status' | 'error'; fr: string; en: string };
function describeDataError(cause: unknown): Problem {
  if (cause instanceof ApiError && cause.reason && Object.hasOwn(apiErrorReasons, cause.reason)) {
    const entry = apiErrorReasons[cause.reason];
    return { fr: `Requête refusée : ${entry.fr}.`, en: `Request refused: ${entry.en}.`, severity: 2 };
  }
  return describeError(cause);
}
function downloadJsonFile(filename: string, payload: unknown) {
  const blob = new Blob([JSON.stringify(payload, null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  document.body.appendChild(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}
async function syncEngineAfterChange(engine: Engine, restartRequired: boolean, apiPort: number, rtmpPort: number) {
  const failures = await applyDesktopPreferences();
  if (restartRequired && isDesktop()) {
    await retryService(apiPort, rtmpPort);
    await engine.reconnect();
  } else {
    await engine.refresh();
  }
  return failures;
}
function DataPanel({ engine, t, onApplied }: { engine: Engine; t: Translate; onApplied: (next?: Preferences) => void }) {
  const streaming = !!engine.status?.is_connected;
  const fileInput = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState<'export' | 'import' | 'reset' | null>(null);
  const [feedback, setFeedback] = useState<BilingualFeedback | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);
  const [resetError, setResetError] = useState<{ fr: string; en: string } | null>(null);
  const handleExport = async () => {
    if (busy) return;
    setBusy('export');
    setFeedback(null);
    try {
      const backup = await api.exportBackup();
      downloadJsonFile('open-delay-settings.json', backup);
      setFeedback({ kind: 'status', fr: 'Sauvegarde exportée (open-delay-settings.json).', en: 'Backup exported (open-delay-settings.json).' });
    } catch (cause) {
      const problem = describeDataError(cause);
      setFeedback({ kind: 'error', fr: problem.fr, en: problem.en });
    } finally {
      setBusy(null);
    }
  };
  const handleImport = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = '';
    if (!file || busy || streaming) return;
    if (file.size > MAX_BACKUP_BYTES) {
      setFeedback({ kind: 'error', fr: 'Fichier trop volumineux (1 Mo max).', en: 'File is too large (1 MB max).' });
      return;
    }
    let payload: unknown;
    try {
      payload = JSON.parse(await file.text());
    } catch {
      setFeedback({ kind: 'error', fr: 'Fichier JSON invalide.', en: 'Invalid JSON file.' });
      return;
    }
    setBusy('import');
    setFeedback(null);
    let applied = false;
    try {
      const result = await api.importBackup(payload);
      applied = true;
      onApplied(result.preferences);
      const failures = await syncEngineAfterChange(engine, result.restart_required, result.preferences.api_port, result.preferences.rtmp_port);
      if (failures.length) {
        setFeedback({ kind: 'status', fr: failures.map(item => item.fr).join(' · '), en: failures.map(item => item.en).join(' · ') });
      } else if (result.restart_required && !isDesktop()) {
        setFeedback({ kind: 'status', fr: 'Sauvegarde importée. Redémarrez le moteur pour appliquer le réseau et le stockage.', en: 'Backup imported. Restart the engine to apply network and storage changes.' });
      } else {
        setFeedback({ kind: 'status', fr: 'Sauvegarde importée.', en: 'Backup imported.' });
      }
    } catch (cause) {
      const problem = describeDataError(cause);
      engine.setError(problem);
      setFeedback({
        kind: 'error',
        fr: applied ? `Sauvegarde importée. Vérifiez son application. (${problem.fr})` : problem.fr,
        en: applied ? `Backup imported. Check that it was applied. (${problem.en})` : problem.en,
      });
    } finally {
      setBusy(null);
    }
  };
  const handleReset = async () => {
    if (busy || streaming) return;
    setBusy('reset');
    setResetError(null);
    setFeedback(null);
    let applied = false;
    try {
      const result = await api.resetAll();
      applied = true;
      onApplied();
      const failures = await syncEngineAfterChange(engine, result.restart_required, 0, 0);
      setConfirmReset(false);
      const count = result.secrets_cleared;
      const baseFr = count > 0 ? `Open-Delay réinitialisé (${count} secret(s) réseau effacé(s)).` : 'Open-Delay réinitialisé.';
      const baseEn = count > 0 ? `Open-Delay reset (${count} network secret(s) cleared).` : 'Open-Delay reset.';
      if (failures.length) {
        setFeedback({ kind: 'status', fr: `${baseFr} ${failures.map(item => item.fr).join(' · ')}`, en: `${baseEn} ${failures.map(item => item.en).join(' · ')}` });
      } else if (result.restart_required && !isDesktop()) {
        setFeedback({ kind: 'status', fr: `${baseFr} Redémarrez le moteur pour appliquer la réinitialisation.`, en: `${baseEn} Restart the engine to apply the reset.` });
      } else {
        setFeedback({ kind: 'status', fr: baseFr, en: baseEn });
      }
    } catch (cause) {
      const problem = describeDataError(cause);
      engine.setError(problem);
      if (applied) {
        setConfirmReset(false);
        setFeedback({ kind: 'error', fr: `Open-Delay réinitialisé. Vérifiez son application. (${problem.fr})`, en: `Open-Delay reset. Check that it was applied. (${problem.en})` });
      } else {
        setResetError(problem);
        setFeedback({ kind: 'error', fr: problem.fr, en: problem.en });
      }
    } finally {
      setBusy(null);
    }
  };
  return <>
    <div className="two-columns data-grid">
      <Panel title={t('Sauvegarde des réglages', 'Settings backup')}>
        <p>{t('Exportez ou restaurez vos préférences, vos destinations et votre overlay. Sans clé de stream ni secret réseau.', 'Export or restore your preferences, destinations and overlay. No stream keys or network secrets included.')}</p>
        <div className="data-actions">
          <button type="button" className="button primary" disabled={!!busy} onClick={() => void handleExport()}><Icon name="download" size={16}/>{busy === 'export' ? t('Export…', 'Exporting…') : t('Exporter', 'Export')}</button>
          <button type="button" className="button secondary" disabled={streaming || !!busy} onClick={() => fileInput.current?.click()}>{busy === 'import' ? t('Import…', 'Importing…') : t('Importer', 'Import')}</button>
          <input ref={fileInput} type="file" accept="application/json,.json" hidden onChange={event => void handleImport(event)}/>
        </div>
      </Panel>
      <Panel title={t('Réinitialisation', 'Reset')}>
        <p>{t('Supprime les réglages, les destinations, l’overlay et les secrets réseau. Vos clés dans OBS ne sont pas touchées.', 'Clears settings, destinations, overlay and network secrets. Your keys in OBS are untouched.')}</p>
        <div className="data-actions">
          <button type="button" className="button secondary data-reset-button" disabled={streaming || !!busy} onClick={() => { setResetError(null); setConfirmReset(true); }}>{t('Réinitialiser Open-Delay', 'Reset Open-Delay')}</button>
        </div>
      </Panel>
    </div>
    {streaming && <p className="data-feedback data-warning" role="status">{t('Arrêtez le stream pour importer une sauvegarde ou réinitialiser Open-Delay.', 'Stop streaming to import a backup or reset Open-Delay.')}</p>}
    {feedback && <p className={feedback.kind === 'error' ? 'data-feedback field-error' : 'data-feedback muted'} role={feedback.kind === 'error' ? 'alert' : 'status'}>{t(feedback.fr, feedback.en)}</p>}
    {confirmReset && <Dialog closeLabel={t('Fermer', 'Close')} title={t('Réinitialiser Open-Delay ?', 'Reset Open-Delay?')} close={() => setConfirmReset(false)} dismissible={busy !== 'reset'} footer={<div className="dialog-actions"><button type="button" className="button quiet" disabled={busy === 'reset'} onClick={() => setConfirmReset(false)}>{t('Annuler', 'Cancel')}</button><button type="button" className="button data-confirm-reset" disabled={busy === 'reset'} onClick={() => void handleReset()}>{busy === 'reset' ? t('Réinitialisation…', 'Resetting…') : t('Réinitialiser', 'Reset')}</button></div>}>
      <p>{t('Toutes vos préférences, vos destinations, la configuration de l’overlay et les secrets réseau seront supprimés. Les clés de stream enregistrées dans OBS ne sont pas touchées. Cette action est irréversible.', 'All your preferences, destinations, overlay settings and network secrets will be deleted. Stream keys stored in OBS are untouched. This action cannot be undone.')}</p>
      {resetError && <p role="alert" className="field-error">{t(resetError.fr, resetError.en)}</p>}
    </Dialog>}
  </>;
}
function Settings({ engine, t, tab, setTab, onDirtyChange, updateAvailable, updatesPanel }: { engine: Engine; t: Translate; tab?: string; setTab: (tab: string) => void; onDirtyChange: (dirty: boolean) => void; updateAvailable: boolean; updatesPanel: ReactNode }) {
  const current = pick(settingsTabs, tab);
  const heading = <Title title={t('Paramètres', 'Settings')}><SubTabs prefix="settings" label={t('Sections des paramètres', 'Settings sections')} value={current} onChange={setTab} tabs={[{ id: 'general', label: t('Général', 'General') }, { id: 'shortcuts', label: t('Raccourcis', 'Shortcuts') }, { id: 'network', label: t('Réseau et stockage', 'Network & storage') }, { id: 'data', label: t('Données', 'Data') }, { id: 'updates', label: t('Mises à jour', 'Updates'), badge: updateAvailable ? <span className="update-nav-badge">{t('MAJ', 'NEW')}</span> : undefined }]}/></Title>;
  const [draft, setDraft] = useState<Preferences | null>(null);
  const [savedDraft, setSavedDraft] = useState<Preferences | null>(null);
  const editRevision = useRef(0);
  const replaceDraft = useRef(false);
  const base = useRef<Preferences | null>(null);
  const [saving, setSaving] = useState(false); const [notice, setNotice] = useState('');
  const [testingAlert, setTestingAlert] = useState<AlertSoundKind | null>(null);
  useEffect(() => {
    const current = engine.preferences; if (!current) return;
    // Fields changed elsewhere (language switch, another window) follow the engine unless edited here.
    const previous = base.current; base.current = current;
    if (replaceDraft.current) { replaceDraft.current = false; setDraft(current); }
    else setDraft(old => old && previous ? rebasePreferences(previous, old, current) : current);
    setSavedDraft(current);
  }, [engine.preferences]);
  const applyExternalPreferences = (next?: Preferences) => {
    setNotice('');
    if (next) { replaceDraft.current = false; base.current = next; setDraft(next); setSavedDraft(next); }
    else replaceDraft.current = true;
  };
  const dirty = !!draft && !!savedDraft && JSON.stringify(draft) !== JSON.stringify(savedDraft);
  useEffect(() => { onDirtyChange(dirty); }, [dirty, onDirtyChange]);
  if (!draft) return <>{heading}<TabPanel prefix="settings" value={current}>{current === 'updates' ? updatesPanel : <Panel><p>{t('Connexion au moteur requise pour lire les réglages.', 'Connect to the engine to load preferences.')}</p></Panel>}</TabPanel></>;
  const change = (next: Partial<Preferences>) => { editRevision.current += 1; setDraft(value => value ? { ...value, ...next } : value); setNotice(''); };
  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (saving || !base.current) return;
    // The network tab may be unmounted, so its native min/max checks did not run: check both ports here.
    const badPort = portKeys.find(key => !validPort(draft[key]));
    if (badPort) {
      setNotice(t('Port invalide : choisissez un nombre entier entre 0 et 65535.', 'Invalid port: choose a whole number between 0 and 65535.'));
      setTab('network');
      requestAnimationFrame(() => requestAnimationFrame(() => document.getElementById(`settings-${badPort}`)?.focus()));
      return;
    }
    const original = base.current;
    const revision = editRevision.current;
    setSaving(true);
    setNotice('');
    let saved = false;
    try {
      const result = await editPreferences(current => rebasePreferences(original, draft, current));
      saved = true;
      const next = result.preferences;
      base.current = next;
      setSavedDraft(next);
      setDraft(current => mergeSavedPreferences(current, draft, next, revision !== editRevision.current));
      const failures = await syncEngineAfterChange(engine, result.restart_required, next.api_port, next.rtmp_port);
      setNotice(failures.length ? failures.map(item => t(item.fr, item.en)).join(' · ') : result.restart_required && !isDesktop()
        ? t('Réglages enregistrés. Redémarrez le moteur pour appliquer le réseau et le stockage.', 'Settings saved. Restart the engine to apply network and storage changes.')
        : t('Réglages enregistrés.', 'Settings saved.'));
    } catch (cause) {
      engine.setError(describeError(cause));
      setNotice(saved
        ? t('Réglages enregistrés. Vérifiez leur application.', 'Settings saved. Check that they were applied.')
        : t('Enregistrement non confirmé.', 'Save could not be confirmed.'));
    } finally {
      setSaving(false);
    }
  };
  const showPreferencesForm = current !== 'updates' && current !== 'data';
  const alerts = alertsOf(draft);
  const changeAlerts = (next: Partial<AlertsPreferences>) => change({ alerts: { ...alerts, ...next } });
  const previewAlert = async (kind: AlertSoundKind) => {
    if (testingAlert !== null) return;
    setTestingAlert(kind);
    try {
      await testAlertSound(kind);
      notify.success(kind === 'hotkey'
        ? t('Son de raccourci testé.', 'Shortcut sound tested.')
        : t('Son d’incident testé.', 'Incident sound tested.'));
    } catch (cause) {
      engine.setError(describeError(cause));
    } finally {
      setTestingAlert(null);
    }
  };
  return <>{heading}<TabPanel prefix="settings" value={current}>{current === 'updates' && updatesPanel}{current === 'data' && <DataPanel engine={engine} t={t} onApplied={applyExternalPreferences}/>}{(showPreferencesForm || dirty || !!notice) && <form className="settings-form" onSubmit={event => void save(event)}>
    {current === 'general' && <div className="two-columns general-grid">
      <Panel title={t('Application', 'Application')}>
        <Toggle label={t('Lancer avec Windows', 'Start with Windows')} detail={t('L’application démarre sans lancer de stream.', 'Starting the app never starts a stream.')} checked={draft.startup} change={value => change({ startup: value })}/>
        <Toggle label={t('Quitter à la fermeture de la fenêtre', 'Quit when closing the window')} detail={t('Désactivé : garder le moteur dans la zone de notification.', 'Off: keep the engine running in the system tray.')} checked={draft.quit_on_close} change={value => change({ quit_on_close: value })}/>
        <Toggle label={t('Vider le différé à l’arrêt d’OBS', 'Drain delay when OBS stops')} detail={t('Laisse la sortie diffuser le différé restant avant de s’arrêter. Panique reste immédiate.', 'Lets the output finish its remaining delay before stopping. Panic stays immediate.')} checked={draft.drain_on_stop} change={value => change({ drain_on_stop: value })}/>
        <label>{t('Historique Instant par défaut', 'Default Instant history')}<SelectField label={t('Historique Instant par défaut', 'Default Instant history')} value={draft.buffer_ms} onChange={value => change({ buffer_ms: Number(value) })} options={bufferOptions(draft.buffer_ms)}/></label>
      </Panel>
      <Panel title={t('Alertes et notifications', 'Alerts & notifications')}>
        <Toggle label={t('Son sur raccourci', 'Sound on shortcut')} detail={t('Bip discret lorsqu’un raccourci global est exécuté.', 'Soft tone when a global shortcut runs.')} checked={alerts.sound_on_hotkey} change={value => changeAlerts({ sound_on_hotkey: value })}/>
        <Toggle label={t('Son sur incident live', 'Sound on live incident')} detail={t('Alerte sonore en cas de coupure, erreur ou dégradation.', 'Audio alert on disconnect, error or degradation.')} checked={alerts.sound_on_incident} change={value => changeAlerts({ sound_on_incident: value })}/>
        <Toggle label={t('Notification Windows sur incident', 'Windows notification on incident')} detail={t('Notification système lors d’un incident pendant le stream.', 'System notification when an incident occurs on stream.')} checked={alerts.notify_on_incident} change={value => changeAlerts({ notify_on_incident: value })}/>
        {isDesktop()
          ? <div className="alert-test-row">
              <button type="button" className="button secondary" disabled={testingAlert !== null} onClick={() => void previewAlert('hotkey')}>{t('Tester le son (raccourci)', 'Test shortcut sound')}</button>
              <button type="button" className="button secondary" disabled={testingAlert !== null} onClick={() => void previewAlert('incident')}>{t('Tester le son (incident)', 'Test incident sound')}</button>
            </div>
          : <p className="muted alert-desktop-note">{t('Les sons et notifications système fonctionnent dans l’application Windows.', 'System sounds and notifications work in the Windows desktop app.')}</p>}
      </Panel>
    </div>}
    {current === 'shortcuts' && <Panel><label>{t('Mode de raccourcis globaux', 'Global shortcut mode')}<SelectField label={t('Mode de raccourcis globaux', 'Global shortcut mode')} value={draft.hotkeys.mode} onChange={value => change({ hotkeys: { ...draft.hotkeys, mode: value as 'standard' | 'low_level' } })} options={[{ value: 'standard', label: t('Standard (par défaut)', 'Standard (default)') }, { value: 'low_level', label: t('Bas niveau (jeux plein écran)', 'Low-level (fullscreen games)') }]}/></label><p className="muted">{draft.hotkeys.mode === 'low_level' ? t('Le mode bas niveau peut mieux capter les touches dans certains jeux plein écran. UIPI peut bloquer les touches depuis un jeu lancé en administrateur ; certains anti-cheats peuvent bloquer ou signaler les hooks clavier.', 'Low-level mode may capture keys more reliably in some fullscreen games. UIPI can block keys from an elevated game; some anti-cheat systems may block or flag keyboard hooks.') : t('Globaux dans l’application de bureau ; dans le dock OBS, seulement quand il a le focus.', 'Global in the desktop app; in the OBS dock, only while it has focus.')}</p><div className="hotkey-grid">{([['start_delay', t('Activer le délai', 'Enable delay')], ['go_live', t('Revenir au direct', 'Go live')], ['toggle_overlay', t('Afficher / masquer l’overlay', 'Show / hide overlay')], ['custom_delay', t('Délai personnalisé', 'Custom delay')], ['dump', t('Couper le différé', 'Cut the delayed output')], ['panic', t('Panique (direct immédiat)', 'Panic (live now)')]] as const).map(([key, label]) => <label className="hotkey-row" key={key}><span>{label}</span><input value={draft.hotkeys[key] ?? ''} placeholder={t('Non attribué', 'Not assigned')} readOnly aria-label={label} onKeyDown={event => { if (event.key === 'Tab') return; event.preventDefault(); if (event.key === 'Escape') return event.currentTarget.blur(); if (['Backspace','Delete'].includes(event.key)) return change({ hotkeys: { ...draft.hotkeys, [key]: null } }); if (['Control','Alt','Shift','Meta'].includes(event.key)) return; const modified = event.ctrlKey || event.altKey || event.metaKey; if (!isAllowedHotkey(event.key, modified)) return setNotice(t('Utilisez Ctrl, Alt ou Windows, ou une touche de F13 à F24 seule.', 'Use Ctrl, Alt or Windows, or press F13–F24 alone.')); const combo = [event.ctrlKey ? 'Ctrl' : '', event.altKey ? 'Alt' : '', event.shiftKey ? 'Shift' : '', event.metaKey ? 'Meta' : '', event.key.length === 1 ? event.key.toUpperCase() : event.key].filter(Boolean).join('+'); const canonical = canonicalHotkey(combo); if (Object.entries(draft.hotkeys).some(([action, binding]) => action !== key && typeof binding === 'string' && canonicalHotkey(binding) === canonical)) return setNotice(t('Ce raccourci est déjà attribué.', 'This shortcut is already assigned.')); change({ hotkeys: { ...draft.hotkeys, [key]: combo } }); }}/><button type="button" className="text-button" onClick={() => change({ hotkeys: { ...draft.hotkeys, [key]: null } })}>{t('Effacer', 'Clear')}</button></label>)}</div><div className="form-columns"><label>{t('Durée du raccourci personnalisé', 'Custom shortcut delay')}<SecondsField min={1} max={600} value={draft.hotkeys.custom_delay_ms / 1000} change={value => change({ hotkeys: { ...draft.hotkeys, custom_delay_ms: value * 1000 } })}/></label><label>{t('Durée coupée par « Couper » et son raccourci', 'Length cut by “Cut” and its shortcut')}<SecondsField min={1} max={600} value={draft.hotkeys.dump_seconds ?? 5} change={value => change({ hotkeys: { ...draft.hotkeys, dump_seconds: value } })}/></label></div></Panel>}
    {current === 'network' && <Panel><label>{t('Budget disque global', 'Global disk budget')}<SelectField label={t('Budget disque global', 'Global disk budget')} disabled={!!engine.status?.is_connected} value={draft.disk_bytes} onChange={value => change({ disk_bytes: Number(value) })} options={[1,2,4,8,16,32].map(value => ({ value: String(value * 1073741824), label: `${value} GiB` }))}/><small>{t('Partagé entre toutes les routes. Modifiable hors streaming.', 'Shared by all routes. Editable while not streaming.')}</small></label><div className="form-columns"><label>{t('Port d’entrée RTMP', 'RTMP input port')}<small>{t('0 = attribution automatique d’un port libre.', '0 = automatically allocate a free port.')}</small><input id="settings-rtmp_port" type="number" min="0" max="65535" aria-invalid={!validPort(draft.rtmp_port) || undefined} disabled={!!engine.status?.is_connected} value={draft.rtmp_port} onChange={event => change({ rtmp_port: Number(event.target.value) })}/></label><label>{t('Port API / dock / overlay', 'API / dock / overlay port')}<small>{t('0 = attribution automatique. Les URLs seront mises à jour.', '0 = automatic allocation. URLs will be updated.')}</small><input id="settings-api_port" type="number" min="0" max="65535" aria-invalid={!validPort(draft.api_port) || undefined} disabled={!!engine.status?.is_connected} value={draft.api_port} onChange={event => change({ api_port: Number(event.target.value) })}/></label></div></Panel>}
    <div className="save-bar"><span role="status">{notice}</span><button type="button" className="text-button" disabled={saving} onClick={() => { base.current = engine.preferences; setDraft(engine.preferences); setSavedDraft(engine.preferences); setNotice(''); }}>{t('Recharger les réglages', 'Reload settings')}</button><button className="button primary" disabled={saving}>{saving ? t('Enregistrement…', 'Saving…') : t('Enregistrer les réglages', 'Save settings')}<Icon name="check" size={16}/></button></div>
  </form>}</TabPanel></>;
}
const helpTabs = ['status', 'summary', 'faq', 'logs'] as const;
// Fallback dialog used when direct clipboard write fails for the support report.
function SupportReportDialog({ report, t, close }: { report: string; t: Translate; close: () => void }) {
  const area = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    area.current?.focus();
    area.current?.select();
  }, [report]);
  return <Dialog closeLabel={t('Fermer', 'Close')} title={t('Rapport de support', 'Support report')} close={close} footer={<div className="dialog-actions"><button type="button" className="button primary" onClick={close}>{t('Fermer', 'Close')}</button></div>}><p className="muted">{t('La copie automatique a échoué. Sélectionnez et copiez ce rapport manuellement.', 'Automatic copy failed. Select and copy this report manually.')}</p><textarea ref={area} readOnly className="support-report-fallback" aria-label={t('Rapport de support', 'Support report')} value={report} onFocus={event => event.currentTarget.select()}/></Dialog>;
}
/** "il y a 4 s" / "4 s ago" from the time the last engine status arrived. */
function since(at: number, now: number, t: Translate) {
  const seconds = Math.max(0, Math.round((now - at) / 1000));
  if (seconds < 2) return t('à l’instant', 'just now');
  if (seconds < 60) return t(`il y a ${seconds} s`, `${seconds} s ago`);
  const minutes = Math.floor(seconds / 60);
  return t(`il y a ${minutes} min`, `${minutes} min ago`);
}
/** Help › Status in plain words; ticks once a second for the "last update" age. */
function EngineState({ engine, t }: { engine: Engine; t: Translate }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => { const timer = window.setInterval(() => setNow(Date.now()), 1000); return () => window.clearInterval(timer); }, []);
  const running = !!engine.status && !engine.transportError;
  const outputs = engine.routes.filter(route => route.enabled).length;
  const connected = engine.status?.routes.filter(route => route.is_connected).length ?? 0;
  return <Panel title={t('État du moteur', 'Engine state')}><dl className="diagnostic-list">
    <div><dt>{t('Moteur', 'Engine')}</dt><dd><span className={`engine-state ${running ? 'online' : engine.transportError ? 'warning' : ''}`}><span className="status-dot" aria-hidden="true"/>{running ? t('En marche', 'Running') : engine.transportError ? t('Injoignable', 'Unavailable') : t('Connexion…', 'Connecting…')}</span></dd></div>
    <div><dt>Version</dt><dd>{engine.status?.version ?? '—'}</dd></div>
    <div><dt>{t('Dernière mise à jour', 'Last update')}</dt><dd>{engine.updatedAt ? since(engine.updatedAt, now, t) : '—'}</dd></div>
    <div><dt>{t('Sorties connectées', 'Connected outputs')}</dt><dd>{engine.status ? t(`${connected} sur ${outputs}`, `${connected} of ${outputs}`) : '—'}</dd></div>
  </dl></Panel>;
}
function Help({ engine, t, lang, tab, setTab, navigate }: { engine: Engine; t: Translate; lang: Language; tab?: string; setTab: (tab: string) => void; navigate: Navigate }) {
  const current = pick(helpTabs, tab);
  const [entries, setEntries] = useState<{ at: string; level: string; message: string }[] | null>(null);
  const [error, setError] = useState('');
  const [reportBusy, setReportBusy] = useState(false);
  const [reportStatus, setReportStatus] = useState('');
  const [manualReport, setManualReport] = useState<string | null>(null);
  const copySupportReport = async () => {
    if (reportBusy) return;
    setError('');
    setReportStatus('');
    setReportBusy(true);
    try {
      const result = await api.supportReport();
      try {
        if (!navigator.clipboard?.writeText) throw new Error('Clipboard unavailable');
        await navigator.clipboard.writeText(result.report);
        notify.success(t('Rapport de support copié', 'Support report copied'));
        setReportStatus(t('Rapport copié.', 'Report copied.'));
      } catch {
        setManualReport(result.report);
      }
    } catch (cause) {
      const problem = describeError(cause);
      setError(t(problem.fr, problem.en));
    } finally {
      setReportBusy(false);
    }
  };
  return <><Title title={t('Aide et diagnostic', 'Help and diagnostics')}><SubTabs prefix="help" label={t('Sections de l’aide', 'Help sections')} value={current} onChange={setTab} tabs={[{ id: 'status', label: t('État', 'Status') }, { id: 'summary', label: t('Dernier stream', 'Last stream') }, { id: 'faq', label: t('Questions', 'Questions') }, { id: 'logs', label: t('Journaux', 'Logs') }]}/></Title>
    <TabPanel prefix="help" value={current}>
      {current === 'status' && <div className="two-columns"><EngineState engine={engine} t={t}/><Panel title={t('Compatibilité média', 'Media compatibility')}><p>{t('Commencez par H.264 / AAC. Utilisez un intervalle de keyframe de 2 secondes et testez sans B-frames si une bascule pose problème.', 'Start with H.264 / AAC. Use a 2-second keyframe interval and test without B-frames if a switch causes problems.')}</p><details className="media-details"><summary>{t('Formats relayés et limites', 'Relayed formats and limits')}</summary><p>{t('Relayés sans transcodage : H.264/AAC, Enhanced RTMP (HEVC, AV1, VP9 ; Opus, FLAC, AC-3, E-AC-3, MP3) et multipiste. Vérifiés sur un banc synthétique, pas encore avec un vrai OBS en Enhanced Broadcasting : testez avant un stream public.', 'Relayed without transcoding: H.264/AAC, Enhanced RTMP (HEVC, AV1, VP9; Opus, FLAC, AC-3, E-AC-3, MP3) and multitrack. Verified on a synthetic test bench, not yet with a real OBS using Enhanced Broadcasting: test before a public stream.')}</p><p>{t('Format vertical (sortie verticale d’Aitum, par exemple) : pas encore qualifié. Testez-le avant de le diffuser.', 'Vertical layout (Aitum’s vertical output, for example): not qualified yet. Test it before going public.')}</p></details></Panel></div>}
      {current === 'summary' && <StreamSummary t={t} lang={lang} activeStream={!!engine.status?.is_connected}/>}
      {current === 'faq' && <Faq t={t} lang={lang} navigate={navigate}/>}
      {current === 'logs' && <Panel className="logs-panel" title={t('Journaux récents', 'Recent logs')}><div className="log-actions"><button className="button secondary" onClick={() => { setError(''); void api.diagnostics().then(value => setEntries(value.entries)).catch(cause => { const problem = describeError(cause); setError(t(problem.fr, problem.en)); }); }}>{entries ? t('Actualiser', 'Refresh') : t('Charger les journaux', 'Load logs')}</button><button type="button" className="button secondary" disabled={reportBusy} aria-busy={reportBusy || undefined} onClick={() => void copySupportReport()}>{t('Copier le rapport de support', 'Copy support report')}</button><span className="muted">{t('Sans clé de stream.', 'No stream keys included.')}</span>{reportStatus && <span role="status" className="muted">{reportStatus}</span>}</div>{error && <p role="alert" className="field-error">{error}</p>}{entries && <pre className="log-view">{entries.length ? entries.map(entry => `${entry.at} [${entry.level}] ${entry.message}`).join('\n') : t('Aucun événement récent.', 'No recent events.')}</pre>}</Panel>}
    </TabPanel>
    {manualReport !== null && <SupportReportDialog report={manualReport} t={t} close={() => setManualReport(null)}/>}
  </>;
}
function Onboarding({ engine, t, close }: { engine: Engine; t: Translate; close: () => void }) {
  const initialRoute = engine.routes.find(route => route.enabled);
  const [step, setStep] = useState(0); const [software, setSoftware] = useState('OBS Studio'); const [platform, setPlatform] = useState(initialRoute?.platform ?? 'twitch'); const [server, setServer] = useState(initialRoute?.upstream_url ?? platforms[0].server); const [busy, setBusy] = useState(false); const [error, setError] = useState('');
  const [serverInvalid, setServerInvalid] = useState(false);
  const selectedRoute = engine.routes.find(route => route.platform === platform && route.enabled) ?? engine.routes.find(route => route.platform === platform);
  const stepHeading = useRef<HTMLHeadingElement>(null);
  const previousStep = useRef(step);
  useEffect(() => { if (previousStep.current !== step) { stepHeading.current?.focus(); previousStep.current = step; } }, [step]);
  const port = engine.status?.endpoints?.rtmp_port ?? 0; const apiPort = engine.status?.endpoints ? Number(new URL(engine.status.endpoints.api_base).port) : 0;
  const titles = [t('Votre logiciel de stream', 'Your streaming software'), t('Votre destination', 'Your destination'), t('Relier votre sortie', 'Connect your output'), t('Informer votre public', 'Keep your audience informed'), t('Vérifier votre signal', 'Check your signal')];
  const next = async () => { setBusy(true); setError(''); try { if (step === 1) { setServerInvalid(false); if (!isServerUrl(server)) { setServerInvalid(true); setError(t('Indiquez une adresse de serveur commençant par rtmp:// ou rtmps://, sans identifiants ni clé de stream.', 'Enter a server address starting with rtmp:// or rtmps://, without credentials or a stream key.')); return; } const item = platforms.find(value => value.id === platform)!; const existing = selectedRoute; if (!existing || !existing.enabled || existing.upstream_url !== server) await api.saveRoute({ ...(existing ?? { id: platform, name: item.name, platform, local_app: platform, include_in_group: true, mirrors: [] }), enabled: true, upstream_url: server }); await engine.refresh(); } if (step === 4) { await editPreferences(current => ({ ...current, onboarding_complete: true })); await engine.refresh(); close(); } else setStep(value => value + 1); } catch (cause) { const problem = describeError(cause); setError(t(problem.fr, problem.en)); } finally { setBusy(false); } };
  return <Dialog brand closeLabel={t('Fermer', 'Close')} title="Open-Delay" close={close} dismissible={!busy} footer={<div className="dialog-actions">{step === 3 && <button className="text-button" disabled={busy} onClick={() => setStep(4)}>{t('Passer cette étape', 'Skip this step')}</button>}<button className="button quiet" disabled={step === 0 || busy} onClick={() => setStep(value => value - 1)}>{t('Précédent', 'Back')}</button><button className="button primary" disabled={busy} onClick={() => void next()}>{busy ? t('En cours…', 'Working…') : step === 4 ? t('Ouvrir ma régie', 'Open my dashboard') : t('Continuer', 'Continue')}<Icon name="arrow" size={16}/></button></div>}><div className="onboarding"><SetupProgress steps={[t('Logiciel', 'Software'), t('Destination', 'Output'), t('Connexion', 'Connection'), t('Overlay · optionnel', 'Overlay · optional'), t('Vérification', 'Check')]} current={step} onBack={setStep} label={t('Étapes de configuration', 'Setup steps')} disabled={busy}/><h2 ref={stepHeading} tabIndex={-1}>{titles[step]}</h2>{step === 0 && <><p>{t('On garde vos habitudes. Choisissez le logiciel que vous utilisez.', 'Keep your workflow. Choose the software you use.')}</p><div className="choice-grid">{['OBS Studio', 'Streamlabs'].map(value => <button key={value} className={software === value ? 'selected' : ''} aria-pressed={software === value} onClick={() => setSoftware(value)}><ServiceLogo service={value === 'OBS Studio' ? 'obs' : 'streamlabs'} size={28}/><strong>{value}</strong>{software === value && <Icon name="check" size={16}/>}</button>)}</div></>}{step === 1 && <><p>{t('Votre clé reste dans votre logiciel. Open-Delay a seulement besoin du serveur.', 'Your key stays in your software. Open-Delay only needs the server.')}</p><label>{t('Plateforme', 'Platform')}<SelectField label={t('Plateforme', 'Platform')} value={platform} onChange={value => { setServerInvalid(false); setError(''); setPlatform(value); setServer(engine.routes.find(route => route.platform === value)?.upstream_url ?? platforms.find(item => item.id === value)?.server ?? ''); }} options={platforms.map(item => ({ value: item.id, label: item.name }))}/></label><label>{t('Serveur', 'Server')}<input value={server} placeholder="rtmps://server.example/app" aria-invalid={serverInvalid || undefined} aria-describedby={serverInvalid ? "onboarding-server-error" : undefined} onChange={event => { setServer(event.target.value); if (serverInvalid) { setServerInvalid(false); setError(''); } }}/></label><DestinationServerPicker t={t} platform={platform} value={server} choose={url => { setServer(url); setServerInvalid(false); setError(''); }}/></>}{step === 2 && <><p>{t(`Dans ${software}, ouvrez les paramètres de stream. Choisissez un serveur personnalisé et remplacez seulement son adresse.`, `In ${software}, open stream settings. Select a custom server and replace only its address.`)}</p><Copy value={`rtmp://127.0.0.1:${port}/${selectedRoute?.local_app ?? platform}`} t={t}/><div className="info-note"><Icon name="check"/><p>{t('Conservez la clé de votre plateforme, exactement comme avant.', 'Keep your platform key exactly as before.')}</p></div></>}{step === 3 && <><p>{t('Ajoutez une source Navigateur en 1920 × 1080 dans votre scène. Vous pourrez personnaliser son style dans la page Overlay.', 'Add a 1920 × 1080 Browser source to your scene. Customize its style on the Overlay page.')}</p><Copy value={`http://127.0.0.1:${apiPort}/overlay?managed=true`} t={t}/><p className="muted">{t('Cette étape est facultative en mode Instant.', 'This step is optional in Instant mode.')}</p></>}{step === 4 && <><div className="complete-mark"><Icon name="check" size={32}/></div><p role="status" className="onboarding-signal">{engine.status?.routes.some(route => route.id === (selectedRoute?.id ?? platform) && route.is_connected) ? t('Signal reçu. Vous pouvez préparer votre premier délai dans la régie.', 'Signal received. You can prepare your first delay in the dashboard.') : t('En attente de votre signal. Démarrez la sortie dans OBS ou Streamlabs, puis vérifiez son état dans la régie.', 'Waiting for your signal. Start the output in OBS or Streamlabs, then check its state in the dashboard.')}</p></>}{error && <p id="onboarding-server-error" role="alert" className="field-error">{error}</p>}</div></Dialog>;
}
