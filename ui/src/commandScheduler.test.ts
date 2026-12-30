import { describe, expect, it, vi } from 'vitest';
import { createCommandScheduler, isLiveCommand } from './commandScheduler';
import { defaultPreferences } from './types';
import type { Command, CommandResult } from './types';

type Send = (command: Omit<Command, 'id'>) => Promise<CommandResult>;
function result(sequence: number, success = true): CommandResult {
  return { success, status: { sequence, is_connected: true, mode: 'instant', effective_mode: 'live', desired_delay_ms: 0, effective_delay_ms: 0, transition_in_progress: false, overlay_hidden: false, routes: [], preferences: defaultPreferences } };
}
function deferred<T>() { let resolve!: (value: T) => void; const promise = new Promise<T>(done => { resolve = done; }); return { promise, resolve }; }
const flush = () => new Promise(resolve => setTimeout(resolve, 0));

describe('command scheduler', () => {
  it('recognises every return-to-live command', () => {
    expect(isLiveCommand({ action: 'go_live' })).toBe(true);
    expect(isLiveCommand({ action: 'set_delay', delay_ms: 0 })).toBe(true);
    expect(isLiveCommand({ action: 'prepare_delay', delay_ms: 0 })).toBe(true);
    expect(isLiveCommand({ action: 'set_delay', delay_ms: 15000 })).toBe(false);
    expect(isLiveCommand({ action: 'toggle_overlay' })).toBe(false);
    expect(isLiveCommand({ action: 'panic' })).toBe(true);
    expect(isLiveCommand({ action: 'cancel_drain' })).toBe(true);
    expect(isLiveCommand({ action: 'dump', seconds: 5 })).toBe(false);
  });
  it('dispatches ordinary commands in click order', async () => {
    const first = deferred<CommandResult>();
    const send = vi.fn<Send>().mockReturnValueOnce(first.promise).mockResolvedValueOnce(result(3));
    const scheduler = createCommandScheduler(send);
    const a = scheduler.run({ action: 'set_delay', delay_ms: 15000 });
    const b = scheduler.run({ action: 'set_mode', mode: 'overlay' });
    await flush();
    expect(send).toHaveBeenCalledTimes(1);
    first.resolve(result(2));
    await Promise.all([a, b]);
    expect(send.mock.calls.map(call => call[0].action)).toEqual(['set_delay', 'set_mode']);
  });
  it('sends go live immediately even while a delay command is still pending', async () => {
    const pending = deferred<CommandResult>();
    const send = vi.fn<Send>().mockReturnValueOnce(pending.promise).mockResolvedValueOnce(result(5));
    const scheduler = createCommandScheduler(send);
    void scheduler.run({ action: 'set_delay', delay_ms: 30000 });
    const live = scheduler.run({ action: 'go_live' });
    await flush();
    expect(send.mock.calls.map(call => call[0].action)).toEqual(['set_delay', 'go_live']);
    expect(await live).toEqual({ kind: 'done', result: result(5) });
    pending.resolve(result(4));
  });
  it('drops queued commands that have not been sent when go live is pressed', async () => {
    const pending = deferred<CommandResult>();
    const send = vi.fn<Send>().mockReturnValueOnce(pending.promise).mockResolvedValue(result(9));
    const scheduler = createCommandScheduler(send);
    void scheduler.run({ action: 'set_delay', delay_ms: 30000 });
    const queued = scheduler.run({ action: 'prepare_delay', delay_ms: 60000 });
    await scheduler.run({ action: 'go_live' });
    pending.resolve(result(4));
    expect(await queued).toEqual({ kind: 'skipped' });
    expect(send.mock.calls.map(call => call[0].action)).toEqual(['set_delay', 'go_live']);
  });
  it('reasserts go live if an earlier delay was applied after it', async () => {
    const pending = deferred<CommandResult>();
    const send = vi.fn<Send>().mockReturnValueOnce(pending.promise).mockResolvedValueOnce(result(5)).mockResolvedValueOnce(result(7));
    const scheduler = createCommandScheduler(send);
    const delayed = scheduler.run({ action: 'set_delay', delay_ms: 30000 });
    await scheduler.run({ action: 'go_live' });
    pending.resolve(result(6));
    await delayed;
    await flush();
    expect(send.mock.calls.map(call => call[0].action)).toEqual(['set_delay', 'go_live', 'go_live']);
  });
  it('does not reassert when the earlier delay was processed before go live', async () => {
    const pending = deferred<CommandResult>();
    const send = vi.fn<Send>().mockReturnValueOnce(pending.promise).mockResolvedValueOnce(result(5));
    const scheduler = createCommandScheduler(send);
    const delayed = scheduler.run({ action: 'set_delay', delay_ms: 30000 });
    await scheduler.run({ action: 'go_live' });
    pending.resolve(result(4));
    await delayed;
    await flush();
    expect(send).toHaveBeenCalledTimes(2);
  });
  it('returns a refused reassertion to the caller', async () => {
    const pending = deferred<CommandResult>();
    const refusal = result(7, false);
    const send = vi.fn<Send>().mockReturnValueOnce(pending.promise).mockResolvedValueOnce(result(5)).mockResolvedValueOnce(refusal);
    const scheduler = createCommandScheduler(send);
    const delayed = scheduler.run({ action: 'set_delay', delay_ms: 30000 });
    await scheduler.run({ action: 'go_live' });
    pending.resolve(result(6));
    expect(await delayed).toEqual({ kind: 'done', result: refusal });
    expect(scheduler.pending).toBe(0);
  });
});
