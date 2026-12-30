import { useEffect, useImperativeHandle, useState } from 'react';
import type { ReactNode, Ref } from 'react';
import { AppIcon as Icon } from './AppIcon';
import { SecondsField } from './SecondsField';
import { Tip } from './Tip';
import { useTwoStep } from './useTwoStep';
import { cutAvailability } from '../engineLogic';
import type { CutBlock } from '../engineLogic';
import type { Command, RouteStatus } from '../types';

export { ARM_MS, CONFIRM_MIN_MS } from './useTwoStep';
type Translate = (fr: string, en: string) => string;
type Action = 'dump' | 'panic';
/** Lets a shortcut press Cut or Panic like a click: the first press arms, a second one confirms. */
export type CutHandle = { request: (action: Action) => void; disarm: () => void };
const presets = [5, 10, 30];

/**
 * K6: "Cut" (dump N s of the delayed output) and "Panic" (live now, nothing
 * delayed sent meanwhile). Both are irreversible, so a first click only arms
 * the button for 4 s and a second, deliberate click confirms (see useTwoStep):
 * works identically with mouse, keyboard, screen readers and shortcuts routed
 * through `handle`. Escape, or leaving the controls, disarms. `compact` (OBS dock)
 * keeps the same safety but drops the length picker and the bubbles: it cuts the
 * saved length (`initialSeconds`). `lead` opens the row (the dashboard's "Go live"):
 * pressing it disarms Cut and Panic.
 */
