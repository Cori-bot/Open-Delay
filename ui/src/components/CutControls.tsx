import { useEffect, useRef, useState } from 'react';
import { AppIcon as Icon } from './AppIcon';
import { cutAvailability } from '../engineLogic';
import type { CutBlock } from '../engineLogic';
import type { Command, RouteStatus } from '../types';

type Translate = (fr: string, en: string) => string;
type Armed = 'dump' | 'panic' | null;
/** How long a first click keeps the action armed. */
export const ARM_MS = 4000;
const presets = [5, 10, 30];

/**
 * K6: "Cut" (dump N s of the delayed output) and "Panic" (live now, nothing
 * delayed sent meanwhile). Both are irreversible, so a first click only arms
 * the button for 4 s and a second click confirms: works identically with
 * mouse, keyboard and screen readers (no press-and-hold), and Escape disarms.
 */
export function CutControls({ connected, run, initialSeconds, t }: { connected: RouteStatus[]; run: (command: Omit<Command, 'id'>) => void; initialSeconds: number; t: Translate }) {
  const [seconds, setSeconds] = useState(initialSeconds);
  const [armed, setArmed] = useState<Armed>(null);
  const timer = useRef<number | undefined>(undefined);
  const { dump, panic } = cutAvailability(connected, seconds);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  useEffect(() => {
    // A button that became unavailable is never left armed.
    if ((armed === 'dump' && dump) || (armed === 'panic' && !panic)) setArmed(null);
  }, [armed, dump, panic]);
  const arm = (action: Exclude<Armed, null>) => {
    window.clearTimeout(timer.current);
    if (armed === action) {
      setArmed(null);
      run(action === 'dump' ? { action: 'dump', seconds } : { action: 'panic' });
      return;
    }
    setArmed(action);
    timer.current = window.setTimeout(() => setArmed(null), ARM_MS);
  };
  const disarm = () => { window.clearTimeout(timer.current); setArmed(null); };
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
  return <div className="cut-controls" onKeyDown={event => { if (event.key === 'Escape' && armed) { event.stopPropagation(); disarm(); } }}>
    <div className="cut-row">
      <div className="cut-length" role="group" aria-label={t('Durée à couper', 'Length to cut')}>
        {presets.map(value => <button type="button" key={value} aria-pressed={seconds === value} className={seconds === value ? 'chosen' : ''} onClick={() => { disarm(); setSeconds(value); }}>{value}<small>s</small></button>)}
        <label className="sr-only" htmlFor="cut-seconds">{t('Durée à couper en secondes', 'Length to cut in seconds')}</label>
        <input id="cut-seconds" type="number" min="1" max="600" step="1" value={seconds} onChange={event => { disarm(); setSeconds(Math.min(600, Math.max(1, Math.round(Number(event.target.value)) || 1))); }}/>
      </div>
      <button type="button" className={`button secondary cut-button ${armed === 'dump' ? 'armed' : ''}`} disabled={!!dump} aria-describedby="cut-status" onClick={() => arm('dump')}><Icon name="cut" size={16}/>{armed === 'dump' ? t(`Confirmer : couper ${seconds} s`, `Confirm: cut ${seconds} s`) : t(`Couper ${seconds} s`, `Cut ${seconds} s`)}</button>
      <button type="button" className={`button secondary panic-button ${armed === 'panic' ? 'armed' : ''}`} disabled={!panic} aria-describedby="cut-status" onClick={() => arm('panic')}><Icon name="panic" size={16}/>{armed === 'panic' ? t('Confirmer : direct immédiat', 'Confirm: live now') : t('Panique', 'Panic')}</button>
    </div>
    <p id="cut-status" className="cut-status" role="status">{status}</p>
  </div>;
}
