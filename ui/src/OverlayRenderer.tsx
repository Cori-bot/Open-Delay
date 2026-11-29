import { useEffect, useRef, useState } from 'react';
import { timeoutSignal } from './abort';
import type { CSSProperties } from 'react';
import { overlayAccent, overlayColorVars, parseOverlay, overlayPresentation } from './overlay';
import type { OverlayConfig } from './overlay';
import { parseOverlayStatus } from './validation';
import type { OverlayStatus } from './validation';
import { BrandMark } from './components/Brand';
import { parseOverlayControl } from './overlayControl';
import type { OverlayControl } from './overlayControl';
export function OverlayVisual({ config, state, delay = 15000, popup = false }: { config: OverlayConfig; state: 'live' | 'building' | 'delayed'; delay?: number; popup?: boolean }) {
  const t = (fr: string, en: string) => config.lang === 'fr' ? fr : en;
  const label = state === 'live' ? 'LIVE' : state === 'building' ? t('PRÉPARATION', 'PREPARING') : t('DÉLAI ACTIF', 'DELAY ACTIVE');
  const title = state === 'live' ? t('De retour en direct', 'Back to live') : state === 'building' ? t('Un instant de recul', 'A moment to rewind') : t('Le temps est de votre côté', 'Time is on your side');
  const style = { ...overlayColorVars(config.theme, overlayAccent(config, state)), '--badge-radius': config.radius >= 94 ? '999px' : `${config.radius * .19}px`, '--popup-radius': `${config.radius * .34}px` } as CSSProperties;
  return <div style={style} className={`overlay-canvas theme-${config.theme} position-${config.position} badge-${config.badgeSize} popup-${config.popupSize} ${config.motion ? '' : 'no-motion'}`}>
    {config.badge && !(state === 'live' && config.hideLive) && <div className="overlay-badge">{config.icon && <span aria-hidden="true" className={`overlay-symbol ${config.circleIcon ? 'circle' : ''} ${config.iconMatchText ? 'match' : ''}`}><BrandMark size={22}/></span>}<span>{config.overrideBadgeText && config.text ? config.text : label}</span>{state !== 'live' && <strong>{Math.round(delay / 1000)}<small>s</small></strong>}</div>}
    {popup && config.popup && <div className="overlay-popup"><div className="overlay-popup-mark" aria-hidden="true"><BrandMark size={48}/></div><p>{label}</p><h2>{title}</h2><div>{config.text || (state === 'building' ? t('Le direct continue pendant la préparation.', 'The stream stays live while preparing.') : state === 'delayed' ? t('Le stream est maintenant retardé.', 'The stream is now delayed.') : t('Vous voyez à nouveau le direct.', 'You are watching live again.'))}</div>{state !== 'live' && <strong>{Math.round(delay / 1000)}<small> s</small></strong>}</div>}
  </div>;
}
export function OverlayPage() {
  const [urlConfig] = useState(() => parseOverlay(new URLSearchParams(location.search)));
  const [managed] = useState(() => new URLSearchParams(location.search).get('managed') === 'true');
  const [viewer] = useState(() => crypto.randomUUID());
  // Preview pages (never the live OBS source) may show that the engine is unreachable.
  const [preview] = useState(() => new URLSearchParams(location.search).get('preview') === 'true');
  const [disconnected, setDisconnected] = useState(false);
  const [control, setControl] = useState<OverlayControl | null>(null);
  const config = managed && control?.config ? control.config : urlConfig;
  const [status, setStatus] = useState<OverlayStatus | null>(null);
  // Each mode change shows the popup under a new id; its own effect hides it 3.5 s later,
  // so restarting the status loop (language change, F4) never cancels the hide timer.
  const [popup, setPopup] = useState(0);
  useEffect(() => {
    if (!popup) return;
    const fade = setTimeout(() => setPopup(current => current === popup ? 0 : current), 3500);
    return () => clearTimeout(fade);
  }, [popup]);
  const previous = useRef<string | null>(null);
  useEffect(() => {
    if (!control?.test) return;
    const id = control.test.id;
    const timer = setTimeout(() => setControl(old => old?.test?.id === id ? { ...old, test: null } : old), Math.max(0, control.test.expires_at_ms - Date.now()));
    return () => clearTimeout(timer);
  }, [control?.test]);
  // AGY-m10: the language only sets the document language; it never restarts the status loop.
  useEffect(() => { document.documentElement.lang = config.lang; }, [config.lang]);
  useEffect(() => {
    document.body.classList.add('transparent');
    let cancelled = false; let timer: ReturnType<typeof setTimeout>; let failing = false;
    const controller = new AbortController();
    async function tick() {
      try {
        const response = await fetch(`/api/v1/overlay-status${managed ? `?viewer=${viewer}` : ''}`, { signal: timeoutSignal(1500, controller.signal), cache: 'no-store' });
        if (!response.ok) throw new Error(`Overlay status unavailable (HTTP ${response.status})`);
        const payload: unknown = await response.json();
        const next = parseOverlayStatus(payload);
        const nextControl = managed ? parseOverlayControl(payload) : null;
        if (!cancelled) {
          failing = false; setDisconnected(false);
          setStatus(next);
          setControl(nextControl);
          if (next.overlay_hidden) { previous.current = null; setPopup(0); }
          else if (next.mode !== 'instant' && previous.current !== null && previous.current !== next.effective_mode) setPopup(current => current + 1);
          previous.current = next.overlay_hidden ? null : next.effective_mode;
        }
      } catch (cause) {
        if (!cancelled) {
          // Hidden on air on purpose, but never silent: log once per outage with its cause.
          if (!failing) console.warn('Open-Delay overlay: engine status unavailable, overlay hidden', cause);
          failing = true; setDisconnected(true);
          setStatus(null); setControl(null); previous.current = null; setPopup(0);
        }
      }
      if (!cancelled) timer = setTimeout(tick, 500);
    }
    void tick();
    return () => { cancelled = true; controller.abort(); clearTimeout(timer); document.body.classList.remove('transparent'); };
  }, [managed, viewer]);
  if (preview && disconnected) return <div className="overlay-disconnected" role="status">{config.lang === 'fr' ? 'Overlay déconnecté du moteur' : 'Overlay disconnected from the engine'}</div>;
  if (managed && control?.config && control.test) return <OverlayVisual key={control.test.id} config={config} state={control.test.state} delay={control.test.delay_ms} popup={true}/>;
  const presentation = overlayPresentation(status, config);
  if (!presentation.visible) return null;
  return <OverlayVisual config={config} state={presentation.state} delay={presentation.delay} popup={popup > 0}/>;
}
