import { useId } from 'react';
import type { ReactNode } from 'react';
import { AppIcon as Icon } from './AppIcon';
import { SegmentIndicator } from './SubTabs';
import { Tip } from './Tip';
import { useTwoStep } from './useTwoStep';
import type { Command, Mode, Status } from '../types';

type Translate = (fr: string, en: string) => string;
const modes = ['instant', 'overlay'] as const;

/**
 * Instant / Overlay switch. The engine returns every connected output to live when the
 * mode changes, outputs outside the group included (controller `SetMode`), so while one
 * is connected the change takes two presses, like Cut (see useTwoStep). The current mode
 * sends nothing. `tips` adds the explanation bubbles (dashboard; the dock has no room).
 */
export function ModeSwitch({ status, busy, run, t, group, tips = false, iconSize = 16, className = '', blocked = false }: { status: Status | null; busy: boolean; run: (command: Omit<Command, 'id'>) => Promise<void>; t: Translate; group: string; tips?: boolean; iconSize?: number; className?: string; blocked?: boolean }) {
  const mode = status?.mode ?? 'instant';
  const { armed, press, disarm, ignoreRepeat } = useTwoStep<Mode>();
  const helpId = useId();
  const live = !!status?.routes.some(route => route.is_connected);
  const scope = t('Changer de mode remet toutes les sorties connectées au direct, même celles hors du groupe.', 'Changing the mode returns every connected output to live, including those outside the group.');
  const change = (value: Mode, detail: number) => {
    if (value === mode) { disarm(); return; }
    const send = () => run({ action: 'set_mode', mode: value });
    if (live) press(value, detail, send); else void send();
  };
  const name = (value: Mode) => value === 'instant' ? 'Instant' : 'Overlay';
  const explain = (value: Mode): ReactNode => <>{value === 'instant' ? <><b>Instant</b>{t('Le délai s’active d’un coup, depuis l’historique déjà enregistré. S’il manque de l’historique, il est d’abord préparé.', 'The delay switches on at once, from the history already recorded. If history is missing, it is prepared first.')}</> : <><b>Overlay</b>{t('Le direct continue pendant que le délai se construit ; l’overlay prévient votre public.', 'Live continues while the delay builds up; the overlay keeps your audience informed.')}</>}<small>{scope} {t('Deux clics pour confirmer pendant le stream.', 'Two clicks to confirm while streaming.')}</small></>;
  const button = (value: Mode, tip?: string) => <button key={value} type="button" className={armed === value ? 'armed' : undefined} aria-pressed={mode === value} aria-label={armed === value ? t(`Confirmer : passer en ${name(value)}`, `Confirm: switch to ${name(value)}`) : undefined} aria-describedby={tip ? `${tip} ${helpId}` : helpId} disabled={busy || !status || blocked} onKeyDown={ignoreRepeat} onClick={event => change(value, event.detail)}>
    {mode === value && <SegmentIndicator group={group}/>}<Icon name={value === 'instant' ? 'clock' : 'overlay'} size={iconSize}/>{name(value)}{armed === value && ' ?'}
  </button>;
  return <div className={`mode-switch segmented ${className}`} role="group" aria-label={t('Mode de délai', 'Delay mode')} onBlur={event => { if (armed && !event.currentTarget.contains(event.relatedTarget as Node | null)) disarm(); }}>
    {modes.map(value => tips ? <Tip key={value} align={value === 'instant' ? 'start' : 'end'} text={explain(value)}>{tip => button(value, tip)}</Tip> : button(value))}
    <span id={helpId} hidden>{live ? scope : ''}</span>
    <span className="sr-only" role="status">{armed ? `${scope} ${t('Cliquez de nouveau pour confirmer.', 'Click again to confirm.')}` : ''}</span>
  </div>;
}
