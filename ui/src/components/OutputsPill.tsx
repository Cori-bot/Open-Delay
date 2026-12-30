import { createContext, useContext } from 'react';

type Translate = (fr: string, en: string) => string;
/** What the page titles show about the outputs; provided once by the app shell. */
export type OutputsState = { unreachable: boolean; connected: number; t: Translate };
export const OutputsContext = createContext<OutputsState | null>(null);

/**
 * State of the outputs, next to every page title (it replaced the 48 px top bar):
 * engine unreachable, disconnected, or the number of connected outputs. Text first,
 * the dot only repeats it.
 */
export function OutputsPill() {
  const state = useContext(OutputsContext);
  if (!state) return null;
  const { unreachable, connected, t } = state;
  const tone = unreachable ? 'warning' : connected ? 'online' : '';
  const label = unreachable ? t('Moteur injoignable', 'Engine unavailable')
    : connected > 1 ? t(`${connected} sorties actives`, `${connected} active outputs`)
    : connected === 1 ? t('1 sortie active', '1 active output')
    : t('Déconnecté', 'Disconnected');
  return <span className={`outputs-pill ${tone}`}><span key={tone || 'off'} className="status-dot" aria-hidden="true"/><span key={label} className="state-label">{label}</span></span>;
}