export function CutControls({ connected, run, initialSeconds, mode, t, compact = false, handle, lead, draining = false, drainRemainingMs = 0 }: { connected: RouteStatus[]; run: (command: Omit<Command, 'id'>) => Promise<void>; initialSeconds: number; mode: 'instant' | 'overlay'; t: Translate; compact?: boolean; handle?: Ref<CutHandle>; lead?: ReactNode; draining?: boolean; drainRemainingMs?: number }) {
  const [seconds, setSeconds] = useState(initialSeconds);
  const { armed, press, disarm, ignoreRepeat } = useTwoStep<Action>();
  const { dump, panic } = cutAvailability(connected, seconds);
  useEffect(() => {
    // A button that became unavailable is never left armed.
    if ((armed === 'dump' && dump) || (armed === 'panic' && !panic)) disarm();
  }, [armed, dump, panic, disarm]);
  const arm = (action: Action, detail: number) => {
    if (draining) { disarm(); void run(action === 'dump' ? { action: 'cancel_drain' } : { action: 'panic' }); return; }
    press(action, detail, () => run(action === 'dump' ? { action: 'dump', seconds } : { action: 'panic' }));
  };
  useImperativeHandle(handle, () => ({ request: action => { if (draining || (action === 'dump' ? !dump : panic)) arm(action, 1); }, disarm }));
  const hints: Record<CutBlock, string> = {
    disconnected: t('Aucune sortie connectée.', 'No connected output.'),
    issue: t('Indisponible tant qu’une sortie est en erreur ou en reconnexion.', 'Unavailable while an output is failing or reconnecting.'),
    transition: t('Bascule en cours.', 'Transition in progress.'),
    no_delay: t('Aucun délai actif à couper.', 'No active delay to cut.'),
    exceeds: t('La coupe doit rester plus courte que le délai effectif ; utilisez Panique pour revenir au direct.', 'The cut must stay shorter than the effective delay; use Panic to go live.'),
  };
  const status = draining ? t(`Vidage en cours · ${Math.ceil(drainRemainingMs / 1000)} s restantes. Couper immédiatement ou Panique annule l’attente.`, `Drain in progress · ${Math.ceil(drainRemainingMs / 1000)} s left. Cut now or Panic ends the wait.`)
    : armed === 'dump' ? t(`Cliquez de nouveau pour couper ${seconds} s du différé.`, `Click again to cut ${seconds} s of the delayed output.`)
    : armed === 'panic' ? t('Cliquez de nouveau pour revenir au direct immédiatement.', 'Click again to go live immediately.')
    : dump ? hints[dump] : t(`Les ${seconds} prochaines secondes différées ne seront jamais diffusées (arrondi à l’image clé suivante).`, `The next ${seconds} delayed seconds will never be broadcast (rounded up to the next keyframe).`);
  const panicHelp = draining ? t('Retour immédiat au direct. Le contenu restant dans le différé est abandonné.', 'Return to live immediately. Remaining delayed content is discarded.') : !panic ? (dump === 'disconnected' ? hints.disconnected : t('Vous êtes déjà en direct.', 'You are already live.')) : t('Retour immédiat au direct : rien de ce qui attend dans le différé n’est diffusé. Deux clics pour confirmer.', 'Immediate return to live: nothing waiting in the delay is broadcast. Two clicks to confirm.');
  const dumpTip = draining ? <><b>{t('Couper immédiatement', 'Cut immediately')}</b>{t('Arrête le vidage et abandonne le différé restant. Un clic.', 'Stops the drain and discards the remaining delay. One click.')}</> : <><b>{t(`Couper ${seconds} s`, `Cut ${seconds} s`)}</b>{t(`Supprime les ${seconds} prochaines secondes du différé : vos spectateurs ne les verront jamais, l’image saute en avant. Vous restez en différé.`, `Removes the next ${seconds} seconds of the delayed output: viewers never see them, the picture jumps forward. You stay delayed.`)} {mode === 'overlay' ? t('Mode Overlay : le délai d’origine se reconstruit ensuite derrière l’overlay.', 'Overlay mode: the original delay is then rebuilt behind the overlay.') : t(`Mode Instant : le délai baisse de ${seconds} s et reste ainsi.`, `Instant mode: the delay drops by ${seconds} s and stays there.`)}<small>{t('Pour retirer un moment précis sans quitter le différé. Deux clics pour confirmer.', 'To remove a specific moment without leaving the delay. Two clicks to confirm.')}</small></>;
  const panicTip = <><b>{t('Panique', 'Panic')}</b>{draining ? panicHelp : <>{t('Retour immédiat au direct. Tout ce qui attendait dans le différé est abandonné et ne sera jamais diffusé, pas même une image. Le stream se fige 2 à 10 s au plus, le temps de la prochaine image clé, puis le direct reprend.', 'Immediate return to live. Everything waiting in the delay is dropped and never broadcast, not even one frame. The stream freezes for 2 to 10 s at most, until the next keyframe, then live resumes.')}<small>{t('En cas d’urgence : rien de ce qui précède n’est diffusé. Deux clics pour confirmer.', 'For emergencies: nothing from before is broadcast. Two clicks to confirm.')}</small></>}</>;
  // The dock has no room for bubbles over the delay: there the status line (read by screen readers) explains instead.
  const explain = (text: ReactNode, align: 'start' | 'end', render: (tip?: string) => ReactNode) => compact ? render() : <Tip text={text} align={align} className="cut-tip">{render}</Tip>;
  return <div className="cut-controls" onBlur={event => { if (armed && !event.currentTarget.contains(event.relatedTarget as Node | null)) disarm(); }}>
    {/* Any other press in the row (Go live, a length) cancels an armed Cut or Panic. */}
    <div className="cut-row" onClickCapture={event => { if (armed && !(event.target as Element).closest('.cut-button, .panic-button')) disarm(); }}>
      {lead}
      {!compact && <div className="cut-length" role="group" aria-label={t('Durée à couper', 'Length to cut')}>
        {presets.map(value => <button type="button" key={value} aria-pressed={seconds === value} className={seconds === value ? 'chosen' : ''} onClick={() => { disarm(); setSeconds(value); }}>{value}<small>s</small></button>)}
        <label className="sr-only" htmlFor="cut-seconds">{t('Durée à couper en secondes', 'Length to cut in seconds')}</label>
        <SecondsField id="cut-seconds" min={1} max={600} value={seconds} change={value => { disarm(); setSeconds(value); }}/>
      </div>}
      {/* UR5: aria-disabled keeps an unavailable button focusable, so its explanation stays readable. */}
      {explain(dumpTip, 'start', tip => <button type="button" className={`button secondary cut-button ${armed === 'dump' ? 'armed' : ''}`} aria-disabled={!draining && !!dump} aria-label={compact ? (draining ? t('Couper immédiatement', 'Cut immediately') : armed === 'dump' ? t(`Confirmer : couper ${seconds} s`, `Confirm: cut ${seconds} s`) : t(`Couper ${seconds} s`, `Cut ${seconds} s`)) : undefined} aria-describedby={tip ? `${tip} cut-dump-help` : 'cut-dump-help'} title={compact && !draining && dump ? hints[dump] : undefined} onKeyDown={ignoreRepeat} onClick={event => { if (draining || !dump) arm('dump', event.detail); }}><Icon name="cut" size={16}/>{compact ? <span className="cut-label">{draining ? t('Couper maintenant', 'Cut now') : t(`Couper ${seconds} s`, `Cut ${seconds} s`)}{armed === 'dump' && ' ?'}</span> : draining ? t('Couper immédiatement', 'Cut immediately') : armed === 'dump' ? t(`Confirmer : couper ${seconds} s`, `Confirm: cut ${seconds} s`) : t(`Couper ${seconds} s`, `Cut ${seconds} s`)}</button>)}
      {explain(panicTip, 'end', tip => <button type="button" className={`button secondary panic-button ${armed === 'panic' ? 'armed' : ''}`} aria-disabled={!draining && !panic} aria-label={compact ? (draining ? t('Panique immédiate', 'Panic now') : armed === 'panic' ? t('Confirmer : direct immédiat', 'Confirm: live now') : t('Panique', 'Panic')) : undefined} aria-describedby={tip ? `${tip} cut-panic-help` : 'cut-panic-help'} title={compact && !draining && !panic ? panicHelp : undefined} onKeyDown={ignoreRepeat} onClick={event => { if (draining || panic) arm('panic', event.detail); }}><Icon name="panic" size={16}/>{compact ? <span className="cut-label">{draining ? t('Panique maintenant', 'Panic now') : t('Panique', 'Panic')}{armed === 'panic' && ' ?'}</span> : draining ? t('Panique immédiate', 'Panic now') : armed === 'panic' ? t('Confirmer : direct immédiat', 'Confirm: live now') : t('Panique', 'Panic')}</button>)}
    </div>
    <p id="cut-status" className={compact ? 'sr-only' : 'cut-status'} role="status">{status}</p>
    {/* Each button has its own description: why it is unavailable, or what a confirmation does. */}
    <span id="cut-dump-help" hidden>{draining ? t('Arrête le vidage immédiatement et abandonne le différé restant.', 'Stops the drain immediately and discards the remaining delay.') : armed === 'dump' ? status : dump ? hints[dump] : t(`Les ${seconds} prochaines secondes différées ne seront jamais diffusées. Deux clics pour confirmer.`, `The next ${seconds} delayed seconds will never be broadcast. Two clicks to confirm.`)}</span>
    <span id="cut-panic-help" hidden>{armed === 'panic' ? status : panicHelp}</span>
  </div>;
}
