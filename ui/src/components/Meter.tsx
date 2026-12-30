// Progress gauge. The native <progress> stays for screen readers and keeps its track;
// the visible fill is a span scaled along X, so each new value glides there
// (transform only, see `.meter-fill` in studio.css) instead of jumping.
export function Meter({ value, max, label, className = '' }: { value: number; max: number; label: string; className?: string }) {
  const ratio = max > 0 ? Math.min(1, Math.max(0, value / max)) : 0;
  return <span className={`meter ${className}`}>
    <progress aria-label={label} max={max} value={value}/>
    <span className="meter-fill" aria-hidden="true" style={{ transform: `scaleX(${ratio})` }}/>
  </span>;
}
