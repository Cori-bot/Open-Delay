import { Popover } from '@base-ui/react/popover';
import { TriangleAlert, Info } from 'lucide-react';
import type { RouteStatus } from '../types';
import { describeWarning, highestSeverity, severityOf, visibleWarnings } from '../warnings';
import './RouteWarnings.css';

type Translate = (fr: string, en: string) => string;

/**
 * C-3: discreet per-route badge for live encoder diagnostics. It is a
 * separate control labelled "OBS settings", never a delay state; the detail
 * opens on hover, focus or click with the OBS setting to change.
 */
export function RouteWarnings({ route, t }: { route?: RouteStatus; t: Translate }) {
  const warnings = visibleWarnings(route);
  if (!warnings.length) return null;
  const worst = highestSeverity(warnings);
  const items = warnings.map(warning => ({ warning, text: describeWarning(warning, t, route?.platform ?? route?.id) }));
  const count = warnings.length;
  const label = t(`${count} avertissement${count > 1 ? 's' : ''} de réglage OBS, le plus important : ${items[0].text.title}`, `${count} OBS setting warning${count > 1 ? 's' : ''}, most important: ${items[0].text.title}`);
  const Mark = worst === 'info' ? Info : TriangleAlert;
  return <Popover.Root>
    <Popover.Trigger openOnHover delay={150} className={`route-warnings-badge ${worst}`} aria-label={label}>
      <Mark size={13} strokeWidth={1.8} aria-hidden="true"/><span>{t('Réglages OBS', 'OBS settings')}</span>{count > 1 && <b>{count}</b>}
    </Popover.Trigger>
    <Popover.Portal>
      <Popover.Positioner className="route-warnings-positioner" sideOffset={6} collisionPadding={16}>
        <Popover.Popup className="route-warnings-popup">
          <Popover.Title className="route-warnings-title">{t('Diagnostic du flux reçu', 'Incoming stream check')}</Popover.Title>
          <ul>{items.map(({ warning, text }, index) => <li key={`${warning.code}-${index}`} className={severityOf(warning)}>
            <span className="route-warnings-severity">{text.severity}</span>
            <strong>{text.title}</strong>
            {text.action && <p>{text.action}</p>}
          </li>)}</ul>
          <p className="route-warnings-note">{t('Mesuré en direct sur ce que OBS envoie. N’affecte pas le délai.', 'Measured live on what OBS sends. Does not affect the delay.')}</p>
        </Popover.Popup>
      </Popover.Positioner>
    </Popover.Portal>
  </Popover.Root>;
}
