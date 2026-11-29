import { useEffect, useId, useRef, useState } from 'react';
import type { ReactNode } from 'react';

/**
 * Explanation bubble for a control. Opens on hover (after a short pause, so
 * passing over the button does not flash it) and at once on keyboard focus.
 * It stays open while the pointer is over the bubble and closes with Escape
 * (WCAG 1.4.13). The text is always in the DOM, linked with aria-describedby,
 * so screen readers read it even when it is not shown.
 */
export function Tip({ text, align = 'start', className = '', children }: { text: ReactNode; align?: 'start' | 'end'; className?: string; children: (tipId: string) => ReactNode }) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [side, setSide] = useState(align);
  const [below, setBelow] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  const timer = useRef<number | undefined>(undefined);
  const show = (delay: number) => {
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      // Keep the bubble on screen: flip to the other edge of the control when it would overflow.
      const rect = anchor.current?.getBoundingClientRect();
      const width = Math.min(300, window.innerWidth * 0.8);
      if (rect) setSide(align === 'start' ? (rect.left + width > window.innerWidth - 8 ? 'end' : 'start') : (rect.right - width < 8 ? 'start' : 'end'));
      // Bubbles open above; near the top of the window there is no room, so they open below.
      if (rect) setBelow(rect.top < 240 && window.innerHeight - rect.bottom > rect.top);
      setOpen(true);
    }, delay);
  };
  const hide = () => { window.clearTimeout(timer.current); setOpen(false); };
  useEffect(() => () => window.clearTimeout(timer.current), []);
  useEffect(() => {
    if (!open) return;
    const escape = (event: KeyboardEvent) => { if (event.key === 'Escape') setOpen(false); };
    document.addEventListener('keydown', escape);
    return () => document.removeEventListener('keydown', escape);
  }, [open]);
  return <span ref={anchor} className={`tip-anchor ${className}`} onPointerEnter={event => { if (event.pointerType !== 'touch') show(350); }} onPointerLeave={hide} onFocus={() => show(0)} onBlur={hide}>
    {children(id)}
    <span role="tooltip" id={id} className={`tip tip-${side} ${below ? 'tip-below' : ''}`} data-open={open}>{text}</span>
  </span>;
}
