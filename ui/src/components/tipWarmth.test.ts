import { describe, expect, it } from 'vitest';
import { createTipWarmth, TIP_DELAY_MS, TIP_WARM_MS } from './tipWarmth';

describe('warm tooltips', () => {
  it('waits before the first bubble', () => {
    const warmth = createTipWarmth();
    expect(warmth.delay(0)).toBe(TIP_DELAY_MS);
    expect(warmth.warm(0)).toBe(false);
  });
  it('opens the next bubble at once for about a second after one closes', () => {
    const warmth = createTipWarmth();
    warmth.closed(5000);
    expect(warmth.delay(5001)).toBe(0);
    expect(warmth.warm(5000 + TIP_WARM_MS - 1)).toBe(true);
    expect(warmth.delay(5000 + TIP_WARM_MS - 1)).toBe(0);
  });
  it('cools down after the window', () => {
    const warmth = createTipWarmth();
    warmth.closed(5000);
    expect(warmth.delay(5000 + TIP_WARM_MS)).toBe(TIP_DELAY_MS);
    expect(warmth.warm(5000 + TIP_WARM_MS + 200)).toBe(false);
  });
  it('each close restarts the window', () => {
    const warmth = createTipWarmth();
    warmth.closed(0);
    warmth.closed(900);
    expect(warmth.delay(1500)).toBe(0);
  });
});
