/** Pause before a first bubble opens on hover, so passing over a control does not flash it. */
export const TIP_DELAY_MS = 350;
/** After a bubble closes, the next one opens at once for this long (moving along a row of controls). */
export const TIP_WARM_MS = 1000;

/**
 * "Warm" tooltips shared by every `Tip`: the first one waits, the following ones open
 * immediately (and without their entrance animation) while the pointer moves from one
 * control to the next. Kept apart from React so it is unit-tested.
 */
export function createTipWarmth() {
  let warmUntil = -Infinity;
  return {
    /** Hover delay for a bubble asked to open at `now`. */
    delay: (now: number) => now < warmUntil ? 0 : TIP_DELAY_MS,
    /** A bubble that was visible closed at `now`. */
    closed: (now: number) => { warmUntil = now + TIP_WARM_MS; },
    /** A bubble opened at `now` without waiting. */
    warm: (now: number) => now < warmUntil,
  };
}
export const tipWarmth = createTipWarmth();
