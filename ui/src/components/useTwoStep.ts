import { useCallback, useEffect, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';

/** How long a first press keeps an action armed. */
export const ARM_MS = 4000;
/** UR1: a confirmation sooner than this after arming is a double click, not a decision. */
export const CONFIRM_MIN_MS = 400;

/**
 * Two-step confirmation shared by the irreversible live actions (Cut, Panic, mode change).
 * A first press arms `key` for 4 s; a second, deliberate press confirms and runs it once.
 * A double click (`detail > 1`), a press under 400 ms after arming, or the same action
 * still running never confirms. Escape disarms wherever the focus is. Works the same with
 * mouse, keyboard, screen readers and hotkeys (pass `detail = 1`).
 */
export function useTwoStep<K extends string>() {
  const [armed, setArmed] = useState<K | null>(null);
  const armedAt = useRef(0);
  const running = useRef(new Set<K>());
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  useEffect(() => {
    if (!armed) return;
    const escape = (event: KeyboardEvent) => { if (event.key === 'Escape') { window.clearTimeout(timer.current); setArmed(null); } };
    document.addEventListener('keydown', escape);
    return () => document.removeEventListener('keydown', escape);
  }, [armed]);
  const disarm = useCallback(() => { window.clearTimeout(timer.current); setArmed(null); }, []);
  const press = (key: K, detail: number, confirm: () => Promise<unknown>) => {
    if (running.current.has(key)) return;
    if (armed === key) {
      if (detail > 1 || performance.now() - armedAt.current < CONFIRM_MIN_MS) return;
      disarm();
      running.current.add(key);
      void confirm().finally(() => { running.current.delete(key); });
      return;
    }
    window.clearTimeout(timer.current);
    armedAt.current = performance.now();
    setArmed(key);
    timer.current = window.setTimeout(() => setArmed(null), ARM_MS);
  };
  // UR1: a held Enter repeats keydown, and each repeat would click: only the first press counts.
  const ignoreRepeat = (event: ReactKeyboardEvent) => { if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault(); };
  return { armed, press, disarm, ignoreRepeat };
}
