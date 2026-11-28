import { useState } from 'react';
import type { InputHTMLAttributes } from 'react';

type Props = Omit<InputHTMLAttributes<HTMLInputElement>, 'value' | 'onChange' | 'type' | 'min' | 'max'> & {
  value: number;
  min: number;
  max: number;
  change: (value: number) => void;
};

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, Math.round(value)));

/**
 * UR5: whole seconds typed as text. The field can be emptied while typing; every
 * number typed is applied clamped to [min, max], and the text is rewritten on blur
 * (an empty field returns to the last applied value).
 */
export function SecondsField({ value, min, max, change, onFocus, onBlur, ...rest }: Props) {
  const [text, setText] = useState<string | null>(null);
  // AGY-m10: only a different value is reported (an unchanged field never disarms Cut or dirties a form).
  const apply = (typed: number) => { const next = clamp(typed, min, max); if (next !== value) change(next); };
  return <input {...rest} type="number" min={min} max={max} step="1" value={text ?? String(value)}
    onFocus={event => { setText(String(value)); onFocus?.(event); }}
    onChange={event => {
      setText(event.target.value);
      const typed = event.target.value.trim() === '' ? NaN : Number(event.target.value);
      if (Number.isFinite(typed)) apply(typed);
    }}
    onBlur={event => {
      const typed = text === null || text.trim() === '' ? NaN : Number(text);
      if (Number.isFinite(typed)) apply(typed);
      setText(null);
      onBlur?.(event);
    }}/>;
}
