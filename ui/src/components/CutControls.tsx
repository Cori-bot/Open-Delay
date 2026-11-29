import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent, ReactNode } from 'react';
import { AppIcon as Icon } from './AppIcon';
import { SecondsField } from './SecondsField';
import { Tip } from './Tip';
import { cutAvailability } from '../engineLogic';
import type { CutBlock } from '../engineLogic';
import type { Command, RouteStatus } from '../types';

type Translate = (fr: string, en: string) => string;
type Action = 'dump' | 'panic';
type Armed = Action | null;
/** How long a first click keeps the action armed. */
export const ARM_MS = 4000;
/** UR1: a confirmation sooner than this after arming is a double click, not a decision. */
export const CONFIRM_MIN_MS = 400;
const presets = [5, 10, 30];

/**
 * K6: "Cut" (dump N s of the delayed output) and "Panic" (live now, nothing
 * delayed sent meanwhile). Both are irreversible, so a first click only arms
 * the button for 4 s and a second, deliberate click confirms: works identically
 * with mouse, keyboard and screen readers (no press-and-hold). A double click, a
 * held Enter or a click less than 400 ms after arming never confirms (UR1).
 * Escape, or leaving the controls, disarms. `compact` (OBS dock) keeps the same
 * safety but drops the length picker: it cuts the saved length (`initialSeconds`).
 */
