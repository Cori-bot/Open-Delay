import { useRef } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import { motion } from 'motion/react';
import { motionTokens } from '../motion';

/**
 * Highlight of the chosen option in a segmented control or a tab list. Render it
 * inside the selected button only: buttons sharing the same `group` make it slide
 * from the previous choice to the new one. Its parent button needs `position:
 * relative; isolation: isolate` (`.segmented` buttons and `[role=tab]` have it).
 */
export function SegmentIndicator({ group, radius = 6 }: { group: string; radius?: number }) {
  return <motion.span layoutId={group} aria-hidden="true" className="segment-indicator" style={{ borderRadius: radius }} transition={{ type: 'tween', duration: motionTokens.duration.base, ease: motionTokens.easing.smooth }}/>;
}

type Tab<T extends string> = { id: T; label: string; icon?: ReactNode; badge?: ReactNode };
const ids = (prefix: string, id: string) => ({ tab: `${prefix}-tab-${id}`, panel: `${prefix}-panel-${id}` });

/**
 * Sub-pages of a page (WAI-ARIA tabs): one tab stop, arrows / Home / End move and
 * select, the panel is labelled by its tab.
 */
export function SubTabs<T extends string>({ prefix, tabs, value, onChange, label, className = '' }: { prefix: string; tabs: Tab<T>[]; value: T; onChange: (value: T) => void; label: string; className?: string }) {
  const buttons = useRef<(HTMLButtonElement | null)[]>([]);
  const move = (event: KeyboardEvent, index: number) => {
    const last = tabs.length - 1;
    const next = { ArrowRight: index === last ? 0 : index + 1, ArrowLeft: index === 0 ? last : index - 1, Home: 0, End: last }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    onChange(tabs[next].id);
    buttons.current[next]?.focus();
  };
  return <div className={`subtabs ${className}`} role="tablist" aria-label={label}>
    {tabs.map((tab, index) => {
      const selected = tab.id === value;
      const { tab: tabId, panel: panelId } = ids(prefix, tab.id);
      return <button key={tab.id} ref={element => { buttons.current[index] = element; }} type="button" role="tab" id={tabId} aria-selected={selected} aria-controls={selected ? panelId : undefined} tabIndex={selected ? 0 : -1} onClick={() => onChange(tab.id)} onKeyDown={event => move(event, index)}>
        {selected && <SegmentIndicator group={`${prefix}-tabs`} radius={7}/>}{tab.icon}{tab.label}{tab.badge}
      </button>;
    })}
  </div>;
}

/** Content of the selected sub-tab; it fades in each time the tab changes. Focusable (WAI-ARIA tabs) so Tab from the tab list lands on it. */
export function TabPanel({ prefix, value, className = '', children }: { prefix: string; value: string; className?: string; children: ReactNode }) {
  const { tab, panel } = ids(prefix, value);
  return <div key={value} role="tabpanel" tabIndex={0} id={panel} aria-labelledby={tab} className={`tab-panel ${className}`}>{children}</div>;
}
