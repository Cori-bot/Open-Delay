import { afterEach, describe, expect, it, vi } from 'vitest';
import { timeoutSignal } from './abort';

afterEach(() => { vi.useRealTimers(); });

describe('timeoutSignal', () => {
  it('aborts after the delay with a TimeoutError', () => {
    vi.useFakeTimers();
    const signal = timeoutSignal(100);
    expect(signal.aborted).toBe(false);
    vi.advanceTimersByTime(100);
    expect(signal.aborted).toBe(true);
    expect((signal.reason as DOMException).name).toBe('TimeoutError');
  });
  it('follows the given signal, already aborted or later', () => {
    const early = new AbortController(); early.abort('stop');
    expect(timeoutSignal(1000, early.signal).reason).toBe('stop');
    const late = new AbortController();
    const signal = timeoutSignal(1000, late.signal);
    late.abort('later');
    expect(signal.aborted).toBe(true);
    expect(signal.reason).toBe('later');
  });
});