export function CutControls({ connected, run, initialSeconds, mode, t, compact = false }: { connected: RouteStatus[]; run: (command: Omit<Command, 'id'>) => Promise<void>; initialSeconds: number; mode: 'instant' | 'overlay'; t: Translate; compact?: boolean }) {
  const [seconds, setSeconds] = useState(initialSeconds);
  const [armed, setArmed] = useState<Armed>(null);
  const armedAt = useRef(0);
  const running = useRef<Record<Action, boolean>>({ dump: false, panic: false });
  const timer = useRef<number | undefined>(undefined);
  const { dump, panic } = cutAvailability(connected, seconds);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  useEffect(() => {
    // A button that became unavailable is never left armed.
    if ((armed === 'dump' && dump) || (armed === 'panic' && !panic)) setArmed(null);
  }, [armed, dump, panic]);
  const disarm = () => { window.clearTimeout(timer.current); setArmed(null); };
  useEffect(() => {
    // UR5: Escape disarms wherever the focus is (a mouse click does not always focus the button).
    if (!armed) return;
    const escape = (event: KeyboardEvent) => { if (event.key === 'Escape') { window.clearTimeout(timer.current); setArmed(null); } };
    document.addEventListener('keydown', escape);
    return () => document.removeEventListener('keydown', escape);
  }, [armed]);
  const arm = (action: Action, detail: number) => {
    // UR5: the same command still running is not sent again.
    if (running.current[action]) return;
    if (armed === action) {
      // UR1: the second click of a double click, or a click too soon after arming, keeps the button armed.
      if (detail > 1 || performance.now() - armedAt.current < CONFIRM_MIN_MS) return;
      disarm();
      running.current[action] = true;
      void run(action === 'dump' ? { action: 'dump', seconds } : { action: 'panic' }).finally(() => { running.current[action] = false; });
      return;
    }
    window.clearTimeout(timer.current);
    armedAt.current = performance.now();
    setArmed(action);
    timer.current = window.setTimeout(() => setArmed(null), ARM_MS);
  };
  // UR1: a held Enter repeats keydown, and each repeat would click: only the first press counts.
  const ignoreRepeat = (event: ReactKeyboardEvent) => { if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault(); };
  const hints: Record<CutBlock, string> = {
    disconnected: t('Aucune sortie connectée.', 'No connected output.'),
    issue: t('Indisponible tant qu’une sortie est en erreur ou en reconnexion.', 'Unavailable while an output is failing or reconnecting.'),
    transition: t('Bascule en cours.', 'Transition in progress.'),
    no_delay: t('Aucun délai actif à couper.', 'No active delay to cut.'),
    exceeds: t('La coupe doit rester plus courte que le délai effectif ; utilisez Panique pour revenir au direct.', 'The cut must stay shorter than the effective delay; use Panic to go live.'),
  };
  const status = armed === 'dump' ? t(`Cliquez de nouveau pour couper ${seconds} s du différé.`, `Click again to cut ${seconds} s of the delayed output.`)
    : armed === 'panic' ? t('Cliquez de nouveau pour revenir au direct immédiatement.', 'Click again to go live immediately.')
    : dump ? hints[dump] : t(`Les ${seconds} prochaines secondes différées ne seront jamais diffusées (arrondi à l’image clé suivante).`, `The next ${seconds} delayed seconds will never be broadcast (rounded up to the next keyframe).`);
  const dumpTip = <><b>{t(`Couper ${seconds} s`, `Cut ${seconds} s`)}</b>{t(`Supprime les ${seconds} prochaines secondes du différé : vos spectateurs ne les verront jamais, l’image saute en avant. Vous restez en différé.`, `Removes the next ${seconds} seconds of the delayed output: viewers never see them, the picture jumps forward. You stay delayed.`)} {mode === 'overlay' ? t('Mode Overlay : le délai d’origine se reconstruit ensuite derrière l’overlay.', 'Overlay mode: the original delay is then rebuilt behind the overlay.') : t(`Mode Instant : le délai baisse de ${seconds} s et reste ainsi.`, `Instant mode: the delay drops by ${seconds} s and stays there.`)}<small>{t('Pour retirer un moment précis sans quitter le différé. Deux clics pour confirmer.', 'To remove a specific moment without leaving the delay. Two clicks to confirm.')}</small></>;
  const panicTip = <><b>{t('Panique', 'Panic')}</b>{t('Retour immédiat au direct. Tout ce qui attendait dans le différé est abandonné et ne sera jamais diffusé, pas même une image. Le stream se fige 2 à 10 s au plus, le temps de la prochaine image clé, puis le direct reprend.', 'Immediate return to live. Everything waiting in the delay is dropped and never broadcast, not even one frame. The stream freezes for 2 to 10 s at most, until the next keyframe, then live resumes.')}<small>{t('En cas d’urgence : rien de ce qui précède n’est diffusé. Deux clics pour confirmer.', 'For emergencies: nothing from before is broadcast. Two clicks to confirm.')}</small></>;
  // The dock has no room for bubbles over the delay: there the status line (read by screen readers) explains instead.
  const explain = (text: ReactNode, align: 'start' | 'end', render: (tip?: string) => ReactNode) => compact ? render() : <Tip text={text} align={align} className="cut-tip">{render}</Tip>;
  return <div className="cut-controls" onBlur={event => { if (armed && !event.currentTarget.contains(event.relatedTarget as Node | null)) disarm(); }}>
    <div className="cut-row">
      {!compact && <div className="cut-length" role="group" aria-label={t('Durée à couper', 'Length to cut')}>
        {presets.map(value => <button type="button" key={value} aria-pressed={seconds === value} className={seconds === value ? 'chosen' : ''} onClick={() => { disarm(); setSeconds(value); }}>{value}<small>s</small></button>)}
        <label className="sr-only" htmlFor="cut-seconds">{t('Durée à couper en secondes', 'Length to cut in seconds')}</label>
        <SecondsField id="cut-seconds" min={1} max={600} value={seconds} change={value => { disarm(); setSeconds(value); }}/>
      </div>}
      {/* UR5: aria-disabled keeps an unavailable button focusable, so its explanation stays readable. */}
      {explain(dumpTip, 'start', tip => <button type="button" className={`button secondary cut-button ${armed === 'dump' ? 'armed' : ''}`} aria-disabled={!!dump} aria-describedby={tip ? `cut-status ${tip}` : 'cut-status'} onKeyDown={ignoreRepeat} onClick={event => { if (!dump) arm('dump', event.detail); }}><Icon name="cut" size={16}/>{armed === 'dump' ? (compact ? t('Confirmer', 'Confirm') : t(`Confirmer : couper ${seconds} s`, `Confirm: cut ${seconds} s`)) : t(`Couper ${seconds} s`, `Cut ${seconds} s`)}</button>)}
      {explain(panicTip, 'end', tip => <button type="button" className={`button secondary panic-button ${armed === 'panic' ? 'armed' : ''}`} aria-disabled={!panic} aria-describedby={tip ? `cut-status ${tip}` : 'cut-status'} onKeyDown={ignoreRepeat} onClick={event => { if (panic) arm('panic', event.detail); }}><Icon name="panic" size={16}/>{armed === 'panic' ? (compact ? t('Confirmer', 'Confirm') : t('Confirmer : direct immédiat', 'Confirm: live now')) : t('Panique', 'Panic')}</button>)}
    </div>
    <p id="cut-status" className={compact ? 'sr-only' : 'cut-status'} role="status">{status}</p>
  </div>;
}
